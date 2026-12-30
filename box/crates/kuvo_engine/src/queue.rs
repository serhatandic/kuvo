//! Local queue state and its ordering across the resident and OpenCode inbox.

use kuvo_os::timer_fires::{self, Timer};
use std::{
    collections::{BTreeMap, HashSet},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use http::StatusCode;
use kuvo_protocol::routes::{
    delete_kuvo_sessions_id_queue_item as remove, get_kuvo_sessions_id_queue as read,
    get_kuvo_sessions_id_queue_events as events, get_kuvo_sessions_queues_events as overview,
    post_kuvo_sessions_id_queue_hold as hold, post_kuvo_sessions_id_queue_item_ack as ack,
    post_kuvo_sessions_id_queue_item_now as now, post_kuvo_sessions_id_queue_item_steer as steer,
    post_kuvo_sessions_id_queue_reorder as reorder, post_kuvo_sessions_id_queue_resume as resume,
    post_kuvo_sessions_id_stop as stop,
};
use kuvo_server::{Access, JsonLine, Refusal, Registry, RouteCall, RouteReply};
use kuvo_store::{format, message_origin};
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::{
    Engine, MoveEngineError, api, disk,
    parts, send, sessions,
};

const ARRIVING_FOR: u64 = 120_000;
/// How long a change of a waiting message (an edit, a take-back) waits for what the conversation
/// does with its messages now, a send to its agent first of all, before saying it's still on its
/// way. The client asks once and shows what this says: it never asks again on a timer of its own
/// (docs/architecture/message-delivery.md).
const HANDOFF_WAIT: Duration = Duration::from_secs(20);
/// Stop should still reach a running turn when the agent isn't answering a send.
const STOP_WAIT: Duration = Duration::from_secs(10);

pub(crate) mod actions;
pub use actions::sending_offer;
pub(crate) mod edit;
mod handoff;
pub(crate) mod limit;
mod owner;
pub(crate) mod sign_in;
mod store;
mod target;
mod views;

pub(crate) use owner::HeldBy;
use owner::{Hold as QueueHold, Wait};
pub(crate) use store::QueueStore;

pub(crate) use target::{Place, Target};

#[derive(Clone, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Queue {
    /// Who or what holds it; none where it isn't paused.
    #[serde(flatten, with = "owner")]
    hold: QueueHold,
    held: Vec<String>,
    /// What it keeps, each a row of its own.
    #[serde(skip)]
    waiting: Vec<Waiting>,
    /// Those that left it for the conversation, in this change.
    #[serde(skip)]
    sent: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    order: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    came_held: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    arriving: BTreeMap<String, u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resumed: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resumed_limit_at: Option<u64>,
    /// End of the refused turn, independent of which account can take it over.
    #[serde(skip_serializing_if = "Option::is_none")]
    interrupted_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    refusals: Option<sign_in::Refusals>,
    /// This batch keeps its order through subsequent pauses until the last handoff.
    #[serde(rename = "afterSignIn", default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) ordered: bool,
    /// A saved pause is proof that a message waits, not that the account is still missing.
    #[serde(skip)]
    unread_sign_in: bool,
    #[serde(skip)]
    can_retry_sign_in: bool,
    /// When it was last stopped, by the person or its lead, once its turn had been told to: a limit
    /// a turn ended at by then, heard of only afterwards, isn't one it waits at.
    #[serde(skip_serializing_if = "Option::is_none")]
    stopped: Option<u64>,
    /// Whose stop that was, and of which turn. It counts only while its `at` is `stopped`'s: an
    /// older version writes that alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    stopped_by: Option<LastStop>,
    /// Tries Kuvo made by itself (at a reset, or a limit's `checkAt`) since the person last sent,
    /// for the next stop's wait should this one end at the limit again; none after a turn that
    /// went through.
    #[serde(default, skip_serializing_if = "is_zero")]
    probes: u32,
    /// What waited at a limit wasn't sent when it reset, and waits for the person instead.
    #[serde(default, rename = "waitsForYou", skip_serializing_if = "Option::is_none")]
    waits_for_you: Option<WaitsForYou>,
    #[serde(flatten)]
    unknown: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct LastStop {
    pub(crate) at: u64,
    pub(crate) by: HeldBy,
    /// The turn it was for, and what was sent as it came: any of them may have begun the one it
    /// ended. None where it can't be said.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) turns: Vec<String>,
    /// It was let go since.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) over: bool,
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
struct LimitStop {
    message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cap: Option<crate::PlanCap>,
    #[serde(rename = "resetsAt", skip_serializing_if = "Option::is_none")]
    resets_at: Option<u64>,
    #[serde(default, rename = "stoppedAt", skip_serializing_if = "Option::is_none")]
    stopped_at: Option<u64>,
    #[serde(default, rename = "modelScoped", skip_serializing_if = "std::ops::Not::not")]
    model_scoped: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    releasing: bool,
    /// Account and model at the stop. Selecting a different one continues the turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    /// The account or plan, as Usage names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account: Option<String>,
    /// An account that may cost money to try (paid, with extra usage, or one Usage doesn't read):
    /// without a known reset, nothing is tried by itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pays: bool,
    /// Tries Kuvo made by itself before this stop, each ended at the limit again.
    #[serde(default, skip_serializing_if = "is_zero")]
    tries: u32,
}

/// Why messages that waited at a limit wait for the person once it reset.
#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum WaitReason {
    /// The conversation's folder is gone.
    Folder,
    /// The oldest waited longer than `limit::OLD`.
    Old,
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
struct WaitsForYou {
    reason: WaitReason,
    since: u64,
    /// The account it stopped at, as Usage named it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account: Option<String>,
}

#[derive(Clone, Default, Deserialize, PartialEq, Serialize)]
struct Waiting {
    id: String,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    from: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    files: Vec<String>,
    #[serde(default)]
    at: u64,
    /// How many times it was edited while it waited here.
    #[serde(default, skip_serializing_if = "is_zero")]
    revision: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not", rename = "sendNow")]
    send_now: bool,
    /// Open for editing (`queue.edit`): not sent until saved or let go.
    #[serde(default, skip_serializing_if = "std::ops::Not::not", rename = "editHold")]
    edit_hold: bool,
    /// When the open edit's lease runs out (ms since epoch); 0 while not held.
    #[serde(default, skip_serializing_if = "is_zero_ms", rename = "editLease")]
    edit_lease: u64,
    /// The box's news of the conversation's sessions: other messages go ahead of it (`order`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    news: bool,
    /// What goes to its agent.
    #[serde(skip)]
    prompt: Arc<Prompt>,
}

fn is_zero(revision: &u32) -> bool {
    *revision == 0
}

fn is_zero_ms(ms: &u64) -> bool {
    *ms == 0
}

#[derive(Clone, Copy, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Delivery {
    Steer,
    #[default]
    Queue,
}

#[derive(Clone, Default, Deserialize, PartialEq, Serialize)]
pub(crate) struct Prompt {
    pub id: String,
    pub text: String,
    pub delivery: Delivery,
    #[serde(default, skip_serializing_if = "std::ops::Not::not", rename = "sendNow")]
    pub send_now: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

impl Prompt {
    /// Marks whose it is (`message_origin::mark_person`).
    pub(crate) fn mark_person(&mut self, person: bool) {
        let mut metadata = match self.metadata.take() {
            Some(Value::Object(metadata)) => Some(metadata),
            _ => None,
        };
        message_origin::mark_person(&mut metadata, person);
        self.metadata = metadata.map(Value::Object);
    }
}

#[derive(Clone, Deserialize)]
struct TurnWait {
    turn: String,
    line: String,
    commands: Vec<String>,
}

#[derive(Clone, Deserialize)]
pub(crate) struct Inbox {
    pub(crate) id: String,
    #[serde(rename = "turnWait")]
    turn_wait: Option<TurnWait>,
    delivery: Delivery,
    #[serde(default)]
    revision: u32,
    /// It begins the turn that's starting: its agent hasn't said yet that it took it.
    #[serde(default)]
    pub(crate) preparing: bool,
    #[serde(default)]
    pub(crate) unconfirmed: bool,
    /// Its agent is still to be asked whether it has it: `unconfirmed` may be over soon.
    #[serde(default)]
    pub(crate) settling: bool,
    /// The turn it was to begin was turned away before its agent was asked: it stays until sent again.
    #[serde(default, rename = "turnedAway")]
    pub(crate) turned_away: bool,
    /// Given to the turn under way: it can't be taken back or changed any more.
    #[serde(default, rename = "handedOver")]
    pub(crate) handed_over: bool,
    /// Its agent has it, and hasn't read it yet.
    #[serde(default)]
    pub(crate) taken: bool,
    #[serde(rename = "sendNow", default)]
    send_now: bool,
    #[serde(default, rename = "editHold")]
    edit_hold: bool,
    #[serde(rename = "type")]
    kind: Option<String>,
    text: Option<String>,
    payload: Option<Payload>,
}

#[derive(Clone, Deserialize)]
struct Payload {
    text: Option<String>,
    #[serde(default)]
    files: Vec<Value>,
    metadata: Option<Value>,
}

impl Inbox {
    fn text(&self) -> Option<&str> {
        self.payload
            .as_ref()
            .and_then(|payload| payload.text.as_deref())
            .or(self.text.as_deref())
    }

    pub(crate) fn is_queued(&self) -> bool {
        self.delivery == Delivery::Queue
    }

    fn is_message(&self) -> bool {
        self.kind.as_deref() != Some("compaction")
    }

    // As on the agent's line, an explicit Send Now or an already staged
    // handoff has left the gathering window, even if it still has a deadline.
    fn is_routine(&self) -> bool {
        !self.send_now && !self.preparing && !self.unconfirmed && !self.handed_over
            && self.metadata().and_then(|m| m.pointer("/kuvo/routineAt")).is_some_and(Value::is_u64)
    }

    /// Its agent has it, or nobody can say whether it does.
    fn is_given(&self) -> bool { self.unconfirmed || self.handed_over }

    pub(crate) fn routine_deferred(&self) -> bool {
        self.metadata().and_then(|m| m.pointer("/kuvo/routineDeferred")) == Some(&Value::Bool(true))
    }

    pub(crate) fn routine_aliases(&self) -> impl Iterator<Item = &str> {
        self.metadata().and_then(|m| m.pointer("/kuvo/routineAliases"))
            .and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str)
    }

    pub(crate) fn acknowledges(&self, id: &str) -> bool {
        self.id == id || self.routine_aliases().any(|alias| alias == id)
    }

    fn metadata(&self) -> Option<&Value> {
        self.payload.as_ref()?.metadata.as_ref()
    }

    fn files(&self) -> &[Value] {
        self.payload.as_ref().map_or(&[], |payload| &payload.files)
    }

    fn shown(&self) -> (String, Option<String>) {
        let text = self.text().unwrap_or_default();
        if let Some(note) = self.metadata().and_then(|data| data.pointer("/kuvo/note"))
            && let (Some(from), Some(line)) = (note["from"].as_str(), note["line"].as_str())
        {
            return (line.to_owned(), Some(from.to_owned()));
        }
        // (An answer to a question, in the words you gave, as it shows once it's read.)
        if let Some([field]) = self.metadata()
            .and_then(|data| data.pointer("/kuvo/questionAnswer/fields"))
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            && let Some(answer) = field["answer"].as_str()
        {
            return (answer.to_owned(), self.passed_on_by());
        }
        if let Some(summary) = wake_summary(text, self.metadata()) {
            return (summary, Some(crate::wake_port::WAKE_FROM.to_owned()));
        }
        if let Some(parts) = self.metadata().and_then(|data| data.pointer("/kuvo/parts"))
            && let Some(words) = parts["words"].as_str()
        {
            return (
                words.to_owned(),
                parts
                    .pointer("/mail/name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| self.passed_on_by()),
            );
        }
        let parts = parts::read_parts(text);
        (
            parts.words.to_owned(),
            parts.mail.map(|mail| mail.name.to_owned()).or_else(|| self.passed_on_by()),
        )
    }

    fn passed_on_by(&self) -> Option<String> {
        if self.kind.as_deref() == Some("synthetic") {
            return Some(KUVO.to_owned());
        }
        passed_on_by(self.text().unwrap_or_default(), self.metadata())
    }
}

impl Queue {
    /// What only counted for a while no longer does.
    fn expire(&mut self, now: u64) {
        self.ordered = !self.waiting.is_empty() && (self.ordered || self.hold.account());
        self.arriving.retain(|_, expires| *expires > now);
        self.resumed.take_if(|at| !self.ordered && now.saturating_sub(*at) >= 60_000);
    }

    /// The reason to wait has precedence. Once it clears, this same batch
    /// still drains in order, even if the head is open for editing.
    fn draining_ordered(&self) -> bool {
        self.ordered && !self.is_paused() && self.hold.limit().is_none()
    }

    /// All of it, with each message it keeps.
    #[cfg(test)]
    pub(crate) fn all(&self) -> Value {
        let mut all = json!(self);
        all["waiting"] = self.waiting.iter().map(|row| {
            let mut shown = json!(row);
            shown["message"] = json!(row.prompt);
            shown
        }).collect();
        all
    }

    /// Whether anything waits in it.
    pub(crate) fn has_waiting(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// Whether it goes on by itself after the limit or cap it's held at, and when where that's known.
    pub(crate) fn limit_until(&self) -> Option<Option<u64>> { self.hold.limit()?.goes_on() }

    /// Stopped at a usage limit, whether or not it has reset since.
    pub(crate) fn waits_at_limit(&self) -> bool { self.hold.limit().is_some() }

    /// Whether it still waits at a limit, or for the person after one (not one just let go of).
    pub(crate) fn waits_on(&self) -> bool {
        self.hold.limit().is_some_and(|stop| !stop.releasing) || self.waits_for_you.is_some()
    }

    /// Held at a limit, or after one for the person: nothing that waits goes by itself.
    pub(crate) fn has_limit_stop(&self) -> bool { self.hold.limit().is_some() || self.waits_for_you.is_some() }

    /// Held at a usage limit that hasn't reset: what's sent waits with the rest, in order.
    fn holds_sends(&self, now: u64) -> bool {
        if self.hold.account() { return true; }
        self.hold.owner().is_some_and(|by| by != HeldBy::Person)
            && (self.waits_for_you.is_some()
                || self.hold.limit().is_some_and(|stop| !stop.releasing && !stop.due(now)))
    }

    /// Whether something that waits here has waited since before its limit was resumed from.
    fn waits_since_limit(&self) -> bool {
        self.resumed_limit_at.is_some_and(|resumed| self.waiting.iter().any(|row| row.at > 0 && row.at <= resumed))
    }

    /// Whether what waits here waited at a usage limit, as the queue's own state says.
    fn waited_at_limit(&self) -> bool {
        self.has_limit_stop() || self.waits_since_limit()
    }

    /// The account a usage limit held it at, as Usage named it.
    pub(crate) fn limit_account(&self) -> Option<&str> {
        self.hold.limit().and_then(|stop| stop.account.as_deref())
            .or_else(|| self.waits_for_you.as_ref().and_then(|wait| wait.account.as_deref()))
    }

    /// Paused by the person, not by a limit.
    pub(crate) fn stopped_by_you(&self) -> bool {
        self.hold.owner() == Some(HeldBy::Person)
    }

    /// Whether only the person may let it go: they hold it, or nothing says who does. What a hold
    /// named and hasn't arrived yet is held too.
    fn held_for_person(&self) -> bool {
        let now = disk::now();
        matches!(self.hold.owner(), Some(HeldBy::Person | HeldBy::Age | HeldBy::Unknown))
            || self.arriving.values().any(|until| *until > now)
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.hold.owner().is_some()
    }

    /// When it was last stopped, and whose stop it was (`Unknown`: that isn't recorded).
    pub(crate) fn last_stop(&self) -> Option<LastStop> {
        let at = self.stopped?;
        Some(self.stopped_by.clone().filter(|stop| stop.at == at).unwrap_or(LastStop { at, by: HeldBy::Unknown, turns: Vec::new(), over: false }))
    }

    /// Whether the end of `turn` is the news of its last stop. (A subagent's says no turn.)
    fn ends_stop(&self, turn: Option<&str>) -> bool {
        self.last_stop().is_some_and(|stop| match turn {
            Some(turn) => stop.turns.iter().any(|stopped| stopped == turn),
            None => stop.turns.is_empty() && !stop.over,
        })
    }

    /// A late acceptance is still the send this Stop covered. Neither its
    /// reply nor its inbox notification is a new instruction to resume.
    fn stopped_send(&self, id: &str) -> bool {
        self.stopped_by.as_ref().is_some_and(|stop| !stop.over && stop.turns.iter().any(|turn| turn == id))
    }

    /// A person's steer releases the queue as Resume does. A stop or a limit
    /// can reach us before the event for the very message that it stopped.
    fn reopen(&mut self, id: &str, at: u64) {
        if self.hold.account() || matches!(&self.hold.wait, Wait::Limit(stop) if self.hold.pause.is_some() || stop.cap.is_some()) {
            return;
        }
        let limited = self.hold.limit().and_then(|stop| stop.stopped_at);
        if self.stopped_send(id) || self.stopped.max(limited).is_some_and(|stopped| stopped > at) {
            return;
        }
        if self.is_paused() || self.hold.limit().is_some() {
            self.release_from(at);
        } else if let Some(stop) = &mut self.stopped_by {
            // A lead leaves an empty queue open. The new message still
            // supersedes its Stop, including any send awaiting an answer.
            stop.over = true;
        }
    }

    pub(crate) fn letter_wait_reason(&self, home: &Path) -> String {
        let returns = "Its answer, if it writes one, comes to you as a message.";
        if !self.is_paused() {
            let line = self.shown(home)["line"]
                .as_str()
                .map_or_else(String::new, |line| format!(" {line}"));
            return format!("Your message is queued for that conversation.{line} {returns}");
        }
        if let Some(stop) = self.sign_in().filter(|_| !self.unread_sign_in) {
            return format!("Your message waits for a sign-in to {}. {returns}", stop.need.account.name);
        }
        if let Some(wait) = &self.waits_for_you {
            return format!("That conversation stopped. {} Your message waits there. {returns}", limit::waits_line(wait.reason));
        }
        if let Some(limit) = self.hold.limit() {
            let until = if limit.due(disk::now()) {
                "for the queue to resume"
            } else if limit.resets_at.is_some() {
                "for the reset or an explicit resume"
            } else {
                "for the conversation to resume"
            };
            return format!(
                "That conversation stopped. {} Your message waits {until}. {returns}",
                limit::line(home, limit)
            );
        }
        if self.stopped_by_you() {
            return "That conversation is stopped: the user paused it. Your message waits there and goes once they resume it; its answer, if it writes one, comes to you as a message.".into();
        }
        if self.held_for_person() {
            return format!("That conversation is paused, and only the user can let it go on. Your message waits there. {returns}");
        }
        format!(
            "That conversation is paused, so your message waits there with what else does. If you started it, resume_session lets it go, in order; otherwise it goes once the user resumes it. {returns}"
        )
    }

    /// A compact comparison of identities and edits, never the queued words or files.
    pub(crate) fn menu_messages(&self) -> Option<String> {
        let arriving: Vec<_> = self.arriving.iter().filter_map(|(id, until)| (*until > disk::now()).then_some(id)).collect();
        if self.waiting.is_empty() && self.held.is_empty() && arriving.is_empty() {
            return None;
        }
        let waiting: Vec<_> = self.waiting.iter().map(|item| (&item.id, item.revision)).collect();
        Some(kuvo_wire::keys::encode(&kuvo_wire::json::digest(&serde_json::json!([self.held, waiting, arriving]))))
    }

    pub(crate) fn pending_archive(&self) -> bool {
        !self.held.is_empty() || !self.waiting.is_empty()
            || self.arriving.values().any(|until| *until > disk::now())
    }

    /// Why what's kept for this conversation holds its worktree in use.
    pub(crate) fn holds_worktree(&self) -> Option<crate::WorktreeUse> {
        if self.has_limit_stop() {
            Some(crate::WorktreeUse::AtLimit)
        } else if self.pending_archive() {
            Some(crate::WorktreeUse::MessageWaits)
        } else {
            self.is_paused().then_some(crate::WorktreeUse::Paused)
        }
    }

    /// A pause alone also owns selection, even when every message is in the
    /// agent's inbox and none was individually held.
    fn in_turn(&self) -> bool {
        self.is_paused() || !self.waiting.is_empty() || !self.held.is_empty() || !self.order.is_empty()
    }

    fn shown_in_overview(&self) -> bool {
        self.is_paused() || !self.held.is_empty() || !self.waiting.is_empty()
    }

    fn has_state(&self) -> bool {
        self.shown_in_overview()
            || self.hold.wait != Wait::None
            || !self.order.is_empty()
            || self.resumed.is_some()
            || self.resumed_limit_at.is_some()
            || self.stopped.is_some()
            || self.waits_for_you.is_some()
            || self.refusals.is_some()
            || self.probes > 0
            || !self.arriving.is_empty()
            || !self.unknown.is_empty()
    }

    pub(crate) fn arriving(&self, id: &str) -> bool {
        self.arriving
            .get(id)
            .is_some_and(|expires| *expires > disk::now())
    }

    pub(crate) fn contains(&self, id: &str) -> bool {
        self.waiting.iter().any(|item| item.id == id)
    }

    pub(crate) fn kept_ids(&self) -> impl Iterator<Item = &str> {
        self.waiting.iter().map(|item| item.id.as_str())
    }

    /// What waits kept in its place, held (`by`, unless something holds it already) where any does.
    fn keep_held(&mut self, mut moved: Vec<String>, inbox: &[Inbox], by: HeldBy) {
        self.cancel_send_now();
        let waiting = &self.waiting;
        let present = |id: &str| {
            waiting.iter().any(|row| row.id == id)
                || inbox.iter().any(|row| row.id == id && row.is_message())
        };
        moved.retain(|id| present(id));
        self.held.retain(|id| !moved.contains(id) && present(id));
        if !self.order.is_empty() && !moved.is_empty() {
            self.order.retain(|id| !moved.contains(id) && present(id));
            self.order.splice(..0, moved.iter().cloned());
        }
        moved.append(&mut self.held);
        self.held = moved;
        if inbox.iter().any(Inbox::is_message) || !self.waiting.is_empty() {
            if !self.is_paused() || matches!(by, HeldBy::Person | HeldBy::Lead) {
                self.hold.pause.get_or_insert(by);
            }
        }
    }

    /// Why it's held at a usage limit, in words; none where it isn't.
    pub(crate) fn limit_line(&self, home: &Path) -> Option<String> {
        let stop = self.hold.limit().filter(|stop| self.is_paused() && !stop.due(disk::now()))?;
        Some(limit::line(home, stop))
    }

    fn display_deadline(&self, home: &Path) -> Option<u64> {
        if !self.is_paused() { return None; }
        limit::next_display_change(home, self.hold.limit()?)
    }

    fn bar(&self, shown: &mut Value, unseen: bool, steers: bool) {
        if self.held_for_sign_in() && !self.can_retry_sign_in {
            shown["bar"] = json!({ "running": {}, "idle": {} });
        } else {
            actions::bar(shown, unseen, steers);
        }
    }

    pub(crate) fn shown(&self, home: &Path) -> Value {
        let mut value = json!({ "paused": self.is_paused(), "held": self.held });
        if !self.waiting.is_empty() {
            value["waiting"] = json!(self.waiting.iter().map(|row| {
                let mut shown = row.clone();
                shown.send_now = false;
                shown.edit_hold = false;
                shown.edit_lease = 0;
                shown.news = false;
                shown
            }).collect::<Vec<_>>());
        }
        if let Some(stop) = self.sign_in().filter(|_| !self.unread_sign_in) {
            value["needs"] = self.need_words(stop);
        }
        if self.is_paused() {
            if let Some(line) = self.limit_line(home) {
                value["line"] = json!(line);
            }
            if let Some(stop) = self.hold.limit().filter(|stop| !stop.releasing && !stop.due(disk::now())) {
                value["limit"] = limit::shown(home, stop);
            }
            if let Some(wait) = &self.waits_for_you {
                value["line"] = json!(limit::waits_line(wait.reason));
                value["waitsForYou"] = json!({ "reason": wait.reason, "since": wait.since,
                    "said": limit::said(home, wait.account.as_deref(), limit::Status::You(Some(wait.reason)), disk::now()) });
            }
        }
        value
    }

    // While the agent gathers news, it mustn't block a later queued message
    // or a failure. Keep the person's order within each group. One its agent has or may have
    // isn't to go again by itself, so it holds up none of the others.
    fn next<'a>(&'a self, inbox: &'a [Inbox]) -> Option<&'a str> {
        let open_edit = |id: &str| {
            self.waiting.iter().any(|row| row.id == id && row.edit_hold)
                || inbox.iter().any(|row| row.id == id && row.edit_hold)
        };
        let given = |id: &str| inbox.iter().any(|row| row.id == id && row.is_given());
        let order = self.order(inbox);
        if self.ordered {
            // An edit can delay its turn, never move it behind later messages.
            return order.into_iter().find(|id| !given(id)).filter(|id| !open_edit(id));
        }
        order.into_iter().filter(|id| !open_edit(id) && !given(id)).min_by_key(|id| {
            // The first timer wakes the whole batch. A known result has none.
            inbox.iter().find(|item| item.id == *id && item.is_routine()).map(|item| {
                item.metadata().and_then(|m| message_origin::routine_deadline(&m["kuvo"]))
                    .unwrap_or(u64::MAX)
            })
        })
    }

    fn order<'a>(&'a self, inbox: &'a [Inbox]) -> Vec<&'a str> {
        let exists = |id: &str| {
            inbox.iter().any(|row| row.id == id && row.is_message()) || self.contains(id)
        };
        let mut seen = HashSet::new();
        let base = self
            .held
            .iter()
            .map(String::as_str)
            .filter(|id| exists(id))
            .chain(
                inbox
                    .iter()
                    .filter(|item| item.is_message() && item.delivery == Delivery::Steer)
                    .map(|row| row.id.as_str()),
            )
            .chain(
                inbox
                    .iter()
                    .filter(|item| item.is_message() && item.delivery == Delivery::Queue)
                    .map(|row| row.id.as_str()),
            )
            .chain(self.waiting.iter().map(|row| row.id.as_str()))
            .filter(|id| seen.insert(*id))
            .collect::<Vec<_>>();
        // (Without an order you made, only the news of its sessions moves: to the end.)
        let news = |id: &str| {
            self.waiting.iter().any(|row| row.id == id && row.news)
                || inbox.iter().any(|row| row.id == id && is_news(row.metadata()))
        };
        let fixed = |id: &str| {
            !self.held.iter().any(|held| held == id)
                // The startup scan can run before the agent restores an older
                // handover's ranked messages to queued delivery.
                && inbox.iter().any(|row| {
                    row.id == id && row.delivery == Delivery::Steer
                        && (row.send_now || row.preparing || row.unconfirmed || row.handed_over
                            || !self.order.iter().any(|ranked| ranked == id))
                })
        };
        let mut available = base
            .iter()
            .copied()
            .filter(|id| !fixed(id))
            .collect::<HashSet<_>>();
        let mut ranked = self
            .order
            .iter()
            .map(String::as_str)
            .filter(|id| available.remove(id))
            .collect::<Vec<_>>();
        for id in base.iter().copied().filter(|id| available.remove(id)) {
            // What you didn't place goes last, but ahead of the news at the end (#5632).
            let behind = ranked.iter().rev().take_while(|id| news(id)).count();
            let at = if news(id) { ranked.len() } else { ranked.len() - behind };
            ranked.insert(at, id);
        }
        let mut ranked = ranked.into_iter();
        base.into_iter()
            .map(|id| {
                if fixed(id) {
                    id
                } else {
                    ranked.next().expect("each movable item has a rank")
                }
            })
            .collect()
    }

    /// `arriving`: Stop named it before it came, so it's held, after those held so before it.
    fn take_in(&mut self, item: Waiting, arriving: bool, before: Option<(&str, &[Inbox])>) {
        self.waiting.retain(|row| row.id != item.id);
        if !arriving {
            let (anchor, inbox) = before.map_or((None, &[][..]), |(anchor, inbox)| (Some(anchor), inbox));
            return self.restore_before(item, anchor, inbox);
        }
        self.arriving.remove(&item.id);
        self.held.retain(|id| *id != item.id);
        let at = self.held.iter().position(|id| !self.came_held.contains(id)).unwrap_or(self.held.len());
        self.held.insert(at, item.id.clone());
        self.came_held.push(item.id.clone());
        self.waiting.push(item);
        self.hold_for_person();
    }

    fn restore_before(&mut self, item: Waiting, before: Option<&str>, inbox: &[Inbox]) {
        self.held.retain(|id| *id != item.id);
        let order = self.order(inbox);
        // (News stands last wherever it's kept, so it's no place to go back to: `order` puts this
        // ahead of it.)
        let news = |id: &str| {
            self.waiting.iter().any(|row| row.id == id && row.news)
                || inbox.iter().any(|row| row.id == id && is_news(row.metadata()))
        };
        let before = before.filter(|id| !self.order.is_empty() || item.news || !news(id));
        let position = before.and_then(|anchor| {
            order
                .iter()
                .position(|id| *id == anchor)
                .map(|at| (at, anchor))
        });
        let Some((at, anchor)) = position else {
            self.waiting.push(item);
            return;
        };
        if let Some(at) = self.order.iter().position(|id| id == anchor) {
            self.order.insert(at, item.id.clone());
        } else if let Some(at) = self.held.iter().position(|id| id == anchor) {
            self.held.insert(at, item.id.clone());
        } else if inbox.iter().any(|row| row.id == anchor) {
            // The inbox can only put a message at its front. Keep the prefix
            // together on the resident so this message takes its original turn.
            let prefix = order[..at]
                .iter()
                .filter(|id| !self.held.iter().any(|held| held == **id))
                .map(|id| (*id).to_owned())
                .collect::<Vec<_>>();
            self.held.extend(prefix);
            self.held.push(item.id.clone());
        } else if let Some(at) = self.waiting.iter().position(|row| row.id == anchor) {
            self.waiting.insert(at, item);
            return;
        }
        self.waiting.push(item);
    }

    fn cancel_send_now(&mut self) {
        for row in &mut self.waiting {
            row.send_now = false;
        }
    }

    /// Stopped, by the person or its lead: nothing of it goes on by itself from here, not at a usage
    /// limit's reset either. What the person held before its lead stopped it stays theirs.
    fn stop(&mut self, how: Hold, turns: &[String]) {
        if how == Hold::LeadStop && !self.held_for_person() {
            self.hold.pause = Some(HeldBy::Lead);
        } else {
            self.hold_for_person();
        }
        self.cancel_send_now();
        self.note_stop(how, turns);
    }

    fn note_stop(&mut self, how: Hold, turns: &[String]) {
        let at = disk::now();
        self.stopped = Some(at);
        self.stopped_by = Some(LastStop { at, by: if how == Hold::LeadStop { HeldBy::Lead } else { HeldBy::Person }, turns: turns.to_vec(), over: false });
    }

    /// The person's to let go from here, whatever held it before: a limit's reset or another model
    /// doesn't.
    fn hold_for_person(&mut self) {
        self.hold.pause = Some(HeldBy::Person);
    }

    fn resume(&mut self) {
        if self.hold.pause.take().is_some() && self.hold.wait != Wait::None {
            if let Some(stop) = &mut self.stopped_by { stop.over = true; }
            self.arriving.clear();
            return;
        }
        self.release();
    }

    fn release(&mut self) {
        self.release_from(disk::now());
    }

    /// Released as of `now`: a send that ends at once (at a limit) is after it, and holds it again.
    fn release_from(&mut self, now: u64) {
        self.hold.pause = None;
        self.resumed = Some(now);
        if let Some(stop) = &mut self.stopped_by {
            stop.over = true;
        }
        if self.hold.limit().is_some_and(|stop| !stop.releasing) || self.waits_for_you.is_some() {
            self.resumed_limit_at = Some(now);
        }
        self.hold.wait = Wait::None;
        self.arriving.clear();
        // (The person asked: what waited for them goes, and a later stop starts its tries over.)
        self.waits_for_you = None;
        self.probes = 0;
    }
}

/// The conversation another agent's message came from (its address), as its parts name it, or its
/// first line where it has none kept.
fn sender(text: &str, metadata: Option<&Value>) -> Option<String> {
    let parts = crate::parts::message_parts(text, metadata)?;
    parts.pointer("/mail/session").and_then(Value::as_str).filter(|session| session.starts_with("ses_")).map(str::to_owned)
}

/// Who a message is from, where nothing names them.
const KUVO: &str = "Kuvo";

/// Who a message that isn't the person's is from; none for the person's own.
fn passed_on_by(text: &str, metadata: Option<&Value>) -> Option<String> {
    if message_origin::from_person(text, metadata) {
        return None;
    }
    let kuvo = metadata.and_then(|metadata| metadata.get("kuvo")).unwrap_or(&Value::Null);
    let named = [&kuvo["note"]["from"], &kuvo["parts"]["mail"]["name"]].into_iter().find_map(Value::as_str);
    // (A lead answered its session's question.)
    let answered = kuvo["questionAnswer"]["by"].is_string().then_some("Another agent");
    Some(named.or(answered).unwrap_or(KUVO).to_owned())
}

/// Whether a message is the box's news of the conversation's sessions (`kuvo.note.sessions`).
fn is_news(metadata: Option<&Value>) -> bool {
    let sessions = metadata.and_then(|metadata| metadata.pointer("/kuvo/note/sessions"));
    sessions.is_some_and(Value::is_array)
}

fn file_names(files: &[Value]) -> Vec<String> {
    files
        .iter()
        .filter(|file| file.is_object())
        .map(|file| {
            file["name"]
                .as_str()
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    let uri = file
                        .pointer("/source/uri")
                        .or_else(|| file.get("uri"))?
                        .as_str()?;
                    let path = reqwest::Url::parse(uri).ok()?.to_file_path().ok()?;
                    Some(path.file_name()?.to_string_lossy().into_owned())
                })
                .unwrap_or_else(|| "file".into())
        })
        .collect()
}

/// Routine wake-ups belong to the scheduler. Keep their receipts in delivery
/// order. Only messages a person can act on belong in the composer.
fn routine_wake(metadata: Option<&Value>) -> bool {
    metadata.and_then(|data| data.get("kuvo")).is_some_and(|kuvo| {
        kuvo["routineAt"].is_u64() && kuvo["wake"]["occurrence"].is_string()
    })
}

async fn with_items(
    engine: &Engine,
    session: &str,
    queue: Queue,
    inbox: &[Inbox],
) -> Result<Value, Refusal> {
    let mut shown = queue.shown(&engine.home);
    let steers = match Place::passive(engine, session).await {
        Some(place) => place.target().takes_steers(session).await,
        None => true,
    };
    let mut items = Vec::new();
    // What others tell a bot is no more the person's while it waits than once it's read: not listed.
    // (One that may not have reached it still needs them.)
    let bots = tokio::sync::OnceCell::new();
    let mut unseen = false;
    // (A wake-up goes by itself, so it isn't listed: but in a held queue it waits as the rest do,
    // until someone lets it go. At a usage limit it still goes by itself.)
    let stays = queue.is_paused() && queue.hold.limit().is_none();
    let model = if queue.plan().is_some() {
        Some(Some("Waiting for the selected account’s models.".into()))
    } else if let Some(line) = engine.model_awaited(session) {
        Some(line)
    } else {
        queue.held_for_sign_in().then(|| queue.sign_in().filter(|_| !queue.unread_sign_in)
            .map(|stop| format!("Waits for a sign-in to {}.", stop.need.account.name)))
    };
    for id in queue.order(inbox) {
        let held = queue.held.iter().any(|held| held == id);
        if let Some(waiting) = queue.waiting.iter().find(|row| row.id == id) {
            let message = &waiting.prompt;
            if !stays && routine_wake(message.metadata.as_ref()) {
                continue;
            }
            if !message_origin::from_person(&message.text, message.metadata.as_ref()) && *bots.get_or_init(|| engine.is_bots(session)).await {
                unseen = true;
                continue;
            }
            let wake = wake_summary(&message.text, message.metadata.as_ref());
            let words = wake.as_deref().unwrap_or(&waiting.text);
            let from = waiting.from.clone().or_else(|| passed_on_by(&message.text, message.metadata.as_ref()));
            let mut item = json!({ "id": id, "words": words, "files": waiting.files,
                "from": from, "on": "box", "delivery": message.delivery, "held": held });
            if waiting.revision > 0 {
                item["revision"] = json!(waiting.revision);
            }
            if let Some(sender) = sender(&message.text, message.metadata.as_ref()) {
                item["fromSession"] = json!(sender);
            }
            actions::item(&mut item, steers);
            if let Some(line) = &model {
                actions::for_a_model(&mut item, line.as_deref());
            }
            item["attachments"] = crate::parts::message_files(&kuvo_store::message_files::Kept::of_home(&engine.home), &message.text, &message.files, message.metadata.as_ref()).await;
            let files = attached(engine, id, &message.text, &waiting.text, &by_address(&message.files), message.metadata.as_ref()).await;
            if let Some(kept) = listed(files) {
                item["attached"] = kept;
            }
            items.push(item);
        } else if let Some(item) = inbox.iter().find(|row| row.id == id) {
            // An uncertain handoff still needs its recovery action.
            if !item.unconfirmed && !(stays && item.delivery == Delivery::Queue) && routine_wake(item.metadata()) {
                continue;
            }
            if !item.unconfirmed
                && item.passed_on_by().is_some()
                && *bots.get_or_init(|| engine.is_bots(session)).await
            {
                unseen = true;
                continue;
            }
            let (words, from) = item.shown();
            let mut row = json!({ "id": id, "words": words, "files": file_names(item.files()),
                "from": from, "on": "engine", "delivery": item.delivery, "held": held });
            if item.revision > 0 {
                row["revision"] = json!(item.revision);
            }
            if let Some(sender) = sender(item.text().unwrap_or_default(), item.metadata()) {
                row["fromSession"] = json!(sender);
            }
            if item.unconfirmed {
                row["held"] = json!(true);
                row["deliveryLine"] = json!("Delivery not confirmed. Send Now to retry.");
                shown["deliveryLine"] = json!("A message's delivery is not confirmed. Send Now to retry it.");
            }
            if item.handed_over {
                row["handedOver"] = json!(true);
            }
            if let Some(wait) = &item.turn_wait
                && !item.handed_over && !item.unconfirmed && !item.preparing
            {
                actions::waiting(&mut row, &wait.line, &wait.turn, &wait.commands);
            } else {
                actions::item(&mut row, steers);
            }
            // A queued start stays over the composer through preparation
            // and any unconfirmed handoff, with the actions for its real state.
            if queue.held_for_sign_in() && !item.unconfirmed && !item.handed_over {
                actions::for_a_model(&mut row, model.as_ref().and_then(Option::as_deref));
            }
            if item.preparing {
                row["shownIn"] = json!("composer");
            }
            row["attachments"] = crate::parts::message_files(&kuvo_store::message_files::Kept::of_home(&engine.home), item.text().unwrap_or_default(), item.files(), item.metadata()).await;
            let files = attached(engine, id, item.text().unwrap_or_default(), &words, &by_address(item.files()), item.metadata()).await;
            if let Some(kept) = listed(files) {
                row["attached"] = kept;
            }
            items.push(row);
        }
    }
    queue.bar(&mut shown, unseen && items.is_empty(), steers);
    shown["items"] = json!(items);
    Ok(shown)
}

/// Whether `shown` says it holds only what isn't listed ([`actions::bar`]).
fn holds_unseen(shown: &Value) -> bool {
    shown["items"].as_array().is_some_and(Vec::is_empty) && (shown["line"] == actions::PAUSED || shown["line"].is_string() && shown["bar"]["idle"]["line"] == actions::PAUSED)
}

/// Whether `shown`'s agent reads what's sent while it works at its next step, as [`actions::bar`]
/// said it.
fn steers(shown: &Value) -> bool {
    shown["bar"]["running"]["menu"].is_null()
}

fn wake_summary(text: &str, metadata: Option<&Value>) -> Option<String> {
    let note = text.strip_prefix("[Wake-up] ")?.trim();
    let stored = metadata
        .and_then(|metadata| metadata.pointer("/kuvo/wake/summary"))
        .and_then(Value::as_str)
        .map(|summary| summary.split_whitespace().collect::<Vec<_>>().join(" "));
    if let Some(stored) = stored.filter(|summary| !summary.is_empty()) {
        return Some(String::from_utf16_lossy(
            &stored.encode_utf16().take(300).collect::<Vec<_>>(),
        ));
    }
    let line = note
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default();
    let plain = line.replace(['*', '`'], "");
    let plain = plain
        .trim_start_matches(|ch: char| ch.is_whitespace() || matches!(ch, '#' | '>' | '-'))
        .trim();
    let sentence = plain
        .char_indices()
        .find_map(|(index, ch)| {
            let after = index + ch.len_utf8();
            (matches!(ch, '.' | '!' | '?' | '…')
                && plain[after..]
                    .chars()
                    .next()
                    .is_none_or(char::is_whitespace))
            .then_some(&plain[..after])
        })
        .unwrap_or(plain);
    if sentence.is_empty() {
        Some("Wake-up".to_owned())
    } else if sentence.encode_utf16().count() > 300 {
        let clipped =
            String::from_utf16_lossy(&sentence.encode_utf16().take(299).collect::<Vec<_>>());
        Some(format!("{}…", clipped.trim_end()))
    } else {
        Some(sentence.to_owned())
    }
}

pub(crate) fn format_refusal(error: &io::Error) -> Option<Refusal> {
    use kuvo_protocol::version::{FormatRefusalCode, UnsupportedFormatVersion};

    let format = error.get_ref()?.downcast_ref::<format::Error>()?;
    matches!(format, format::Error::Unsupported { .. }).then(|| {
        Refusal::json(
            StatusCode::CONFLICT,
            json!(UnsupportedFormatVersion {
                code: FormatRefusalCode::UnsupportedFormatVersion,
                message: error.to_string(),
            }),
        )
    })
}

fn save_failed(error: io::Error) -> Refusal {
    if let Some(refusal) = format_refusal(&error) {
        return refusal;
    }
    Refusal::new(
        StatusCode::BAD_GATEWAY,
        format!("This computer couldn’t save the queue: {error}"),
    )
}

pub(crate) async fn inbox(
    engine: &Engine,
    target: Target<'_>,
    session: &str,
) -> Result<Vec<Inbox>, api::Error> {
    target.inbox(engine, session).await
}

pub(crate) async fn reached(
    _engine: &Engine,
    target: Target<'_>,
    session: &str,
    id: &str,
) -> Result<bool, api::Error> {
    target.confirm(session, id).await
}

pub(crate) async fn transcript_has(
    engine: &Engine,
    target: Target<'_>,
    session: &str,
    id: &str,
) -> Result<bool, api::Error> {
    target.has_message(engine, session, id).await
}

/// How long a command waits for the coding agents to find its conversation. Agents only slow to
/// answer (a busy computer) are said to be, for the client to try again. (Shorter than the
/// TypeScript box's two asks, 10 s then 20 s, on purpose: Send Now's own deadline comes first
/// past this, and would say it's still checking the send instead of that the agents are busy.)
const FINDING: Duration = Duration::from_secs(10);

pub(crate) async fn command_target(engine: &Engine, session: &str) -> Result<Place, Refusal> {
    let busy = |status, message: &str| Refusal::json(status, json!({ "message": message, "busy": true }));
    if engine.agent_source().is_none() {
        return Err(busy(
            StatusCode::SERVICE_UNAVAILABLE,
            "The coding agents on this computer are still starting. Try again in a moment.",
        ));
    }
    let found = tokio::time::timeout(FINDING, Place::agents(engine, session))
        .await
        .map_err(|_| {
            busy(
                StatusCode::GATEWAY_TIMEOUT,
                "This computer is busy: its coding agents didn't answer in time. Try again in a moment.",
            )
        })??;
    found.ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "There's no such conversation here."))
}

pub(crate) async fn snapshot(
    engine: &Engine,
    session: &str,
    items: bool,
) -> Result<Value, Refusal> {
    let queue = engine.queues.get(session).await.map_err(save_failed)?;
    if !items {
        return Ok(queue.shown(&engine.home));
    }
    if let Some(place) = Place::passive(engine, session).await
        && let Ok(inbox) = inbox(engine, place.target(), session).await
    {
        with_items(engine, session, queue, &inbox).await
    } else {
        let mut shown = queue.shown(&engine.home);
        shown["items"] = Value::Null;
        queue.bar(&mut shown, false, true);
        Ok(shown)
    }
}

impl Engine {
    /// Read the queue as the owning computer would show it locally.
    pub async fn owner_queue(&self, session: &str) -> Result<Value, Refusal> {
        command_target(self, session).await?;
        snapshot(self, session, false).await
    }
}

fn queue_failed(error: api::Error) -> Refusal {
    Refusal::new(StatusCode::BAD_GATEWAY, error.to_string())
}

pub(crate) async fn hold_arrival(
    engine: &Engine,
    target: Target<'_>,
    session: &str,
    id: &str,
) -> io::Result<()> {
    let rows = inbox(engine, target, session)
        .await
        .map_err(io::Error::other)?;
    let found = match rows.iter().find(|row| row.id == id && row.is_message()) {
        Some(row) if row.delivery == Delivery::Steer => {
            set_delivery(engine, target, session, id, Delivery::Queue)
                .await
                .is_ok()
        }
        Some(_) => true,
        None => false,
    };
    let mut held = Vec::new();
    if found {
        held.push(id.to_owned());
        for row in rows
            .iter()
            .filter(|row| row.id != id && row.is_message() && row.delivery == Delivery::Steer)
        {
            if set_delivery(engine, target, session, &row.id, Delivery::Queue)
                .await
                .is_ok()
            {
                held.push(row.id.clone());
            }
        }
    }
    let id = id.to_owned();
    engine
        .queues
        .put(session, move |state| {
            state.arriving.remove(&id);
            if found {
                let mut old = std::mem::take(&mut state.held);
                old.retain(|item| !held.contains(item));
                state.held = held;
                state.held.extend(old);
                state.hold_for_person();
            }
        })
        .await?;
    Ok(())
}

async fn set_delivery(
    engine: &Engine,
    target: Target<'_>,
    session: &str,
    id: &str,
    delivery: Delivery,
) -> Result<(), api::Error> {
    target.set_delivery(engine, session, id, delivery).await
}

pub(crate) async fn interrupt(
    engine: &Engine,
    target: Target<'_>,
    session: &str,
    resume: bool,
) -> Result<(), api::Error> {
    target.interrupt(engine, session, resume).await
}

async fn holding(
    engine: &Engine,
    session: &str,
    given: Vec<String>,
    turn: Option<String>,
    stopping: bool,
    caller: Option<(&kuvo_server::Caller, &tokio_util::sync::CancellationToken)>,
) -> Result<Value, Refusal> {
    let _admitted = crate::session_move::admit_queue_hold(engine, session).await?;
    let lease = command_target(engine, session).await?;
    if let Some((caller, cancel)) = caller {
        crate::consent::current(caller, cancel)?;
    }
    if stopping {
        if !given.is_empty() {
            let named = given.clone();
            let turns = given.iter().chain(&turn).cloned().collect::<Vec<_>>();
            engine
                .queues
                .put(session, move |queue| {
                    let expires = disk::now() + ARRIVING_FOR;
                    queue.stop(Hold::UserStop, &turns);
                    queue.arriving.extend(named.into_iter().map(|id| (id, expires)));
                })
                .await
                .map_err(save_failed)?;
        } else if caller.is_some() {
            // A direct Stop. For someone's work stop_work already saved the pause.
            engine.pause_for_user(session, false).await?;
        }
        return stop_admitted(engine, lease.target(), session, given, turn, Hold::UserStop).await;
    }
    let _turn = engine.turn(session).await;
    if let Some((caller, cancel)) = caller {
        crate::consent::current(caller, cancel)?;
    }
    hold_admitted(engine, lease.target(), session, given, None, Hold::Queue, false).await
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hold {
    /// The person holds what waits; the turn goes on.
    Queue,
    UserStop,
    /// The person stopped one that wasn't in a turn: with nothing waiting, its next message goes.
    UserStopAtRest,
    LeadStop,
}

async fn stop_admitted(
    engine: &Engine,
    target: Target<'_>,
    session: &str,
    given: Vec<String>,
    turn: Option<String>,
    how: Hold,
) -> Result<Value, Refusal> {
    // Keep our place even after the deadline. If the send comes back as we
    // interrupt, a Resume behind us must still have the last word.
    let mut place = std::pin::pin!(engine.turn(session));
    let until = tokio::time::Instant::now() + STOP_WAIT;
    if how == Hold::LeadStop {
        engine.queues.put(session, |queue| queue.stop(Hold::LeadStop, &[])).await.map_err(save_failed)?;
    }
    let permit = tokio::time::timeout_at(until, &mut place).await;
    hold_admitted(engine, target, session, given, turn, how, permit.is_err()).await
}

/// The turns a stop now is for: `turn`, where it says one, else the one under way, or any that what
/// was sent as it came (`given`) began.
async fn stopped_turns(target: Target<'_>, session: &str, given: &[String], turn: Option<&str>) -> Vec<String> {
    let under_way = match turn {
        Some(turn) => Some(turn.to_owned()),
        None => target.0.current_turn(session).await.unwrap_or_else(|error| {
            eprintln!("Kuvo could not tell which turn of {session} is stopped: {error}");
            None
        }),
    };
    given.iter().cloned().chain(under_way).collect()
}

/// `turn`: the one a Stop is for, where it says. Another begun since (but by a message of `given`,
/// which the Stop took with it) goes on; what waits is held all the same.
async fn hold_admitted(
    engine: &Engine,
    target: Target<'_>,
    session: &str,
    given: Vec<String>,
    turn: Option<String>,
    how: Hold,
    overdue: bool,
) -> Result<Value, Refusal> {
    let mut turns = match how {
        Hold::Queue => Vec::new(),
        _ if overdue => given.iter().chain(&turn).cloned().collect(),
        _ => stopped_turns(target, session, &given, turn.as_deref()).await,
    };
    // A person's pause stays theirs. A message still being handed over
    // also means we can't decide the queue is empty yet.
    let mut keep_pause = false;
    if how != Hold::Queue || !given.is_empty() {
        let named = given.clone();
        let pending = overdue.then(|| (engine.queues.handing.clone(), session.to_owned()));
        (_, (keep_pause, turns)) = engine
            .queues
            .change(session, false, move |queue, _| {
                let theirs = queue.held_for_person();
                // Mark the send in the same write that names it. Its late
                // reply can only read this Stop or a newer decision.
                let sending = pending.is_some_and(|(sends, session)| sends.stop(&session, &mut turns));
                if how != Hold::Queue {
                    queue.stop(how, &turns);
                }
                let expires = disk::now() + ARRIVING_FOR;
                queue.arriving.extend(named.into_iter().map(|id| (id, expires)));
                Ok((theirs || sending, turns))
            })
            .await
            .map_err(save_failed)?;
    }
    if overdue {
        // Send the interrupt without waiting for any more agent replies.
        if turn.is_some() {
            target.interrupt_turns(session, turns.clone()).await.map_err(queue_failed)?;
        } else {
            let (current, stopped) = tokio::join!(biased;
                target.0.current_turn(session),
                interrupt(engine, target, session, false),
            );
            stopped.map_err(queue_failed)?;
            if let Ok(Some(id)) = current && !turns.contains(&id) {
                turns.push(id);
            }
        }
    }
    let initial = inbox(engine, target, session).await.map_err(queue_failed)?;
    let mut held = Vec::new();
    for id in given.iter().chain(
        initial
            .iter()
            .filter(|row| row.delivery == Delivery::Steer)
            .map(|row| &row.id),
    ) {
        if held.contains(id) {
            continue;
        }
        if let Some(item) = initial.iter().find(|row| &row.id == id && row.is_message())
            && (item.delivery == Delivery::Queue
                || set_delivery(engine, target, session, id, Delivery::Queue)
                    .await
                    .is_ok())
        {
            held.push(id.clone());
        }
    }
    let remaining = inbox(engine, target, session).await.unwrap_or(initial);
    for summary in remaining
        .iter()
        .filter(|row| !row.is_message() && how != Hold::Queue)
    {
        let _ = target.take_back(engine, session, &summary.id).await;
    }
    let queue = engine
        .queues
        .put(session, move |queue| {
            // (With nothing waiting, the next message starts it again.)
            let by = queue.hold.owner().unwrap_or(HeldBy::Person);
            if matches!(how, Hold::UserStopAtRest | Hold::LeadStop) && !keep_pause && queue.waits_for_you.is_none() {
                queue.hold.pause = None;
            }
            queue.keep_held(held, &remaining, by);
            // Stopping an empty conversation cancels an automatic continuation.
            if how != Hold::Queue && queue.order(&remaining).is_empty() {
                queue.interrupted_at = None;
                if queue.plan().is_none() { queue.hold.wait = Wait::None; }
            }
            if how == Hold::Queue && queue.is_paused() {
                queue.hold_for_person();
            }
        })
        .await
        .map_err(save_failed)?;
    if how != Hold::Queue {
        // Stop at rest still withdraws a posted question. A Stop for an earlier
        // turn holds the queue but leaves the current turn and its question alone.
        if turn.is_none() || target.0.current_turn(session).await
            .is_ok_and(|current| current.is_none_or(|id| turns.contains(&id)))
        {
            engine.withdraw_mac_request(session).await;
        }
        match turn {
            _ if overdue => Ok(()),
            Some(_) => target.interrupt_turns(session, turns.clone()).await,
            None => {
                // (The line may have begun another before it was held: that's the one that ends, and
                // its end can be told before the interrupt returns.)
                if let Ok(Some(now)) = target.0.current_turn(session).await
                    && !turns.contains(&now)
                {
                    turns.push(now);
                    let turns = turns.clone();
                    engine.queues.put(session, move |queue| queue.note_stop(how, &turns)).await.map_err(save_failed)?;
                }
                interrupt(engine, target, session, false).await
            }
        }
        .map_err(queue_failed)?;
        // (A turn the interrupt found ended had ended by itself before now, at a limit perhaps.)
        engine.queues.put(session, move |queue| queue.note_stop(how, &turns)).await.map_err(save_failed)?;
    }
    Ok(queue.shown(&engine.home))
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Advance {
    Steer,
    Now,
    /// Only a direct command from a client may retry an unconfirmed adapter handoff.
    RetryNow,
    AfterTurn,
}

pub(crate) async fn advance(
    engine: &Engine,
    target: Target<'_>,
    session: &str,
    id: &str,
    how: Advance,
) -> Result<bool, Refusal> {
    advance_batch(engine, target, session, id, how, &[]).await
}

async fn advance_batch(
    engine: &Engine,
    target: Target<'_>,
    session: &str,
    id: &str,
    how: Advance,
    entries: &[Inbox],
) -> Result<bool, Refusal> {
    let running = is_running(engine, target, session)
        .await
        .map_err(queue_failed)?;
    if how == Advance::AfterTurn && running {
        return Ok(true);
    }
    if how == Advance::AfterTurn {
        let saved = engine.queues.get(session).await.map_err(save_failed)?;
        if saved.ordered {
            // The agent commits the end before becoming idle. Its notification
            // may still be pending, or lost across restart. Settle the same
            // end under this turn before admitting any later user row.
            let page = target.recent(engine, session, 6).await.map_err(queue_failed)?;
            if !ran_since_failed(&page)
                && let Some(end) = failed_end(&page)
                && let Some(at) = end["time"]["created"].as_u64()
                && saved.resumed.is_none_or(|resumed| at > resumed)
                && !page.iter().find(|row| row["type"] != "idle")
                    .is_some_and(|row| row["type"] == "compaction" && row["status"] == "failed")
            {
                let stop = limit::classify(&end["error"], at);
                Box::pin(react_locked(engine, session, QueueEvent::Failed(stop), at, &mut false))
                    .await.map_err(save_failed)?;
                return Ok(false);
            }
        }
    }
    if matches!(how, Advance::AfterTurn | Advance::Steer)
        && limit::hold_at_cap(engine, target, session).await.map_err(save_failed)?
    {
        return Ok(true);
    }
    // (Waiting for its project to be here, or for a model: nothing goes, sent now or not.)
    if engine.holds(session) || engine.queues.get(session).await.map_err(save_failed)?.hold.account() {
        return Ok(true);
    }
    // (A coding agent's line starts none the box holds: let go first, so it may start this one.)
    let news = entries.iter().filter(|item| item.is_routine()).map(|item| item.id.clone()).collect::<HashSet<_>>();
    let item = id.to_owned();
    let current = engine
        .queues
        .put(session, move |queue| {
            if how == Advance::AfterTurn && queue.is_paused() { return; }
            let routine = |held: &String| news.contains(held);
            queue.held.retain(|held| *held != item && !routine(held));
            queue.came_held.retain(|held| *held != item && !routine(held));
            queue.order.retain(|ordered| !routine(ordered));
            if matches!(how, Advance::Now | Advance::RetryNow) {
                if let Some(row) = queue.waiting.iter_mut().find(|row| row.id == item) {
                    row.send_now = true;
                }
            }
        })
        .await
        .map_err(save_failed)?;
    if how == Advance::AfterTurn && current.is_paused() { return Ok(false); }
    if current.waiting.iter().any(|row| row.id == id && row.edit_hold) {
        return Ok(false);
    }
    // (Resumed as of before it's sent: its turn may end at once, at a limit, before the send
    // answers, and that end holds it again, #5749.)
    let sending = disk::now();
    if current.contains(id) {
        if !hand_on(engine, target, session, id, how, &current).await? {
            return Ok(false);
        }
        if how != Advance::AfterTurn {
            engine
                .queues
                .put(session, move |queue| {
                    if queue.stopped_by == current.stopped_by { queue.release_from(sending); }
                })
                .await
                .map_err(save_failed)?;
        }
        return Ok(true);
    }
    if saved_removal(engine, session, id)
        .await
        .map_err(save_failed)?
        .is_some_and(|removal| !removal.complete)
    {
        return Ok(false);
    }
    let inbox = inbox(engine, target, session).await.map_err(queue_failed)?;
    let Some(item) = inbox.iter().find(|item| item.id == id && item.is_message()) else {
        return Ok(false);
    };
    if item.unconfirmed && how != Advance::RetryNow {
        return Ok(false);
    }
    if item.edit_hold || item.handed_over {
        return Ok(false);
    }
    let _sending = handoff::begin(engine, session, id);
    if dispatch_queue(engine, session, how, &current).await?.is_none() {
        return Ok(false);
    }
    // Releasing routine news lets the agent's timer or next prompt take it.
    // Only an explicit Send Now may override its deadline or deferral.
    let now = matches!(how, Advance::Now | Advance::RetryNow) || (!running && !item.is_routine());
    let begins = match target.0.advance_line(session, id, now, how == Advance::RetryNow).await {
        Ok(begins) => begins && !item.is_routine(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(save_failed(error)),
    };
    let release = (now || begins) && how != Advance::AfterTurn;
    finish_advance(engine, session, id, sending, current.stopped_by, release).await?;
    Ok(true)
}

async fn finish_advance(
    engine: &Engine,
    session: &str,
    id: &str,
    sending: u64,
    before: Option<LastStop>,
    release: bool,
) -> Result<(), Refusal> {
    let id = id.to_owned();
    engine
        .queues
        .put(session, move |queue| {
            queue.held.retain(|held| *held != id);
            queue.order.retain(|ordered| *ordered != id);
            queue.came_held.retain(|held| *held != id);
            // This send can restart the very message Stop named. Only a
            // change of Stop during the send supersedes that choice.
            if release && queue.stopped_by == before {
                queue.release_from(sending);
            }
        })
        .await
        .map_err(save_failed)?;
    Ok(())
}

/// Send Now can override an existing pause. A Stop saved while the agent
/// was looking up the message or model supersedes even Send Now.
async fn dispatch_queue(engine: &Engine, session: &str, how: Advance, before: &Queue) -> Result<Option<Queue>, Refusal> {
    let current = engine.queues.get(session).await.map_err(save_failed)?;
    if current.stopped_by != before.stopped_by || (how == Advance::AfterTurn && current.is_paused()) {
        return Ok(None);
    }
    Ok(Some(current))
}

/// Hands a message the queue keeps to its conversation. Its agent's line takes its row over with
/// the change that puts it there: stopped at any point, it waits in one of the two.
async fn hand_on(engine: &Engine, target: Target<'_>, session: &str, id: &str, how: Advance, before: &Queue) -> Result<bool, Refusal> {
    if saved_removal(engine, session, id)
        .await
        .map_err(save_failed)?
        .is_some_and(|removal| !removal.complete)
    {
        return Ok(false);
    }
    // A subagent's message can already be in its conversation. Check the
    // pause after both the lookup and the agent's model selection.
    if !reached(engine, target, session, id).await.map_err(queue_failed)? {
        let _sending = target.prepare(engine, session, id).await.map_err(queue_failed)?;
        let Some(current) = dispatch_queue(engine, session, how, before).await? else {
            return Ok(false);
        };
        let Some(row) = current.waiting.iter().find(|row| row.id == id) else {
            return Ok(false);
        };
        let prompt = Prompt { delivery: Delivery::Steer, send_now: row.send_now, ..Prompt::clone(&row.prompt) };
        #[cfg(debug_assertions)]
        kuvo_store::test_stop::at("queue-marked");
        target.prompt(session, &prompt).await.map_err(queue_failed)?;
        #[cfg(debug_assertions)]
        kuvo_store::test_stop::at("queue-in-line");
        if !reached(engine, target, session, id).await.map_err(queue_failed)? {
            return Err(Refusal::new(StatusCode::BAD_GATEWAY, "A waiting message was not confirmed."));
        }
    }
    engine.queues.clear(session, id, true).await.map_err(save_failed)?;
    Ok(true)
}

/// The conversation's turn, for a change to one of its messages: one being handed to its agent is
/// decided once it has been. None if that takes long.
async fn turn_for_change(engine: &Engine, session: &str) -> Option<crate::turns::Turn> {
    tokio::time::timeout(HANDOFF_WAIT, engine.turn(session)).await.ok()
}

async fn is_running(
    engine: &Engine,
    target: Target<'_>,
    session: &str,
) -> Result<bool, api::Error> {
    target.is_running(engine, session).await
}

async fn resume_queue(
    engine: &Engine,
    session: &str,
    call: &RouteCall<()>,
) -> Result<Value, Refusal> {
    let _turn = engine.turn(session).await;
    let _admitted = crate::session_move::admit(engine, session, None).await?;
    let lease = command_target(engine, session).await?;
    crate::consent::current(&call.request.caller, &call.cancel)?;
    resume_on(engine, lease.target(), session, true).await
}

pub(crate) async fn resume_move(
    engine: &Engine,
    target: Target<'_>,
    session: &str,
    movement: &str,
) -> Result<(), Refusal> {
    let _turn = engine.turn(session).await;
    let _admitted = crate::session_move::admit(engine, session, Some(movement)).await?;
    resume_on(engine, target, session, false).await.map(|_| ())
}

/// `BotEngine::is_being_given`.
pub(crate) async fn is_being_given(engine: &Engine, session: &str) -> bool {
    let Some(place) = Place::passive(engine, session).await else { return false };
    let agents = place.target().0;
    let Ok(Some(turn)) = agents.current_turn(session).await else { return false };
    let rows = agents.recent(session, 10).await.unwrap_or_default();
    // (The answer's row is there as the turn begins, still empty.)
    let empty = |row: &Value| row["type"] == "assistant" && row["content"].as_array().is_none_or(|parts| {
        parts.iter().all(|part| part["type"] == "text" && part["text"].as_str().is_none_or(str::is_empty))
    });
    rows.iter().find(|row| !empty(row)).is_some_and(|row| {
        row["id"] == turn.as_str() && passed_on_by(row["text"].as_str().unwrap_or_default(), row.get("metadata")).is_some()
    })
}

/// How `session`'s queue is held, for the agent that started it; with `resume`, let go where its
/// agent's stop or a failed turn holds it.
pub(crate) async fn led_queue(engine: &Engine, session: &str, resume: bool) -> Result<crate::LedQueue, Refusal> {
    use crate::{FirstWaiting, LedQueue, Resumed};
    let _turn = engine.turn(session).await;
    let _admitted = crate::session_move::admit(engine, session, None).await?;
    let lease = command_target(engine, session).await?;
    let queue = engine.queues.get(session).await.map_err(save_failed)?;
    if queue.held_for_person() {
        return Ok(LedQueue::UsersPause);
    }
    if queue.held_for_sign_in() {
        let line = queue.sign_in().filter(|_| !queue.unread_sign_in)
            .map(|stop| format!("Waiting for a sign-in to {}.", stop.need.account.name))
            .unwrap_or_else(|| "Checking the sign-in.".into());
        return Ok(LedQueue::ForUser(line));
    }
    if let Some(wait) = &queue.waits_for_you {
        return Ok(LedQueue::ForUser(limit::waits_line(wait.reason).into()));
    }
    if let Some(stop) = queue.hold.limit().filter(|stop| !stop.releasing) {
        return Ok(LedQueue::Limit(limit::line(&engine.home, stop)));
    }
    if !queue.is_paused() {
        return Ok(LedQueue::Open);
    }
    let target = lease.target();
    let waiting = inbox(engine, target, session).await.map_err(queue_failed)?;
    let waited = queue.order(&waiting);
    if !resume {
        return Ok(LedQueue::Paused(waited.len()));
    }
    let under_way = is_running(engine, target, session).await.map_err(queue_failed)?;
    // (While the stopped turn hasn't ended, the message it began with is its agent's too.)
    let given = |row: &Inbox| row.is_given() || under_way && row.preparing;
    let unconfirmed = waited.iter().filter(|id| waiting.iter().any(|row| row.id == **id && given(row))).count();
    resume_on(engine, target, session, false).await?;
    let first = match queue.next(&waiting) {
        _ if under_way => FirstWaiting::AfterTurn,
        Some(id) if engine.queues.get(session).await.map_err(save_failed)?.contains(id)
            || !is_running(engine, target, session).await.map_err(queue_failed)?
                && inbox(engine, target, session).await.map_err(queue_failed)?.iter().any(|row| row.id == id) => FirstWaiting::Waits,
        _ => FirstWaiting::Went,
    };
    Ok(LedQueue::Resumed(Resumed { waited: waited.len() - unconfirmed, unconfirmed, first }))
}

/// The conversation is on `model` now: what waits at another's limit goes on.
pub(crate) async fn model_selected(engine: &Engine, session: &str, model: &Value, at: u64) -> io::Result<()> {
    let text = |field: &str| model[field].as_str().unwrap_or_default().to_owned();
    react(engine, session, QueueEvent::Model { provider: text("providerID"), model: text("id") }, at).await
}

async fn resume_on(engine: &Engine, target: Target<'_>, session: &str, person: bool) -> Result<Value, Refusal> {
    let prior = engine.queues.get(session).await.map_err(save_failed)?;
    if prior.held_for_sign_in() {
        if !person || !prior.can_retry_sign_in { return Ok(prior.shown(&engine.home)); }
        let retry = engine.queues.put(session, Queue::clear_refusal).await.map_err(save_failed)?;
        sign_in::release(engine, target, session, &retry).await.map_err(save_failed)?;
        return Ok(engine.queues.get(session).await.map_err(save_failed)?.shown(&engine.home));
    }
    let saved = engine
        .queues
        .put(session, Queue::resume)
        .await
        .map_err(save_failed)?;
    if saved.hold.limit().is_some() {
        // The reset may already have passed while the person held the queue.
        limit::release_ready(engine, target, session, &saved).await.map_err(save_failed)?;
    } else if !saved.is_paused() && !is_running(engine, target, session).await.map_err(queue_failed)? {
        let inbox = inbox(engine, target, session).await.map_err(queue_failed)?;
        advance_next(engine, target, session, &saved, &inbox).await?;
    }
    Ok(engine
        .queues
        .get(session)
        .await
        .map_err(save_failed)?
        .shown(&engine.home))
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct CarriedQueue {
    #[serde(flatten, with = "owner")]
    hold: QueueHold,
    held: Vec<String>,
    waiting: Vec<CarriedWaiting>,
    #[serde(default, rename = "afterSignIn", skip_serializing_if = "std::ops::Not::not")]
    ordered: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    order: Vec<String>,
}

#[derive(Deserialize, Serialize)]
struct CarriedWaiting {
    shown: Waiting,
    message: Prompt,
}

fn move_message_id(session: &str, turn: &str) -> String {
    format!("msg_{}", &hex::encode(Sha256::digest(format!("move/{session}/{turn}")))[..32])
}

impl Queue {
    fn move_message(&mut self, id: String, text: String, at: u64) {
        let mut prompt = Prompt { id: id.clone(), text: text.clone(), ..Default::default() };
        prompt.mark_person(false);
        self.waiting.insert(0, Waiting {
            id: id.clone(), text, at, prompt: Arc::new(prompt), ..Default::default()
        });
        // Without a rank, messages already in the agent's line precede
        // everything kept here, including the work they were waiting for.
        self.order.insert(0, id);
    }

    /// A recovered agent can have moved an item between the line and the
    /// resident queue. Both owners use these same ranks on release.
    fn rank_move(&mut self, waiting: &[String], cut: Option<String>) {
        self.order = waiting.to_vec();
        if let Some(id) = cut.filter(|id| self.contains(id)) {
            self.order.retain(|other| *other != id);
            self.order.insert(0, id);
        }
    }

    /// Only edit the snapshot. If the move fails, a cut resumes locally
    /// with its original instruction and a completed turn stays quiet.
    fn going_on(&mut self, session: &str, next: crate::MoveNext<'_>) {
        let cut = next.turns.and_then(|turns| turns[session].as_str()).map(|turn| move_message_id(session, turn));
        let interrupted = self.waiting.iter().position(|row| Some(&row.id) == cut.as_ref());
        if interrupted.is_none() && next.then.is_none() { return; }
        let work = next.then.unwrap_or("Continue the work you were doing from where you stopped.");
        let text = format!("First tell the user you’re now working on {}. Then go on with the job. {work}", next.destination);
        let row = if let Some(index) = interrupted {
            let row = &mut self.waiting[index];
            Arc::make_mut(&mut row.prompt).text = text.clone();
            row.text = text;
            row
        } else {
            let id = move_message_id(session, next.movement);
            if self.contains(&id) { return; }
            self.move_message(id, text, next.at);
            &mut self.waiting[0]
        };
        // This is Kuvo's instruction, never a new request from the person.
        // A bot continuing its own job still owes them its answer.
        if next.answers_you {
            Arc::make_mut(&mut row.prompt).metadata = Some(json!({"kuvo":{"person":false,"answersYou":true}}));
        }
    }
}

/// Keep the continuation in the queue owned by the conversation. Cancellation
/// releases it here, a switch releases it there. Its id is stable across retries.
pub(crate) async fn continue_move(engine: &Engine, session: &str, turn: &str, waiting: Option<&[String]>) -> io::Result<()> {
    let _guard = engine.turn(session).await;
    let id = move_message_id(session, turn);
    let waiting = waiting.map(<[String]>::to_vec);
    engine.queues.put(session, move |state| {
        if !state.contains(&id) {
            state.move_message(id.clone(), "Your turn was interrupted. Continue the work you were doing from where you stopped.".into(), disk::now());
        }
        if let Some(waiting) = waiting { state.rank_move(&waiting, Some(id)); }
    }).await.map(drop)
}

pub(crate) async fn pack_move(
    engine: &Engine,
    target: Target<'_>,
    sessions: &[String],
    next: Option<crate::MoveNext<'_>>,
) -> Result<BTreeMap<String, Value>, MoveEngineError> {
    let mut packed = BTreeMap::new();
    for (index, session) in sessions.iter().enumerate() {
        let mut state = engine
            .queues
            .get(session)
            .await
            .map_err(MoveEngineError::UnreadableQueue)?;
        let mut entries = inbox(engine, target, session).await?;
        if entries.iter().any(|entry| entry.unconfirmed || entry.preparing || entry.send_now)
            || state.waiting.iter().any(|row| row.send_now)
        {
            return Err(MoveEngineError::WaitingQueue);
        }
        // Check ownership *before* adding any instruction to the snapshot.
        // The reservation owns the idle line too. Keep the turn check
        // for older journals, where steers still belong to the agent.
        let reserved = next.and_then(|next| next.waiting).and_then(|lines| lines.get(session));
        let owns_line = reserved.is_some() || state.in_turn() || next.is_some_and(|next| {
            next.turns.is_some_and(|turns| turns[session].is_string())
        });
        if reserved.is_some() {
            // A steer that never reached the turn belongs behind its
            // continuation. Change delivery in the departing copy only.
            // The handoff checks below still reject anything already taken.
            for entry in &mut entries {
                if entry.is_queued() { continue; }
                let personal = entry.kind.as_deref() == Some("user")
                    && message_origin::from_person(entry.text().unwrap_or_default(), entry.metadata());
                let completion = entry.is_routine()
                    && entry.metadata().is_some_and(|m| m["kuvo"]["nativeCompletion"] == true);
                if personal || completion { entry.delivery = Delivery::Queue; }
            }
        }
        if !state.is_paused() && entries.iter().any(|entry| {
            !owns_line || !entry.is_queued() || !entry.is_message()
                || entry.handed_over || entry.taken || entry.edit_hold || entry.turn_wait.is_some()
        }) {
            return Err(MoveEngineError::WaitingQueue);
        }
        if let Some(mut next) = next {
            // The explicit job belongs only to the root. Each side or
            // companion still gets its own cut and destination, if any.
            if index != 0 {
                next.then = None;
                next.answers_you = false;
            }
            // Preserve the approved order across a runtime handover. The
            // continuation, if present, always precedes these ranks.
            if let Some(order) = reserved.filter(|order| !order.is_empty()) {
                let cut = next.turns.and_then(|turns| turns[session].as_str())
                    .map(|turn| move_message_id(session, turn));
                state.rank_move(order, cut);
            }
            if !next.destination.is_empty() { state.going_on(session, next); }
        }
        if !state.is_paused() && state.waiting.is_empty() && entries.is_empty() {
            continue;
        }
        if state
            .waiting
            .iter()
            .map(|item| &item.id)
            .collect::<HashSet<_>>()
            .len()
            != state.waiting.len()
        {
            return Err(MoveEngineError::WaitingQueue);
        }
        let mut ids = BTreeMap::new();
        let mut waiting = Vec::new();
        for id in state.order(&entries) {
            let carried = if let Some(shown) = state.waiting.iter().find(|row| row.id == id) {
                let mut message = Prompt::clone(&shown.prompt);
                message.files = carry_prompt_files(std::mem::take(&mut message.files))
                    .await
                    .map_err(|error| MoveEngineError::UnreadableQueue(error))?;
                let mut shown = shown.clone();
                shown.send_now = false;
                shown.edit_hold = false;
                shown.edit_lease = 0;
                message.send_now = false;
                shown.files = file_names(&message.files);
                CarriedWaiting { shown, message }
            } else {
                let entry = entries
                    .iter()
                    .find(|entry| entry.id == id && entry.kind.as_deref() == Some("user"))
                    .ok_or(MoveEngineError::WaitingQueue)?;
                let own_id = if send::valid_id(id) {
                    id.into()
                } else {
                    format!("msg_{}", &hex::encode(Sha256::digest(id.as_bytes()))[..32])
                };
                let files = carry_prompt_files(entry.files().to_owned())
                    .await
                    .map_err(|error| MoveEngineError::UnreadableQueue(error))?;
                let (words, from) = entry.shown();
                CarriedWaiting {
                    shown: Waiting {
                        id: own_id,
                        text: words,
                        from,
                        files: file_names(&files),
                        at: disk::now(),
                        news: is_news(entry.metadata()),
                        ..Waiting::default()
                    },
                    message: Prompt {
                        id: String::new(),
                        text: entry.text().ok_or(MoveEngineError::WaitingQueue)?.into(),
                        delivery: Delivery::Queue,
                        send_now: false,
                        files,
                        metadata: entry.metadata().cloned(),
                    },
                }
            };
            let mut carried = carried;
            carried.message.id = carried.shown.id.clone();
            ids.insert(id, carried.shown.id.clone());
            waiting.push(carried);
        }
        if ids.values().collect::<HashSet<_>>().len() != ids.len() {
            return Err(MoveEngineError::WaitingQueue);
        }
        // Only the local sign-in stop stays behind. The regular move format
        // carries an interrupted turn as one queued continuation, or the
        // messages that will continue it. Old work still needs a human.
        let mut hold = state.hold.clone();
        if waiting.is_empty()
            && let Some(at) = state.interruption(target, session).await.map_err(MoveEngineError::UnreadableQueue)?
        {
            let message = limit::continuation(engine, "Go on with what you were doing before the move.")
                .map_err(MoveEngineError::UnreadableQueue)?;
            waiting.push(CarriedWaiting {
                shown: Waiting {
                    id: message.id.clone(),
                    text: message.text.clone(),
                    from: Some("Kuvo".into()),
                    at,
                    ..Default::default()
                },
                message,
            });
        }
        if let Wait::SignIn(stop) = &state.hold.wait {
            let now = disk::now();
            let old = now.saturating_sub(stop.since) > limit::OLD || limit::waited_too_long(&state, now);
            // Retain no login information. The receiver checks its own slot.
            hold.wait = Wait::None;
            if old && hold.pause.is_none() { hold.pause = Some(HeldBy::Age); }
        } else if state.held_for_sign_in() && limit::waited_too_long(&state, disk::now()) {
            hold.pause = Some(HeldBy::Age);
        }
        let carried = CarriedQueue {
            hold,
            ordered: state.ordered,
            held: state
                .held
                .iter()
                .filter_map(|id| ids.get(id.as_str()).cloned())
                .collect(),
            order: if state.order.is_empty() {
                Vec::new()
            } else {
                waiting.iter().map(|entry| entry.shown.id.clone()).collect()
            },
            waiting,
        };
        packed.insert(
            session.clone(),
            serde_json::to_value(carried)
                .map_err(|error| MoveEngineError::Storage(error.into()))?,
        );
    }
    Ok(packed)
}

pub(crate) async fn place_move(
    engine: &Engine,
    sessions: &[String],
    wanted: BTreeMap<String, Value>,
) -> io::Result<Vec<String>> {
    let mut all_ids = HashSet::new();
    let mut queues = BTreeMap::new();
    for (id, mut row) in wanted {
        row.as_object_mut().map(owner::settle);
        let mut row: CarriedQueue = serde_json::from_value(row)?;
        let mut ids = HashSet::new();
        if !sessions.contains(&id) {
            return Err(unreadable_move_queue());
        }
        for carried in &mut row.waiting {
            if carried.shown.id != carried.message.id
                || !send::valid_id(&carried.shown.id)
                || !all_ids.insert(carried.shown.id.clone())
            {
                return Err(unreadable_move_queue());
            }
            ids.insert(carried.shown.id.clone());
            portable_files(&carried.message.files)?;
            carried.shown.send_now = false;
            // (An older computer's queue comes without it.)
            carried.shown.news = is_news(carried.message.metadata.as_ref());
            carried.message.send_now = false;
        }
        if row
            .held
            .iter()
            .chain(&row.order)
            .any(|id| !ids.contains(id))
            || row.order.iter().collect::<HashSet<_>>().len() != row.order.len()
        {
            return Err(unreadable_move_queue());
        }
        queues.insert(id, row);
    }
    let mut unpaused = Vec::new();
    for (id, mut row) in queues {
        for carried in &mut row.waiting {
            let files = std::mem::take(&mut carried.message.files);
            carried.message.files = crate::attachments::aside(engine, &id, files).await;
        }
        let _turn = engine.turn(&id).await;
        forget_moved(engine, &id).await?;
        let was_held = row.hold.owner().is_some();
        engine
            .queues
            .put(&id, move |state| {
                // (One that wasn't paused is let go once the move is done.)
                state.hold = row.hold;
                if !was_held { state.hold.pause = Some(HeldBy::Unknown); }
                state.waiting = row.waiting.into_iter().map(|item| Waiting { prompt: Arc::new(item.message), ..item.shown }).collect();
                state.ordered = row.ordered;
                state.held = row.held;
                state.order = row.order;
            })
            .await?;
        if !was_held {
            unpaused.push(id);
        }
    }
    Ok(unpaused)
}

pub(crate) async fn forget_moved(engine: &Engine, session: &str) -> io::Result<()> {
    engine.queues.put(session, |queue| *queue = Queue::default()).await.map(drop)
}

fn portable_files(files: &[Value]) -> io::Result<Vec<Value>> {
    let portable = sendable(files);
    if portable.len() != files.len()
        || portable.iter().any(|file| {
            !file["uri"].as_str().is_some_and(|uri| {
                uri.starts_with("data:")
                    && uri
                        .split_once(',')
                        .is_some_and(|(kind, _)| kind.ends_with(";base64"))
            })
        })
    {
        return Err(unreadable_move_queue());
    }
    Ok(portable)
}

async fn carry_prompt_files(files: Vec<Value>) -> io::Result<Vec<Value>> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    tokio::task::spawn_blocking(move || files.iter().map(carry_prompt_file).collect()).await?
}

fn carry_prompt_file(file: &Value) -> io::Result<Value> {
    const MAX: u64 = 20 * 1024 * 1024;
    let name = file["name"].as_str();
    let uri = file
        .pointer("/source/uri")
        .and_then(Value::as_str)
        .or_else(|| file["uri"].as_str());
    let mime = file["mime"].as_str().filter(|mime| !mime.is_empty());
    let (uri, name) = if let Some(uri) = uri.filter(|uri| {
        uri.starts_with("data:")
            && uri
                .split_once(',')
                .is_some_and(|(label, _)| label.ends_with(";base64"))
    }) {
        (uri.to_owned(), name.map(str::to_owned))
    } else if let Some(data) = file["data"].as_str() {
        let mime = mime.unwrap_or("application/octet-stream");
        (
            format!("data:{mime};base64,{data}"),
            name.map(str::to_owned),
        )
    } else {
        let path = uri
            .filter(|uri| uri.starts_with("file:"))
            .and_then(|uri| url::Url::parse(uri).ok())
            .and_then(|url| url.to_file_path().ok())
            .ok_or_else(unreadable_move_queue)?;
        kuvo_os::given_path::check(&path, None)?;
        let before = std::fs::metadata(&path).map_err(|_| unreadable_move_queue())?;
        if !before.is_file() || before.len() > MAX {
            return Err(unreadable_move_queue());
        }
        let file = std::fs::File::open(&path).map_err(|_| unreadable_move_queue())?;
        let mut bytes = Vec::with_capacity(before.len() as usize);
        file.take(MAX + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| unreadable_move_queue())?;
        if bytes.len() as u64 != before.len() {
            return Err(unreadable_move_queue());
        }
        let mime = mime.unwrap_or_else(|| carried_mime(&path));
        let name = name
            .or_else(|| path.file_name().and_then(|name| name.to_str()))
            .map(str::to_owned);
        (
            format!("data:{mime};base64,{}", STANDARD.encode(bytes)),
            name,
        )
    };
    let mut carried = json!({"uri":uri});
    if let Some(name) = name {
        carried["name"] = name.into();
    }
    Ok(carried)
}

fn carried_mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("heic") => "image/heic",
        Some("pdf") => "application/pdf",
        Some("txt") => "text/plain",
        Some("md") => "text/markdown",
        Some("json") => "application/json",
        _ => "application/octet-stream",
    }
}

fn unreadable_move_queue() -> io::Error {
    io::Error::other("Some messages waiting to be sent didn’t come through. Try again.")
}

fn queue_item(call: &RouteCall<()>) -> Result<String, Refusal> {
    percent_decode_str(call.param("item").unwrap_or_default())
        .decode_utf8()
        .ok()
        .filter(|id| !id.is_empty())
        .map(|id| id.into_owned())
        .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "Give a message ID."))
}

fn not_waiting() -> Refusal {
    Refusal::new(
        StatusCode::NOT_FOUND,
        "It isn’t waiting any more.",
    )
}

/// The files whose change changes what a conversation's queue here shows.
pub(crate) fn follow_files(home: &Path) -> kuvo_os::watch::FileSet {
    let run = home.join("run");
    let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
    files.set_targets(vec![run.join("fleet-engine-hold.json"), home.join("wakes/timezone"), home.join("box/time-zone.json")], Vec::new());
    files
}

async fn display_due(at: Option<u64>) {
    match at {
        Some(at) => timer_fires::sleep(Timer::EngineQueueFollow, std::time::Duration::from_millis(at.saturating_sub(disk::now()).max(1))).await,
        None => std::future::pending().await,
    }
}

pub(crate) fn register(engine: &Engine, routes: &mut Registry) {
    let local = engine.clone();
    routes.register::<read::Spec, _, _>(Access::Any, move |call| {
        let engine = local.clone();
        async move {
            let session = sessions::id(&call)?;
            let wants = crate::query(&call.request.path, "items").as_deref() == Some("1");
            let current = engine.queues.get(&session).await.map_err(save_failed)?;
            let mut shown = current.shown(&engine.home);
            if wants {
                let seen = engine.queues.views.refresh(&engine, &session).await;
                let view = seen.last.as_deref().unwrap_or(&Value::Null);
                current.bar(&mut shown, holds_unseen(view), steers(view));
                shown["items"] = view["items"].clone();
            }
            let stops = crate::query(&call.request.path, "stops").as_deref() == Some("1");
            Ok(RouteReply::json::<200>(sessions::typed(actions::for_client(shown, stops))?))
        }
    });

    let local = engine.clone();
    routes.register::<events::Spec, _, _>(Access::Any, move |call| {
        let engine = local.clone();
        async move {
            let session = sessions::id(&call)?;
            let mut updates = engine.queues.changes.subscribe();
            let stops = crate::query(&call.request.path, "stops").as_deref() == Some("1");
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                let _open = engine.open_sessions.open(&session);
                let mut previous = None;
                let mut files = follow_files(&engine.home);
                let mut states = engine.states();
                loop {
                    updates.borrow_and_update();
                    let sample = engine.queues.views.refresh(&engine, &session).await;
                    let requested = sample.requested();
                    let seen = sample.complete().await;
                    let retry = requested && seen.is_none();
                    let deadline = engine.queues.display_deadline(&engine.home, &session).await;
                    if updates.has_changed().unwrap_or_default() {
                        continue;
                    }
                    if let Some(value) = seen && previous.as_ref() != Some(&value) {
                        yield JsonLine::new(serde_json::from_value::<events::Status200>(actions::for_client(value.as_ref().clone(), stops))?)?;
                        previous = Some(value);
                    }
                    tokio::select! {
                        () = call.cancel.cancelled() => break,
                        result = updates.changed() => if result.is_err() { break; },
                        _ = files.changed() => {},
                        result = states.changed() => if result.is_err() { break; },
                        _ = display_due(deadline) => {},
                        _ = timer_fires::sleep(Timer::EngineQueueFollow, std::time::Duration::from_secs(2)), if retry => {},
                    }
                }
            }))
        }
    });

    let local = engine.clone();
    routes.register::<overview::Spec, _, _>(Access::Any, move |call| {
        let engine = local.clone();
        async move {
            let mut updates = engine.queues.changes.subscribe();
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                let mut previous = None;
                let mut files = follow_files(&engine.home);
                loop {
                    let index = engine.queues.index().await?;
                    let deadline = index.values().filter_map(|state| state.display_deadline(&engine.home)).min();
                    let queues = index.iter().filter(|(_, state)| state.shown_in_overview())
                        .map(|(id, state)| (id, state.shown(&engine.home))).collect::<BTreeMap<_, _>>();
                    let value = json!({ "queues": queues });
                    if previous.as_ref() != Some(&value) {
                        previous = Some(value.clone());
                        yield JsonLine::new(serde_json::from_value::<overview::Status200>(value)?)?;
                    }
                    tokio::select! {
                        () = call.cancel.cancelled() => break,
                        result = updates.changed() => if result.is_err() { break; },
                        _ = files.changed() => {},
                        _ = display_due(deadline) => {},
                    }
                }
            }))
        }
    });

    let local = engine.clone();
    routes.register::<hold::Spec, _, _>(Access::Any, move |call| {
        let engine = local.clone();
        async move {
            let session = sessions::id(&call)?;
            if let Some(reply) = engine.forward_session_write(&session, &call).await? {
                return Ok(reply);
            }
            pause_reply(&engine, call, false).await
        }
    });
    let local = engine.clone();
    routes.register::<stop::Spec, _, _>(Access::Any, move |call| {
        let engine = local.clone();
        async move { pause_reply(&engine, call, true).await }
    });
    let local = engine.clone();
    routes.register::<resume::Spec, _, _>(Access::Any, move |call| {
        let engine = local.clone();
        async move {
            let session = sessions::id(&call)?;
            if let Some(reply) = engine.forward_session_write(&session, &call).await? {
                return Ok(reply);
            }
            Ok(RouteReply::json::<200>(sessions::typed(
                resume_queue(&engine, &session, &call).await?,
            )?))
        }
    });
    let local = engine.clone();
    routes.register::<now::Spec, _, _>(Access::Any, move |call| {
        let engine = local.clone();
        async move { advance_reply(&engine, call, Advance::RetryNow).await }
    });
    let local = engine.clone();
    routes.register::<steer::Spec, _, _>(Access::Any, move |call| {
        let engine = local.clone();
        async move { advance_reply(&engine, call, Advance::Steer).await }
    });
    let local = engine.clone();
    routes.register::<reorder::Spec, _, _>(Access::Any, move |call| {
        let engine = local.clone();
        async move {
            let session = sessions::id(&call)?;
            if let Some(reply) = engine.forward_session_write(&session, &call).await? {
                return Ok(reply);
            }
            reorder_reply(&engine, call).await
        }
    });
    let local = engine.clone();
    routes.register::<remove::Spec, _, _>(Access::Any, move |call| {
        let engine = local.clone();
        async move { remove_reply(&engine, call).await }
    });
    let local = engine.clone();
    routes.register::<ack::Spec, _, _>(Access::Any, move |call| {
        let engine = local.clone();
        async move { acknowledge(&engine, call).await }
    });
}

async fn pause_reply<R>(
    engine: &Engine,
    call: RouteCall<()>,
    stopping: bool,
) -> Result<RouteReply<R>, Refusal>
where
    R: kuvo_protocol::JsonStatus<200>,
    <R as kuvo_protocol::JsonStatus<200>>::Body: serde::de::DeserializeOwned,
{
    let session = sessions::id(&call)?;
    let given = sessions::body(&call).unwrap_or_default();
    let items: Vec<String> = given
        .get("items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let turn = given.get("turn").and_then(Value::as_str).filter(|_| stopping).map(str::to_owned);
    // (A session someone started stops as their work does: what it left running and its lead too.)
    let stops = engine.work_stops.get().filter(|_| stopping);
    if let Some(stopped) = match stops {
        Some(stops) => stops.stop(&session, items.clone(), turn.clone()).await,
        None => None,
    } {
        return Ok(RouteReply::json::<200>(sessions::typed(stopped?)?));
    }
    Ok(RouteReply::json::<200>(sessions::typed(
        holding(
            engine,
            &session,
            items,
            turn,
            stopping,
            Some((&call.request.caller, &call.cancel)),
        )
        .await?,
    )?))
}

async fn advance_reply<R>(
    engine: &Engine,
    call: RouteCall<()>,
    how: Advance,
) -> Result<RouteReply<R>, Refusal>
where
    R: kuvo_protocol::JsonStatus<200>,
    <R as kuvo_protocol::JsonStatus<200>>::Body: serde::de::DeserializeOwned,
{
    let session = sessions::id(&call)?;
    let id = queue_item(&call)?;
    let stop = crate::query(&call.request.path, "stop");
    let engine = engine.clone();
    let work = async move {
        let _turn = engine.turn(&session).await;
        let _admitted = crate::session_move::admit(&engine, &session, None).await?;
        let lease = command_target(&engine, &session).await?;
        if let (Advance::RetryNow, Some(offer)) = (how, stop.as_deref()) {
            // An expired offer leaves the message where it is. In particular
            // it never gives permission to interrupt a newer turn.
            let sending = disk::now();
            let offer_send = handoff::begin(&engine, &session, &id);
            let current = engine.queues.get(&session).await.map_err(save_failed)?;
            if !engine.holds(&session)
                && !current.hold.account()
                && !saved_removal(&engine, &session, &id).await.map_err(save_failed)?.is_some_and(|r| !r.complete)
                && !offer_send.held()
                && lease.target().0.stop_and_send(&session, &id, offer).await.map_err(save_failed)?
            {
                finish_advance(&engine, &session, &id, sending, current.stopped_by, true).await?;
            }
        } else if !advance(&engine, lease.target(), &session, &id, how).await? {
            return Err(not_waiting());
        }
        Ok::<_, Refusal>(
            engine
                .queues
                .get(&session)
                .await
                .map_err(save_failed)?
                .shown(&engine.home),
        )
    };
    let shown = if matches!(how, Advance::Now | Advance::RetryNow) {
        // The caller's deadline cannot cancel a native POST whose acceptance
        // is still being checked. The task owns its turn through settlement.
        let sending = tokio::spawn(work);
        match tokio::time::timeout(Duration::from_secs(30), sending).await {
            Ok(Ok(shown)) => shown?,
            Ok(Err(error)) => {
                eprintln!("Sending a queued message: {error}");
                return Err(send_now_checking());
            }
            Err(_) => return Err(send_now_checking()),
        }
    } else {
        work.await?
    };
    Ok(RouteReply::json::<200>(sessions::typed(shown)?))
}

fn send_now_checking() -> Refusal {
    Refusal::new(
        StatusCode::BAD_GATEWAY,
        "Kuvo is still checking whether the message was sent.",
    )
}

#[derive(Deserialize)]
struct Reorder {
    item: String,
    anchor: String,
    before: bool,
}

async fn reorder_reply(
    engine: &Engine,
    call: RouteCall<()>,
) -> Result<RouteReply<reorder::Spec>, Refusal> {
    let session = sessions::id(&call)?;
    let given: Reorder = serde_json::from_slice(&call.request.body).map_err(|_| {
        Refusal::new(
            StatusCode::BAD_REQUEST,
            "Give the message, its neighbor, and which side to put it on.",
        )
    })?;
    let _admitted = crate::session_move::admit(engine, &session, None).await?;
    let lease = command_target(engine, &session).await?;
    let inbox = inbox(engine, lease.target(), &session)
        .await
        .map_err(queue_failed)?;
    // Read the inbox before taking the writer's turn. An Add or a confirmed
    // Send Now can finish while this read is waiting on OpenCode.
    let _turn = engine.turn(&session).await;
    let saved = engine.queues.get(&session).await.map_err(save_failed)?;
    let mut order = saved
        .order(&inbox)
        .into_iter()
        .filter(|id| {
            saved.held.iter().any(|held| held == id)
                || !inbox
                    .iter()
                    .any(|row| row.id == *id && row.delivery == Delivery::Steer)
        })
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let bad_order = || {
        Refusal::new(
            StatusCode::CONFLICT,
            "Those messages can’t be moved now. Check the queue and try again.",
        )
    };
    if given.item == given.anchor || !order.contains(&given.item) {
        return Err(bad_order());
    }
    order.retain(|id| id != &given.item);
    let anchor = order
        .iter()
        .position(|id| id == &given.anchor)
        .ok_or_else(bad_order)?;
    order.insert(anchor + usize::from(!given.before), given.item);
    crate::consent::current(&call.request.caller, &call.cancel)?;
    let queue = engine
        .queues
        .put(&session, move |queue| queue.order = order)
        .await
        .map_err(save_failed)?;
    Ok(RouteReply::json::<200>(sessions::typed(
        actions::for_client(with_items(engine, &session, queue, &inbox).await?,
            crate::query(&call.request.path, "stops").as_deref() == Some("1")),
    )?))
}

#[derive(Clone, Serialize, Deserialize)]
struct Removal {
    from: RemovalSource,
    removed: Value,
    token: String,
    complete: bool,
    #[serde(default, rename = "formatVersion")]
    format_version: u64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum RemovalSource {
    Inbox,
    Box,
}

fn removal_file(engine: &Engine, session: &str, id: &str) -> PathBuf {
    engine
        .home
        .join("run/queue-removals")
        .join(format!("{}.json", disk::key(session, id)))
}

fn spent_path(engine: &Engine, session: &str, id: &str, token: &str) -> PathBuf {
    engine
        .home
        .join("run/queue-removals/spent")
        .join(disk::key(&disk::key(session, id), token))
}

async fn spend(engine: &Engine, session: &str, id: &str, token: &str) -> io::Result<()> {
    let path = spent_path(engine, session, id, token);
    tokio::task::spawn_blocking(move || kuvo_store::files::write_atomic(&path, &[])).await?
}

async fn forget_removal(engine: &Engine, session: &str, id: &str, token: &str) -> io::Result<()> {
    spend(engine, session, id, token).await?;
    match tokio::fs::remove_file(removal_file(engine, session, id)).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

async fn saved_removal(engine: &Engine, session: &str, id: &str) -> io::Result<Option<Removal>> {
    let saved = disk::read::<Removal>(&removal_file(engine, session, id)).await?;
    let Some(saved) = saved else {
        return Ok(None);
    };
    if saved.format_version > 1 {
        return Err(io::Error::other(
            "Unsupported queue removal receipt format.",
        ));
    }
    if tokio::fs::try_exists(spent_path(engine, session, id, &saved.token)).await? {
        return Ok(None);
    }
    Ok(Some(saved))
}

pub(crate) async fn check_undo(engine: &Engine, session: &str, id: &str) -> io::Result<()> {
    if saved_removal(engine, session, id)
        .await?
        .is_some_and(|saved| !saved.complete)
    {
        return Err(io::Error::other(
            "Kuvo is still checking whether the message was taken back.",
        ));
    }
    Ok(())
}

pub(crate) async fn finish_undo(engine: &Engine, session: &str, id: &str) -> io::Result<()> {
    if let Some(saved) = saved_removal(engine, session, id).await? {
        forget_removal(engine, session, id, &saved.token).await?;
    }
    Ok(())
}

async fn remove_reply(
    engine: &Engine,
    call: RouteCall<()>,
) -> Result<RouteReply<remove::Spec>, Refusal> {
    let mut arriving = false;
    let answer = remove_once(engine, &call, &mut arriving).await;
    if !arriving {
        return answer;
    }
    // Still on its way here: it's held as it arrives (in this box's queue, or the agents' line).
    // Waited for (a bounded while) and taken out in this same request, so the client is told what
    // became of it rather than asked to ask again.
    let (session, id) = (sessions::id(&call)?, queue_item(&call)?);
    if !arrival(engine, &session, &id, HANDOFF_WAIT).await? {
        return answer;
    }
    remove_once(engine, &call, &mut arriving).await
}

/// Waits, at most `most`, for a message marked arriving to come: whether it's no longer marked
/// (it came and is held, here or in the agents' line, or the mark ran out). Whatever became of it,
/// the removal is then tried again.
async fn arrival(engine: &Engine, session: &str, id: &str, most: Duration) -> Result<bool, Refusal> {
    let deadline = tokio::time::Instant::now() + most;
    let mut changes = engine.queues.changes();
    loop {
        changes.borrow_and_update();
        let queue = engine.queues.get(session).await.map_err(save_failed)?;
        if queue.contains(id) || !queue.arriving(id) {
            return Ok(true);
        }
        tokio::select! {
            changed = changes.changed() => if changed.is_err() { return Ok(false); },
            () = tokio::time::sleep_until(deadline) => return Ok(false),
        }
    }
}

/// One try at taking `call`'s item out; `arriving`: it isn't here yet, and is marked to be held
/// as it arrives.
async fn remove_once(
    engine: &Engine,
    call: &RouteCall<()>,
    arriving: &mut bool,
) -> Result<RouteReply<remove::Spec>, Refusal> {
    let session = sessions::id(call)?;
    let id = queue_item(call)?;
    let token = crate::query(&call.request.path, "receipt");
    if token.as_deref().is_some_and(|token| !send::valid_id(token)) {
        return Err(Refusal::new(
            StatusCode::BAD_REQUEST,
            "Give a valid removal receipt.",
        ));
    }
    let _turn = turn_for_change(engine, &session).await
        .ok_or_else(|| Refusal::new(StatusCode::BAD_GATEWAY, "The previous send may still be on its way."))?;
    let _admitted = crate::session_move::admit(engine, &session, None).await?;
    let file = removal_file(engine, &session, &id);
    let current = engine.queues.get(&session).await.map_err(save_failed)?;
    if let Some(token) = &token
        && tokio::fs::try_exists(spent_path(engine, &session, &id, token))
            .await
            .map_err(save_failed)?
    {
        return Err(not_waiting());
    }
    let existing = saved_removal(engine, &session, &id)
        .await
        .map_err(save_failed)?;
    if let (Some(token), Some(existing)) = (&token, &existing)
        && *token != existing.token
    {
        spend(engine, &session, &id, token)
            .await
            .map_err(save_failed)?;
        return Err(not_waiting());
    }
    let mut lease = Place::passive(engine, &session).await;
    let items = match &lease {
        Some(lease) => inbox(engine, lease.target(), &session).await.ok(),
        None => None,
    };
    let mut removal = if let Some(existing) = existing {
        existing
    } else {
        let before = current
            .order(items.as_deref().unwrap_or_default())
            .into_iter()
            .skip_while(|item| *item != id)
            .nth(1);
        let receipt = token.clone().unwrap_or(send::new_id(engine)?);
        let (from, mut removed) = if let Some(waiting) =
            current.waiting.iter().find(|row| row.id == id)
        {
            // (Handed to a subagent, and stopped before that was noted here.)
            if let Some(lease) = &lease
                && transcript_has(engine, lease.target(), &session, &id).await.map_err(queue_failed)?
            {
                engine.queues.clear(&session, &id, true).await.map_err(save_failed)?;
                return Err(not_waiting());
            }
            let prompt = &waiting.prompt;
            let mut removed = removed_value(
                &id,
                &prompt.text,
                &waiting.text,
                prompt.delivery,
                &crate::attachments::whole(prompt.files.clone()).await,
                prompt.metadata.as_ref(),
            );
            if let Some(from) = &waiting.from {
                removed["from"] = json!(from);
            }
            (RemovalSource::Box, removed)
        } else if let Some(item) = items
            .as_deref()
            .unwrap_or_default()
            .iter()
            .find(|item| item.id == id && item.is_message())
        {
            let text = item.text().unwrap_or_default();
            let (words, from) = item.shown();
            let mut removed = removed_value(
                &id,
                text,
                &words,
                item.delivery,
                &crate::attachments::whole(item.files().to_vec()).await,
                item.metadata(),
            );
            if let Some(from) = from {
                removed["from"] = json!(from);
            }
            (RemovalSource::Inbox, removed)
        } else {
            if crate::query(&call.request.path, "arriving").as_deref() == Some("1") {
                if send::was_sent(engine, &session, &id).await?
                    || match lease.as_ref() {
                        Some(lease) => reached(engine, lease.target(), &session, &id)
                            .await
                            .unwrap_or(false),
                        None => false,
                    }
                {
                    return Err(Refusal::json(
                        StatusCode::NOT_FOUND,
                        json!({ "message": "It was already sent to the agent.", "delivered": true }),
                    ));
                }
                if send::valid_id(&id) {
                    engine
                        .queues
                        .put(&session, move |queue| {
                            queue.arriving.insert(id, disk::now() + ARRIVING_FOR);
                        })
                        .await
                        .map_err(save_failed)?;
                }
                *arriving = true;
                return Err(Refusal::json(
                    StatusCode::CONFLICT,
                    json!({ "message": "It’s still on its way, and is taken out as it arrives.", "arriving": true }),
                ));
            }
            return Err(not_waiting());
        };
        if let Some(before) = before {
            removed["before"] = json!(before);
        }
        let removal = Removal {
            from,
            removed,
            token: receipt,
            complete: false,
            format_version: 1,
        };
        disk::durable(file.clone(), removal.clone())
            .await
            .map_err(save_failed)?;
        removal
    };
    // A visible receipt may come from an earlier failed publication barrier.
    disk::seal(file.clone()).await.map_err(save_failed)?;
    #[cfg(debug_assertions)]
    kuvo_store::test_stop::at("removal-saved");
    if !removal.complete {
        if matches!(removal.from, RemovalSource::Inbox) {
            let lease = match lease.take() {
                Some(lease) => lease,
                None => command_target(engine, &session).await?,
            };
            let items = match items {
                Some(items) => items,
                None => inbox(engine, lease.target(), &session)
                    .await
                    .map_err(queue_failed)?,
            };
            if items.iter().any(|row| row.id == id) {
                if let Err(error) = lease.target().take_back(engine, &session, &id).await
                    && !error.missing()
                {
                    return Err(queue_failed(error));
                }
                if inbox(engine, lease.target(), &session)
                    .await
                    .map_err(queue_failed)?
                    .iter()
                    .any(|row| row.id == id)
                {
                    return Err(Refusal::new(
                        StatusCode::BAD_GATEWAY,
                        "It couldn't be taken back. Try again in a moment.",
                    ));
                }
            }
            if transcript_has(engine, lease.target(), &session, &id)
                .await
                .map_err(queue_failed)?
            {
                forget_removal(engine, &session, &id, &removal.token)
                    .await
                    .map_err(save_failed)?;
                return Err(not_waiting());
            }
        }
        engine
            .queues
            .clear(&session, &id, false)
            .await
            .map_err(save_failed)?;
        send::forget(engine, &session, &id).await?;
        #[cfg(debug_assertions)]
        kuvo_store::test_stop::at("removal-taken");
        removal.complete = true;
        disk::durable(file, removal.clone())
            .await
            .map_err(save_failed)?;
    }
    let mut shown = engine
        .queues
        .get(&session)
        .await
        .map_err(save_failed)?
        .shown(&engine.home);
    let mut removed = removal.removed;
    let carried = sendable(removed["files"].as_array().map_or(&[], Vec::as_slice));
    removed["attached"] =
        json!(crate::attachments::for_edit(&engine.home, &removed, carried).await);
    removed["receipt"] = json!(removal.token);
    shown["removed"] = removed;
    Ok(RouteReply::json::<200>(sessions::typed(shown)?))
}

/// Every file a waiting message went with, by address: those it carries, then those kept beside
/// it on this computer (`attachments::for_edit`), as Edit and Remove give them back.
async fn attached(
    engine: &Engine,
    id: &str,
    text: &str,
    words: &str,
    files: &[Value],
    metadata: Option<&Value>,
) -> Vec<Value> {
    let whole = removed_value(id, text, words, Delivery::Queue, files, metadata);
    crate::attachments::for_edit(&engine.home, &whole, sendable(files)).await
}

/// Its row's `attached`: those of `files` kept on a computer's disk (`file://`), so a client can
/// draw its pictures; inline ones are left out, which would put their bytes in every listing.
pub(crate) fn listed(files: Vec<Value>) -> Option<Value> {
    let kept: Vec<Value> = files
        .into_iter()
        .filter(|file| file["uri"].as_str().is_some_and(kuvo_store::message_files::on_disk))
        .collect();
    (!kept.is_empty()).then(|| json!(kept))
}

/// Those of `files` a message only names, without those whose bytes go with it.
fn by_address(files: &[Value]) -> Vec<Value> {
    files.iter().filter(|file| file["inline"] != true).cloned().collect()
}

fn removed_value(
    id: &str,
    text: &str,
    words: &str,
    delivery: Delivery,
    files: &[Value],
    metadata: Option<&Value>,
) -> Value {
    let mut removed =
        json!({ "id": id, "text": text, "words": words, "draft": words, "delivery": delivery });
    if !files.is_empty() {
        removed["files"] = json!(files);
    }
    if let Some(metadata) = metadata {
        removed["metadata"] = metadata.clone();
    }
    removed
}

async fn acknowledge(
    engine: &Engine,
    call: RouteCall<()>,
) -> Result<RouteReply<ack::Spec>, Refusal> {
    let session = sessions::id(&call)?;
    let id = queue_item(&call)?;
    let given = sessions::body(&call).unwrap_or_default();
    let token = given
        .get("receipt")
        .and_then(Value::as_str)
        .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "Give the removal receipt."))?;
    let _turn = engine.turn(&session).await;
    if saved_removal(engine, &session, &id)
        .await
        .map_err(save_failed)?
        .is_some_and(|saved| saved.complete && saved.token == token)
    {
        forget_removal(engine, &session, &id, token)
            .await
            .map_err(save_failed)?;
    }
    Ok(RouteReply::json::<200>(sessions::typed(
        engine
            .queues
            .get(&session)
            .await
            .map_err(save_failed)?
            .shown(&engine.home),
    )?))
}

impl Engine {
    /// Stop for a session someone started: what waits held, its turn stopped, and no usage limit's
    /// reset waited for; `by` the person, whose Stop pauses its queue too, or its lead. `items` the
    /// messages sent as it came, `turn` the one it's for, where it says. The queue as it's left.
    pub async fn stop_work(
        &self,
        session: &str,
        by: StoppedBy,
        items: Vec<String>,
        turn: Option<String>,
    ) -> Result<Value, Refusal> {
        if !sessions::valid_id(session) {
            return Err(Refusal::new(
                StatusCode::BAD_REQUEST,
                "Choose a conversation.",
            ));
        }
        if by == StoppedBy::User {
            // (Paused first, as Stop is: kept so even where what waits can't be held now.)
            self.pause_for_user(session, false).await?;
            return holding(self, session, items, turn, true, None).await;
        }
        let _admitted = crate::session_move::admit(self, session, None).await?;
        let lease = command_target(self, session).await?;
        let how = if by == StoppedBy::Lead { Hold::LeadStop } else { Hold::UserStopAtRest };
        stop_admitted(self, lease.target(), session, items, None, how).await
    }

    /// Pause a line the agents found too old to restart unattended. Save
    /// the same hold as the queue uses when its own messages are too old.
    /// The actor is waiting here, so don't call back into the inbox.
    pub fn hold_old_lines(&self) -> impl Fn(String, Vec<String>) -> futures_util::future::BoxFuture<'static, io::Result<()>> + use<> {
        let queues = self.queues.clone();
        move |session, steers| {
            let queues = queues.clone();
            Box::pin(async move {
                queues.put(&session, move |queue| {
                    if !queue.is_paused() && !queue.has_limit_stop() && queue.order.is_empty()
                        && queue.held.is_empty() && queue.waiting.is_empty()
                    {
                        queue.hold.pause = Some(HeldBy::Age);
                        queue.held = steers;
                    }
                }).await.map(drop)
            })
        }
    }

    /// The queue paused for the user, until they write or Resume; `if_limited`: only one a usage
    /// limit paused, so its reset doesn't set it going.
    pub async fn pause_for_user(&self, session: &str, if_limited: bool) -> Result<(), Refusal> {
        if !sessions::valid_id(session) {
            return Ok(());
        }
        let saved = self.queues.put(session, move |queue| {
            if !if_limited || queue.hold.limit().is_some() {
                queue.stop(Hold::UserStop, &[]);
            }
        }).await.map_err(save_failed)?;
        // Stop All checks whether the bot has a turn to interrupt next. A reset
        // already releasing its queue must finish before that check.
        if if_limited && matches!(saved.hold.wait, Wait::Limit(stop) if stop.releasing)
            && tokio::time::timeout(STOP_WAIT, self.turn(session)).await.is_err()
        {
            let (sends, id) = (self.queues.handing.clone(), session.to_owned());
            self.queues.put(session, move |queue| {
                if let Some(stop) = &mut queue.stopped_by && !stop.over {
                    sends.stop(&id, &mut stop.turns);
                }
            }).await.map_err(save_failed)?;
        }
        Ok(())
    }

    /// What stops a session someone started (Stop on its row), from the box's work.
    pub fn attach_work_stops(&self, stops: Arc<dyn WorkStops>) {
        let _ = self.work_stops.set(stops);
    }
}

/// Who stops a session someone started.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StoppedBy {
    User,
    /// The person too, for one that isn't in a turn, asking or waiting at a limit: with nothing
    /// waiting, its next message just goes.
    UserAtRest,
    Lead,
}

/// A stop's outcome as the box's work gives it: none for a session that isn't someone's work.
pub type WorkStopped<'a> =
    std::pin::Pin<Box<dyn Future<Output = Option<Result<Value, Refusal>>> + Send + 'a>>;

/// Stop on a session someone started, as their work stops: what it left running too, and its lead
/// told. None for a session that isn't someone's work, and for a Stop that comes once another turn
/// than `turn` is under way: either is as any other conversation's.
pub trait WorkStops: Send + Sync {
    fn stop<'a>(&'a self, session: &'a str, items: Vec<String>, turn: Option<String>) -> WorkStopped<'a>;
    /// A change to `bot`'s work made here (one of its sessions archived, say), for its clients.
    fn note_changed(&self, bot: &str);
}

/// The event reader owns delayed Stops and drains. A new turn can cancel
/// them before they alter the saved queue.
type Delayed = BTreeMap<String, (tokio::time::Instant, tokio_util::sync::CancellationToken)>;

#[derive(Default)]
pub(crate) struct QueueEvents {
    stops: Delayed,
    drains: Delayed,
}

impl Drop for QueueEvents {
    fn drop(&mut self) {
        for (_, token) in self.stops.values().chain(self.drains.values()) {
            token.cancel();
        }
    }
}

/// Follow the coding agents' conversations as the engine's: their line and
/// turn events, in the engine's words, drive the same queue reactions, and each
/// saved change to a line has what the queues list read again.
/// `asks`: the conversations whose line asks whether it may go on at its usage cap (`LineGate`).
pub(crate) fn follow_agents(
    engine: Engine,
    mut events: crate::AgentEvents,
    mut lines: Option<watch::Receiver<u64>>,
    mut asks: tokio::sync::mpsc::UnboundedReceiver<String>,
) {
    tokio::spawn(async move {
        let stop = tokio_util::sync::CancellationToken::new();
        let _stop = stop.clone().drop_guard();
        let mut queues = QueueEvents::default();
        scan_agents(&engine).await;
        loop {
            // (What its line lists is read again as the line changes: a message taken in, edited,
            // moved or taken back, said or not.)
            let line_changed = async {
                match lines.as_mut() {
                    Some(lines) => lines.changed().await.is_ok(),
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                event = events.recv() => match event {
                    Ok(event) => queues.hear(
                        &engine,
                        &event.session,
                        event.kind,
                        &event.data,
                        stop.clone(),
                    ),
                    // (Some went unheard: every queue is read again.)
                    Err(crate::NotHeard::Missed) => engine.queues.notify(),
                    Err(crate::NotHeard::Closed) => break,
                },
                open = line_changed => if open { engine.queues.notify(); } else { lines = None; },
                Some(session) = asks.recv() => limit::check_later(&engine, &session),
            }
        }
    });
}

impl QueueEvents {
    pub(crate) fn hear(
        &mut self,
        engine: &Engine,
        session: &str,
        kind: &str,
        data: &Value,
        stop: tokio_util::sync::CancellationToken,
    ) {
        let now = tokio::time::Instant::now();
        self.stops.retain(|_, (expires, _)| *expires > now);
        self.drains.retain(|_, (expires, _)| *expires > now);
        if matches!(
            kind,
            "session.execution.started"
                | "session.execution.succeeded"
                | "session.execution.failed"
                | "session.execution.interrupted"
                | "session.deleted"
        ) && let Some((_, pending)) = self.stops.remove(session)
        {
            pending.cancel();
        }
        if matches!(
            kind,
            "session.execution.started"
                | "session.execution.failed"
                | "session.execution.interrupted"
                | "session.deleted"
        ) && let Some((_, pending)) = self.drains.remove(session)
        {
            pending.cancel();
        }
        // (What began a turn its agent never answered is listed otherwise once that turn is over,
        // though nothing of it is written: said as it's heard.)
        if matches!(
            kind,
            "session.execution.succeeded" | "session.execution.failed" | "session.execution.interrupted"
        ) {
            engine.queues.notify();
        }
        let at = disk::now();
        if kind == "session.execution.succeeded" {
            // (A turn went through: a later stop without a known reset waits from the start again,
            // and a stop older than it is over, whichever was heard first.)
            let (engine, session) = (engine.clone(), session.to_owned());
            tokio::spawn(stop.clone().run_until_cancelled_owned(async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                if let Err(error) = went_through(&engine, &session, at).await {
                    eprintln!("Updating the engine's queue: {error}");
                }
            }));
        }
        let operation = match kind {
            "session.execution.started" => QueueEvent::Started,
            "session.model.selected" => match (data["model"]["providerID"].as_str(), data["model"]["id"].as_str()) {
                (Some(provider), Some(model)) => QueueEvent::Model { provider: provider.to_owned(), model: model.to_owned() },
                _ => return,
            },
            "session.inbox.enqueued" if own_steer(&data["item"]) => {
                QueueEvent::Reopen(data["item"]["id"].as_str().unwrap_or_default().to_owned())
            }
            "session.idle" if self.stops.contains_key(session) => return,
            "session.execution.succeeded" | "session.idle" | "session.inbox.enqueued" => {
                QueueEvent::Drain
            }
            "session.execution.interrupted" => match data["reason"].as_str() {
                Some("superseded" | "inactivity" | "agent-exit" | "followup-interrupted") => QueueEvent::Drain,
                Some("restart") => return,
                reason => QueueEvent::Interrupted {
                    turn: data["turn"].as_str().map(str::to_owned),
                    stopped: reason == Some("stopped"),
                },
            },
            "session.execution.failed" => {
                QueueEvent::Failed(limit::classify(&data["error"], at))
            }
            "session.inbox.delivered" | "session.inbox.cancelled" => QueueEvent::Prune,
            "session.deleted" => QueueEvent::Discard,
            _ => return,
        };
        let delay = match &operation {
            QueueEvent::Started | QueueEvent::Reopen(_) | QueueEvent::Failed(_) => Duration::ZERO,
            QueueEvent::Interrupted { .. } | QueueEvent::Drain => {
                Duration::from_millis(1500)
            }
            _ => Duration::from_millis(100),
        };
        let deadline = now + delay;
        let delay_scope = stop.child_token();
        let delayed = match &operation {
            QueueEvent::Interrupted { .. } => Some(&mut self.stops),
            QueueEvent::Drain => Some(&mut self.drains),
            _ => None,
        };
        if let Some(delayed) = delayed
            && let Some((_, previous)) =
                delayed.insert(session.to_owned(), (deadline, delay_scope.clone()))
        {
            previous.cancel();
        }
        let engine = engine.clone();
        let session = session.to_owned();
        tokio::spawn(async move {
            if delay_scope
                .run_until_cancelled(tokio::time::sleep_until(deadline))
                .await
                .is_none()
            {
                return;
            }
            if let Some(Err(error)) = stop
                .run_until_cancelled(react(&engine, &session, operation, at))
                .await
            {
                eprintln!("Updating the engine's queue: {error}");
            }
        });
    }
}

/// A steer from the person, excluding messages Kuvo writes or passes on.
fn own_steer(item: &Value) -> bool {
    let text = item["payload"]["text"].as_str().unwrap_or_default();
    item["type"] == "user"
        && item["delivery"] == "steer"
        && message_origin::from_person(text, item.pointer("/payload/metadata"))
}

pub(crate) fn watch_limits(
    engine: Engine,
    stop: tokio_util::sync::CancellationToken,
) -> tokio::task::JoinHandle<()> {
    limit::watch(engine, stop)
}

/// A coding agent's conversation whose saved queue isn't paused goes on at start, as the
/// engine's scan drains its own.
async fn scan_agents(engine: &Engine) {
    let Ok(index) = engine.queues.index().await else {
        return;
    };
    for (session, mut state) in index {
        // A persisted open-edit hold has no editor after a restart: let it go before deciding
        // what the queue does now (it goes on as if Esc had been pressed).
        if state.waiting.iter().any(|row| row.edit_hold || row.edit_lease != 0) {
            let _turn = engine.turn(&session).await;
            let _admitted = crate::session_move::admit(engine, &session, None).await;
            match engine
                .queues
                .put(&session, |queue| {
                    for row in &mut queue.waiting {
                        row.edit_hold = false;
                        row.edit_lease = 0;
                    }
                })
                .await
            {
                Ok(cleared) => state = cleared,
                Err(error) => {
                    eprintln!("Kuvo could not release the edited waiting message in {session}: {error}");
                }
            }
        }
        if let Some(row) = state.waiting.iter().find(|row| row.send_now)
            && let Some(place) = Place::passive(engine, &session).await
        {
            let _turn = engine.turn(&session).await;
            if let Ok(_admitted) = crate::session_move::admit(engine, &session, None).await
                && engine.queues.get(&session).await.is_ok_and(|queue| queue.waiting.iter().any(|item| item.id == row.id && item.send_now))
            {
                if advance(engine, place.target(), &session, &row.id, Advance::Now).await.is_err() {
                    eprintln!("Kuvo could not recover Send Now in {session}");
                }
            }
            continue;
        }
        // A resume committed just before the earlier resident stopped has its inbox messages
        // still waiting in the conversation's line, possibly with nothing in the box's own list.
        if state.is_paused()
            || state.hold.limit().is_some()
            || (!state.in_turn() && state.resumed.is_none())
            || !matches!(engine.agent_session(&session).await, Ok(Some(_)))
        {
            continue;
        }
        if let Err(error) = react(engine, &session, QueueEvent::Drain, disk::now()).await {
            eprintln!("Kuvo could not carry on a saved queue: {error}");
        }
    }
}

enum QueueEvent {
    Drain,
    /// A turn ended before it was done: `stopped` where the box did it (Stop, archiving). What
    /// waits is held, unless that was done as it was stopped, or it was resumed since.
    Interrupted { turn: Option<String>, stopped: bool },
    Failed(Option<LimitStop>),
    /// It was put on another model: one held at the old one's limit, or its account's, goes on.
    Model { provider: String, model: String },
    Prune,
    Discard,
    Started,
    Reopen(String),
}

async fn react(engine: &Engine, session: &str, operation: QueueEvent, at: u64) -> io::Result<()> {
    let limited = matches!(operation, QueueEvent::Failed(Some(_)));
    let mut kept = false;
    let reacted = react_to(engine, session, operation, at, &mut kept).await;
    if limited && !kept {
        // (You had paused it, say: its row doesn't go on saying it waits at a limit.)
        let _ = engine.queues.limits_unkept.send(session.to_owned());
    }
    reacted
}

/// `kept`: set once a failed turn's limit stop is saved.
async fn react_to(engine: &Engine, session: &str, operation: QueueEvent, at: u64, kept: &mut bool) -> io::Result<()> {
    let _turn = engine.turn(session).await;
    let Ok(_admitted) = crate::session_move::admit(engine, session, None).await else {
        return Ok(());
    };
    react_locked(engine, session, operation, at, kept).await
}

async fn react_locked(engine: &Engine, session: &str, operation: QueueEvent, at: u64, kept: &mut bool) -> io::Result<()> {
    if matches!(operation, QueueEvent::Discard) {
        return engine.queues.discard(session).await;
    }
    if matches!(operation, QueueEvent::Started) {
        engine
            .queues
            .put(session, move |state| {
                state.interrupted_at.take_if(|ended| *ended < at);
                // (Kept while what waited at that limit still waits: it says why, if it gets old.)
                if state.resumed_limit_at.is_some_and(|resumed| resumed <= at) && !state.waits_since_limit() {
                    state.resumed_limit_at = None;
                }
            })
            .await?;
        return Ok(());
    }
    if let QueueEvent::Reopen(id) = operation {
        engine.queues.put(session, move |state| state.reopen(&id, at)).await?;
        return Ok(());
    }
    let Some(place) = Place::passive(engine, session).await else {
        return Ok(());
    };
    let lease = place.target();
    if let QueueEvent::Model { provider, model } = &operation {
        return limit::model_changed(engine, lease, session, provider, model).await;
    }
    // (A failure is as old as its turn's end, not as its news, and the limit is the model's it ran on.)
    let (mut at, mut page, mut ran_on) = (at, Vec::new(), None);
    if matches!(operation, QueueEvent::Failed(_)) {
        page = lease.recent(engine, session, 6).await.unwrap_or_default();
        // (It ran again since, a message of yours sent at once, say: what stopped it is over,
        // and holding it now would keep it held after a turn that went through.)
        if ran_since_failed(&page) {
            return Ok(());
        }
        if let Some(end) = failed_end(&page) {
            at = end["time"]["created"].as_u64().map_or(at, |ended| ended.min(at));
            ran_on = limit::Selected::of(&end["error"]["model"]);
        }
    }
    let mut moved = None;
    let sign_in_failure = failed_end(&page)
        .filter(|end| matches!(end["error"]["type"].as_str(), Some("signin" | "provider.auth")));
    let saved = engine.queues.get(session).await?;
    // (A stop holds what waits as it's made, so its turn's end, which a coding agent can take a
    // moment to say, holds nothing sent or resumed since: what's next goes, as its line doesn't
    // carry on after a turn that was stopped.)
    let operation = match operation {
        QueueEvent::Interrupted { stopped: true, .. } if !saved.is_paused() && saved.resumed.is_some() => QueueEvent::Drain,
        QueueEvent::Interrupted { turn, .. } if saved.ends_stop(turn.as_deref()) => QueueEvent::Drain,
        operation => operation,
    };
    if matches!(operation, QueueEvent::Prune) && saved.held.is_empty() && saved.order.is_empty() {
        return Ok(());
    }
    if matches!(operation, QueueEvent::Drain)
        && (saved.is_paused()
            || saved.hold.limit().is_some())
    {
        return Ok(());
    }
    if matches!(operation, QueueEvent::Interrupted { .. } | QueueEvent::Failed(_)) {
        let limit = if let QueueEvent::Failed(limit) = &operation { limit.as_ref() } else { None };
        if saved.resumed.is_some_and(|time| time >= at)
            || limit.is_some() && saved.resumed_limit_at.is_some_and(|time| time >= at)
        {
            return Ok(());
        }
        if matches!(operation, QueueEvent::Failed(_)) {
            if page
                .iter()
                .find(|row| row["type"] != "idle")
                .is_some_and(|row| row["type"] == "compaction" && row["status"] == "failed")
            {
                let entries = inbox(engine, lease, session)
                    .await
                    .map_err(io::Error::other)?;
                drain(engine, lease, session, &saved, &entries).await?;
                return Ok(());
            }
        }
        if let Some(end) = sign_in_failure
            && saved.stopped.is_none_or(|stopped| stopped < at)
        {
            let ended = end["time"]["created"].as_u64().unwrap_or(at);
            sign_in::check(engine, lease, session, &saved, Some((ended, &end["error"]["model"]))).await?;
        }
        if let Some(limit) = limit
            && (!saved.is_paused() || saved.hold.limit().is_some())
            && saved.stopped.is_none_or(|stopped| stopped < at)
        {
            // A failed inbox read must still leave the reason and reset time saved.
            // (Its words count from when its turn ended: "resets in 10 minutes".)
            let mut limit = failed_end(&page).and_then(|end| limit::classify(&end["error"], at)).unwrap_or_else(|| limit.clone());
            let selected = limit::describe(engine, session, &mut limit, saved.probes, ran_on).await;
            if selected.is_some_and(|selected| selected.leaves(&limit)) {
                // (Put on another model while that turn ran: this limit isn't one it waits at.)
                moved = Some(limit);
            } else {
                limit.settle();
                engine
                    .queues
                    .put(session, move |state| {
                        state.hold.pause = None;
                        state.probes = 0;
                        state.waits_for_you = None;
                        state.hold.wait = Wait::Limit(limit);
                    })
                    .await?;
                *kept = true;
            }
        }
    }
    let entries = inbox(engine, lease, session)
        .await
        .map_err(io::Error::other)?;
    match &operation {
        QueueEvent::Discard | QueueEvent::Started | QueueEvent::Reopen(_) | QueueEvent::Model { .. } => {
            unreachable!("handled locally")
        }
        QueueEvent::Prune => {
            let there = entries.iter().filter(|row| row.is_message())
                .map(|row| row.id.clone()).collect::<HashSet<_>>();
            engine
                .queues
                .put(session, move |state| {
                    let present = |id: &String| state.waiting.iter().any(|row| row.id == *id) || there.contains(id);
                    state.held.retain(present);
                    state.order.retain(present);
                })
                .await?;
        }
        QueueEvent::Interrupted { .. } | QueueEvent::Failed(_) => {
            // The person can see the failed turn's end and send the next prompt
            // before this event arrives. Only hold what waited at that end.
            // Stop, sign-in and usage limits still apply to the conversation.
            let failed = matches!(operation, QueueEvent::Failed(_));
            let ordinary = matches!(operation, QueueEvent::Failed(None)) && sign_in_failure.is_none();
            let mut waiting_at_end = HashSet::new();
            if ordinary {
                for row in &entries {
                    if row.delivery == Delivery::Steer
                        && lease.0.waiting_since(session, &row.id).await?.is_some_and(|sent| sent > at)
                    {
                        continue;
                    }
                    waiting_at_end.insert(row.id.clone());
                }
            }
            // A card answer also goes when it reached the line just before the end.
            let affected = |row: &Inbox| (!ordinary || waiting_at_end.contains(&row.id))
                && !(failed && row.send_now && row.id.starts_with("msg_ask_"));
            let mut queued = Vec::new();
            for item in entries
                .iter()
                .filter(|row| row.is_message() && row.delivery == Delivery::Steer)
                .filter(|row| !saved.held.contains(&row.id) && affected(row))
            {
                if set_delivery(engine, lease, session, &item.id, Delivery::Queue)
                    .await
                    .is_ok()
                {
                    queued.push(item.id.clone());
                }
            }
            let mut remaining = inbox(engine, lease, session).await.unwrap_or(entries);
            // The second read can also contain a prompt sent during the first.
            remaining.retain(affected);
            for summary in remaining.iter().filter(|row| !row.is_message()) {
                let _ = lease.take_back(engine, session, &summary.id).await;
            }
            let by = if failed { HeldBy::Failure } else { HeldBy::Unknown };
            engine
                .queues
                .put(session, move |state| state.keep_held(queued, &remaining, by))
                .await?;
            if let Some(limit) = moved {
                limit::go_on_elsewhere(engine, lease, session, limit).await?;
            }
        }
        QueueEvent::Drain => {
            drain(engine, lease, session, &saved, &entries).await?;
        }
    }
    Ok(())
}

/// Whether a conversation's newest rows (`recent`, newest first) show it ran again since its turn
/// that failed: a message, a step or a turn's end that went through, newer than that failure. Rows
/// between turns (a note, a model switched) aren't a run.
fn ran_since_failed(page: &[Value]) -> bool {
    for row in page {
        match row["type"].as_str() {
            Some("idle") if row["outcome"] == "failed" => return false,
            Some("idle" | "user" | "assistant") => return true,
            _ => {}
        }
    }
    false
}

/// The end of a conversation's last turn, where that failed (`recent`, newest first).
fn failed_end(page: &[Value]) -> Option<&Value> {
    page.iter().find(|row| row["type"] == "idle").filter(|row| row["outcome"] == "failed")
}

/// A turn went through at `at`: what it tried at a limit counts no more, and a limit stop kept from
/// before it is over (its failure was heard first, or held after it ran again: #5749's order). Not
/// one you paused it at. What waited goes on as the turn's end drains it.
pub(crate) async fn went_through(engine: &Engine, session: &str, at: u64) -> io::Result<()> {
    let kept = engine.queues.get(session).await?;
    if kept.refusals.is_none() && kept.probes == 0 && kept.hold.limit().is_none() {
        return Ok(());
    }
    let _turn = engine.turn(session).await;
    let saved = engine.queues.get(session).await?;
    let over = saved.hold.limit().is_some_and(|stop| !stop.releasing && stop.cap.is_none() && stop.stopped_at.is_some_and(|stopped| stopped < at));
    if saved.refusals.is_none() && saved.probes == 0 && !over {
        return Ok(());
    }
    let released = engine
        .queues
        .put(session, move |state| {
            state.probes = 0;
            state.refusals.take_if(|r| r.ended_by_success(at));
            if state.hold.limit().is_some_and(|stop| !stop.releasing && stop.cap.is_none() && stop.stopped_at.is_some_and(|stopped| stopped < at)) {
                state.hold.wait = Wait::None;
                state.resumed_limit_at = Some(at);
            }
        })
        .await?;
    if !over || released.is_paused() {
        return Ok(());
    }
    let Ok(_admitted) = crate::session_move::admit(engine, session, None).await else {
        return Ok(());
    };
    let Some(place) = Place::passive(engine, session).await else {
        return Ok(());
    };
    let entries = inbox(engine, place.target(), session).await.map_err(io::Error::other)?;
    drain(engine, place.target(), session, &released, &entries).await.map(drop)
}

/// Returns whether there is no remaining retry for the head of this queue.
/// The caller owns the session turn while reading and advancing it.
pub(crate) async fn drain(
    engine: &Engine,
    target: Target<'_>,
    session: &str,
    queue: &Queue,
    entries: &[Inbox],
) -> io::Result<bool> {
    if queue.is_paused() {
        return Ok(true);
    }
    // What waited over a week, as a queue an older Kuvo kept at a limit may have, isn't sent by
    // itself: it waits for the person, as it would at the limit's reset. Only one that
    // waited at a limit says so; any other is paused, with nothing said of a limit.
    if limit::waited_too_long(queue, disk::now()) {
        let now = disk::now();
        engine
            .queues
            .put(session, move |state| {
                if !state.is_paused() && limit::waited_too_long(state, now) {
                    state.hold.pause = Some(HeldBy::Age);
                    if state.waited_at_limit() {
                        state.hold.pause = Some(HeldBy::Limit);
                        state.waits_for_you = Some(WaitsForYou { reason: WaitReason::Old, since: now, account: None });
                    }
                }
            })
            .await?;
        return Ok(true);
    }
    // advance_batch checks the account and cap after finding an eligible
    // head and observing idle. An empty queue has no message to hold.
    advance_next(engine, target, session, queue, entries)
        .await
        .map_err(|_| io::Error::other("The next waiting message could not be sent."))
}

/// Release routine news together. A deferred result may never start its own
/// turn, so it must be free to accompany the message that does.
async fn advance_next(
    engine: &Engine,
    target: Target<'_>,
    session: &str,
    queue: &Queue,
    entries: &[Inbox],
) -> Result<bool, Refusal> {
    let Some(id) = queue.next(entries) else {
        return Ok(true);
    };
    advance_batch(engine, target, session, id, Advance::AfterTurn, entries).await
}

pub(crate) fn sendable(files: &[Value]) -> Vec<Value> {
    files
        .iter()
        .filter_map(|file| {
            let uri = file
                .pointer("/source/uri")
                .or_else(|| file.get("uri"))?
                .as_str()?;
            let mut kept = json!({ "uri": uri });
            if let Some(name) = file["name"].as_str() {
                kept["name"] = json!(name);
            }
            Some(kept)
        })
        .collect()
}

#[cfg(test)]
#[path = "queue_tests.rs"]
mod tests;
