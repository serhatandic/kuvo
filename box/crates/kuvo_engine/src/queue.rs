//! Local queue state and its ordering across the resident and OpenCode inbox.

use kuvo_os::timer_fires::{self, Timer};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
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
use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast, watch};

use crate::{
    Engine, MoveEngineError, api, disk,
    parts, send, sessions,
};

const ARRIVING_FOR: u64 = 120_000;
/// How long after a stop its turn's end can still be the news of it.
const STOP_ENDS: u64 = 60_000;

pub(crate) mod actions;
pub use actions::sending_offer;
pub(crate) mod edit;
mod handoff;
pub(crate) mod limit;
mod owner;
mod target;
mod views;

pub(crate) use owner::HeldBy;

pub(crate) use target::{Place, Target};

#[derive(Clone)]
pub(crate) struct QueueStore {
    run: PathBuf,
    /// The coding agents, whose lines are told what a conversation's queue holds.
    pub(crate) agents: Arc<std::sync::OnceLock<Arc<dyn crate::AgentSessionSource>>>,
    edits: Arc<Semaphore>,
    /// Those being deleted (`Leaving`): nothing more goes into their queues.
    leaving: Arc<std::sync::Mutex<BTreeSet<String>>>,
    changes: watch::Sender<u64>,
    /// The list need not read the queue on unrelated message edits.
    limit_changes: watch::Sender<u64>,
    /// Conversations whose turn failed at a limit that their queue kept no stop for.
    limits_unkept: broadcast::Sender<String>,
    cap_checks: limit::CapChecks,
    views: views::Views,
}

type Index = BTreeMap<String, Queue>;

/// Conversations being deleted together (`QueueStore::leave`). Once it's decided that they go,
/// what's sent to one is refused until this is dropped, never kept only to be thrown away.
pub(crate) struct Leaving {
    sessions: Arc<BTreeSet<String>>,
    all: Arc<std::sync::Mutex<BTreeSet<String>>>,
}

impl Drop for Leaving {
    fn drop(&mut self) {
        locked(&self.all).retain(|id| !self.sessions.contains(id));
    }
}

fn locked(all: &std::sync::Mutex<BTreeSet<String>>) -> std::sync::MutexGuard<'_, BTreeSet<String>> {
    all.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Clone, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Queue {
    /// Who or what holds it; none where it isn't paused.
    #[serde(flatten, with = "owner")]
    held_by: Option<HeldBy>,
    held: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    waiting: Vec<Waiting>,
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
    /// The limit it waits at (`HeldBy::Limit`), or was just let go from (`releasing`).
    #[serde(skip_serializing_if = "Option::is_none")]
    limit_stop: Option<LimitStop>,
    /// When it was last stopped, by the person or its lead, once its turn had been told to: a limit
    /// a turn ended at by then, heard of only afterwards, isn't one it waits at.
    #[serde(skip_serializing_if = "Option::is_none")]
    stopped: Option<u64>,
    /// Whose stop that was. It counts only while its `at` is `stopped`'s: an older version writes
    /// that alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    stopped_by: Option<LastStop>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    inbox_moved: Vec<String>,
    /// Tries Kuvo made by itself (at a reset, or a limit's `checkAt`) since the person last sent,
    /// for the next stop's wait should this one end at the limit again; none after a turn that
    /// went through.
    #[serde(default, skip_serializing_if = "is_zero")]
    probes: u32,
    /// What waited at a limit wasn't sent when it reset, and waits for the person instead.
    #[serde(default, rename = "waitsForYou", skip_serializing_if = "Option::is_none")]
    waits_for_you: Option<WaitsForYou>,
    format_version: u64,
    #[serde(flatten)]
    handoffs: handoff::Handoffs,
    #[serde(flatten)]
    unknown: BTreeMap<String, Value>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct LastStop {
    pub(crate) at: u64,
    pub(crate) by: HeldBy,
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

#[derive(Clone, Deserialize, PartialEq, Serialize)]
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
    /// The immutable payload selected by this committed revision. Older queues use the unversioned file.
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "payloadRevision")]
    payload_revision: Option<u32>,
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

#[derive(Clone, Deserialize, Serialize)]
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

#[derive(Deserialize)]
pub(crate) struct Inbox {
    pub(crate) id: String,
    delivery: Delivery,
    #[serde(default)]
    revision: u32,
    /// It begins the turn that's starting: its agent hasn't said yet that it took it.
    #[serde(default)]
    pub(crate) preparing: bool,
    #[serde(default)]
    pub(crate) unconfirmed: bool,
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

#[derive(Deserialize)]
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

impl QueueStore {
    pub(crate) fn open(home: &std::path::Path) -> Self {
        Self {
            run: home.join("run"),
            agents: Arc::default(),
            edits: Arc::new(Semaphore::new(1)),
            leaving: Arc::default(),
            changes: watch::channel(0).0,
            limit_changes: watch::channel(0).0,
            limits_unkept: broadcast::channel(256).0,
            cap_checks: Default::default(),
            views: views::Views::new(),
        }
    }

    async fn index(&self) -> io::Result<Index> {
        let index: BTreeMap<String, Value> = disk::read(&self.run.join("queues.json"))
            .await?
            .unwrap_or_default();
        index
            .into_iter()
            .map(|(session, mut row)| {
                let version =
                    format::check_version("Conversation queue", row.get("formatVersion"), 0, 1)
                        .map_err(io::Error::other)?;
                if let Some(fields) = row.as_object_mut() {
                    fields.insert("formatVersion".into(), json!(version));
                    owner::settle(fields);
                }
                Ok((session, serde_json::from_value(row)?))
            })
            .collect()
    }

    pub(crate) async fn release_send_now(&self, session: &str) -> io::Result<()> {
        self.put(session, Queue::release).await.map(drop)
    }

    pub(crate) async fn active_limits(&self) -> io::Result<BTreeMap<String, Option<u64>>> {
        let now = disk::now();
        Ok(self.index().await?.into_iter().filter_map(|(id, queue)| {
            let paused = queue.is_paused();
            queue.limit_stop.filter(|stop| paused && !stop.due(now)).map(|stop| (id, if stop.cap.is_some() { None } else { stop.resets_at }))
        }).collect())
    }

    /// Every queue held at a usage limit, with why (`Queue::limit_line`).
    pub(crate) async fn limit_lines(&self, home: &Path) -> io::Result<BTreeMap<String, String>> {
        Ok(self.index().await?.into_iter().filter_map(|(id, queue)| Some((id, queue.limit_line(home)?))).collect())
    }

    pub(crate) async fn get(&self, session: &str) -> io::Result<Queue> {
        Ok(self.index().await?.remove(session).unwrap_or_default())
    }

    /// Hold the queue's writer permit through an automatic archive, including the
    /// early arrival reservations made by Stop before it takes the session turn.
    pub(crate) async fn archive_guard(&self, session: &str) -> io::Result<Option<OwnedSemaphorePermit>> {
        let permit = self.edits.clone().acquire_owned().await.expect("queue edits stay open");
        Ok((!self.get(session).await?.pending_archive()).then_some(permit))
    }

    /// For deleting `sessions` together: none while anything waits in one's queue. No queue is
    /// written from here until the answer is told whether they go (or is dropped): a message that
    /// comes meanwhile waits, and is then kept, or refused if its conversation goes. The writer
    /// permit is let go of there, before what each kept is cleared, which takes it again.
    pub(crate) async fn leave(&self, sessions: BTreeSet<String>) -> io::Result<Option<(Leaving, crate::AgentDecided)>> {
        let permit = self.edits.clone().acquire_owned().await.expect("queue edits stay open");
        let index = self.index().await?;
        if sessions.iter().any(|id| index.get(id).is_some_and(Queue::pending_archive)) {
            return Ok(None);
        }
        let sessions = Arc::new(sessions);
        let all = Arc::clone(&self.leaving);
        let leaving = Leaving { sessions: Arc::clone(&sessions), all: Arc::clone(&all) };
        let sessions = Arc::downgrade(&sessions);
        let decided: crate::AgentDecided = Box::new(move |go| {
            // (Not once the delete was given up on: they'd be refused for good.)
            if go && let Some(sessions) = sessions.upgrade() {
                locked(&all).extend(sessions.iter().cloned());
            }
            drop(permit);
        });
        Ok(Some((leaving, decided)))
    }

    pub(crate) async fn display_deadline(&self, home: &Path, session: &str) -> Option<u64> {
        self.get(session).await.ok()?.display_deadline(home)
    }

    pub(crate) async fn discard(&self, session: &str) -> io::Result<()> {
        let edit_guard = self.edits.clone().acquire_owned().await.expect("queue edits stay open");
        let prior = self.get(session).await?;
        self.verify_waiting(&prior).await?;
        self.write(session, |state| *state = Queue::default(), edit_guard).await?;
        for row in prior.waiting {
            self.remove_payloads(&row.id).await?;
        }
        Ok(())
    }

    async fn put<F>(&self, session: &str, edit: F) -> io::Result<Queue>
    where
        F: FnOnce(&mut Queue),
    {
        let edit_guard = self
            .edits
            .clone()
            .acquire_owned()
            .await
            .expect("queue edits stay open");
        if locked(&self.leaving).contains(session) {
            return Err(io::Error::new(io::ErrorKind::NotFound, "That conversation is being deleted."));
        }
        self.write(session, edit, edit_guard).await
    }

    async fn write<F>(&self, session: &str, edit: F, edit_guard: OwnedSemaphorePermit) -> io::Result<Queue>
    where
        F: FnOnce(&mut Queue),
    {
        let mut index = self.index().await?;
        let before = index.get(session).cloned();
        let state = index.entry(session.to_owned()).or_default();
        edit(state);
        let now = disk::now();
        state.format_version = 1;
        state.arriving.retain(|_, expires| *expires > now);
        if state
            .resumed
            .is_some_and(|at| now.saturating_sub(at) >= 60_000)
        {
            state.resumed = None;
        }
        let result = state.clone();
        index.retain(|_, queue| queue.has_state());
        let path = self.run.join("queues.json");
        if before.as_ref() == index.get(session) {
            disk::seal(path).await?;
            if let Some(agents) = self.agents.get() {
                agents.hold_line(session, result.held.clone(), result.in_turn()).await?;
            }
            return Ok(result);
        }
        let store = self.clone();
        let line = |queue: &Queue| (queue.held.clone(), queue.in_turn());
        let held_changed = before.as_ref().map(line) != Some(line(&result));
        let old_limit = before.as_ref().and_then(|queue| queue.limit_stop.as_ref());
        let limit_changed = old_limit != result.limit_stop.as_ref()
            || old_limit.is_some() && before.as_ref().is_some_and(|queue| queue.is_paused() != result.is_paused());
        let edit_guard = tokio::task::spawn_blocking(move || {
            disk::write(&path, &index)?;
            store.notify();
            if limit_changed {
                store.limit_changes.send_modify(|revision| *revision = revision.wrapping_add(1));
            }
            Ok::<_, io::Error>(edit_guard)
        })
        .await??;
        // The agent consults this canonical index on selection. Its old mirror is only a
        // compatibility projection; settle it before reporting success.
        if held_changed && let Some(agents) = self.agents.get() {
            agents.hold_line(session, result.held.clone(), result.in_turn()).await?;
        }
        drop(edit_guard);
        Ok(result)
    }

    pub(crate) fn notify(&self) {
        self.changes
            .send_modify(|revision| *revision = revision.wrapping_add(1));
    }

    pub(crate) fn changes(&self) -> watch::Receiver<u64> { self.changes.subscribe() }

    pub(crate) fn limit_changes(&self) -> watch::Receiver<u64> {
        self.limit_changes.subscribe()
    }

    pub(crate) fn limits_unkept(&self) -> broadcast::Receiver<String> {
        self.limits_unkept.subscribe()
    }

    fn waiting_file(&self, id: &str) -> io::Result<PathBuf> {
        if !send::valid_id(id) {
            return Err(io::Error::other("Invalid waiting message ID."));
        }
        Ok(self.run.join("waiting").join(format!("{id}.json")))
    }

    fn payload_file(&self, id: &str, revision: Option<u32>) -> io::Result<PathBuf> {
        let legacy = self.waiting_file(id)?;
        Ok(match revision {
            Some(revision) => legacy.with_file_name(format!("{id}.{revision}.json")),
            None => legacy,
        })
    }

    async fn waiting_prompt(&self, row: &Waiting) -> io::Result<Option<Prompt>> {
        if row.payload_revision.is_some_and(|revision| revision != row.revision) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "The waiting message revision does not match its payload"));
        }
        let mut prompt = self.read_payload(&row.id, row.payload_revision).await?;
        if row.payload_revision.is_some() && prompt.is_none() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "The committed waiting message payload is missing"));
        }
        // (Saved before messages were marked: it's marked now, by what its row and its text say.)
        if let Some(prompt) = &mut prompt
            && message_origin::persons_mark(prompt.metadata.as_ref()).is_none()
        {
            let person = row.from.as_deref().is_none_or(|from| from == crate::wake_port::ANSWER_FROM)
                && message_origin::from_person(&prompt.text, prompt.metadata.as_ref());
            prompt.mark_person(person);
        }
        Ok(prompt)
    }

    async fn read_payload(&self, id: &str, revision: Option<u32>) -> io::Result<Option<Prompt>> {
        let stored = disk::read::<Value>(&self.payload_file(id, revision)?).await?;
        stored
            .map(|value| {
                format::check_version("Waiting message", value.get("formatVersion"), 0, 1)
                    .map_err(io::Error::other)?;
                let prompt: Prompt = serde_json::from_value(value)?;
                if prompt.id != id {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "The waiting message payload has the wrong ID"));
                }
                Ok(prompt)
            })
            .transpose()
    }

    async fn verify_waiting(&self, queue: &Queue) -> io::Result<()> {
        for item in &queue.waiting {
            if self.waiting_prompt(item).await?.is_none() {
                return Err(io::Error::new(io::ErrorKind::InvalidData, format!("Waiting message {} has no saved prompt", item.id)));
            }
        }
        Ok(())
    }

    pub(crate) async fn seal_waiting(&self, session: &str, id: &str) -> io::Result<()> {
        let queue = self.get(session).await?;
        let row = queue.waiting.iter().find(|row| row.id == id)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Waiting message is missing"))?;
        let prompt = self.waiting_prompt(row).await?.ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "Waiting message has no saved prompt")
        })?;
        disk::seal(self.payload_file(id, row.payload_revision)?).await?;
        disk::seal(self.run.join("queues.json")).await?;
        if row.payload_revision.is_some() {
            self.project_waiting(&prompt).await?;
        }
        Ok(())
    }

    async fn save_waiting(&self, prompt: &Prompt) -> io::Result<()> {
        self.save_payload(prompt, None).await
    }

    /// COMPAT(2027-03-11): The unversioned file is an older reader's projection, not a second
    /// authority. It can be rebuilt even if its previous publication failed.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    async fn project_waiting(&self, prompt: &Prompt) -> io::Result<()> {
        let mut value = serde_json::to_value(prompt)?;
        value["formatVersion"] = json!(1);
        disk::durable(self.waiting_file(&prompt.id)?, value).await
    }

    async fn save_payload(&self, prompt: &Prompt, revision: Option<u32>) -> io::Result<()> {
        self.read_payload(&prompt.id, revision).await?;
        let mut value = serde_json::to_value(prompt)?;
        value["formatVersion"] = json!(1);
        disk::durable(self.payload_file(&prompt.id, revision)?, value).await
    }

    async fn remove_payloads(&self, id: &str) -> io::Result<()> {
        let legacy = self.waiting_file(id)?;
        let prefix = format!("{id}.");
        tokio::task::spawn_blocking(move || {
            kuvo_store::files::remove_file_synced(&legacy)?;
            let directory = legacy.parent().expect("waiting folder");
            for entry in kuvo_store::files::list_checked(directory)? {
                if entry.to_str().is_some_and(|name| {
                    name.strip_prefix(&prefix).and_then(|rest| rest.strip_suffix(".json"))
                        .is_some_and(|revision| revision.parse::<u32>().is_ok())
                }) {
                    kuvo_store::files::remove_file_synced(&directory.join(entry))?;
                }
            }
            Ok(())
        }).await?
    }

    pub(crate) async fn keep(
        &self,
        session: &str,
        prompt: &Prompt,
        words: Option<&str>,
        from: Option<String>,
        before: Option<(&str, &[Inbox])>,
    ) -> io::Result<bool> {
        self.keep_for_turn(session, prompt, words, from, before, false).await
    }

    pub(crate) async fn keep_for_turn(
        &self,
        session: &str,
        prompt: &Prompt,
        words: Option<&str>,
        from: Option<String>,
        before: Option<(&str, &[Inbox])>,
        force: bool,
    ) -> io::Result<bool> {
        let current = self.get(session).await?;
        if current.contains(&prompt.id) {
            self.seal_waiting(session, &prompt.id).await?;
            return Ok(true);
        }
        let arriving = current.arriving(&prompt.id);
        // At a limit, what's sent waits behind the rest, the person's too, unless sent now: a try
        // would only end at the limit again.
        let limited = current.holds_sends(disk::now()) && !prompt.send_now;
        if !force && !current.is_paused()
            && !current
                .limit_stop
                .as_ref()
                .is_some_and(|stop| stop.releasing)
            && current.inbox_moved.is_empty()
        {
            return Ok(false);
        }
        if !force && prompt.delivery == Delivery::Steer
            && !arriving
            && !limited
            && current.inbox_moved.is_empty()
            && !current
                .limit_stop
                .as_ref()
                .is_some_and(|stop| stop.releasing)
        {
            return Ok(false);
        }
        let mut prompt = prompt.clone();
        if message_origin::persons_mark(prompt.metadata.as_ref()).is_none() {
            prompt.mark_person(false);
        }
        let from = from.or_else(|| passed_on_by(&prompt.text, prompt.metadata.as_ref()));
        if arriving {
            prompt.delivery = Delivery::Queue;
            prompt.send_now = false;
        }
        // (Held for the limit, it waits its turn over the composer, not for a step under way.)
        if limited || force {
            prompt.delivery = Delivery::Queue;
        }
        self.save_waiting(&prompt).await?;
        let waiting = Waiting {
            id: prompt.id.clone(),
            text: words.unwrap_or(&prompt.text).to_owned(),
            files: file_names(&prompt.files),
            at: disk::now(),
            from,
            revision: 0,
            payload_revision: None,
            send_now: false,
            edit_hold: false,
            edit_lease: 0,
            news: is_news(prompt.metadata.as_ref()),
        };
        self.put(session, |state| {
            state.waiting.retain(|row| row.id != prompt.id);
            if arriving {
                state.waiting.push(waiting);
                state.arriving.remove(&prompt.id);
                state.held.retain(|id| id != &prompt.id);
                let at = state
                    .held
                    .iter()
                    .position(|id| !state.came_held.contains(id))
                    .unwrap_or(state.held.len());
                state.held.insert(at, prompt.id.clone());
                state.came_held.push(prompt.id.clone());
                state.hold_for_person();
            } else {
                let (anchor, inbox) =
                    before.map_or((None, &[][..]), |(anchor, inbox)| (Some(anchor), inbox));
                state.restore_before(waiting, anchor, inbox);
            }
        })
        .await?;
        Ok(true)
    }

    pub(crate) async fn clear(&self, session: &str, id: &str) -> io::Result<Queue> {
        let state = self
            .put(session, |state| {
                state.waiting.retain(|waiting| waiting.id != id);
                state.held.retain(|held| held != id);
                state.order.retain(|ordered| ordered != id);
                state.came_held.retain(|held| held != id);
                state.handoffs.clear(id);
            })
            .await?;
        if send::valid_id(id) {
            self.remove_payloads(id).await?;
        }
        Ok(state)
    }
}

impl Queue {
    /// Whether anything waits in it.
    pub(crate) fn has_waiting(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// Whether it goes on by itself after the limit or cap it's held at, and when where that's known.
    pub(crate) fn limit_until(&self) -> Option<Option<u64>> { self.limit_stop.as_ref()?.goes_on() }

    /// Stopped at a usage limit, whether or not it has reset since.
    pub(crate) fn waits_at_limit(&self) -> bool { self.limit_stop.is_some() }

    /// Whether it still waits at a limit, or for the person after one (not one just let go of).
    pub(crate) fn waits_on(&self) -> bool {
        self.limit_stop.as_ref().is_some_and(|stop| !stop.releasing) || self.waits_for_you.is_some()
    }

    /// Held at a limit, or after one for the person: nothing that waits goes by itself.
    pub(crate) fn has_limit_stop(&self) -> bool { self.limit_stop.is_some() || self.waits_for_you.is_some() }

    /// Held at a usage limit that hasn't reset: what's sent waits with the rest, in order.
    fn holds_sends(&self, now: u64) -> bool {
        self.held_by.is_some_and(|by| by != HeldBy::Person)
            && (self.waits_for_you.is_some()
                || self.limit_stop.as_ref().is_some_and(|stop| !stop.releasing && !stop.due(now)))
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
        self.limit_stop.as_ref().and_then(|stop| stop.account.as_deref())
            .or_else(|| self.waits_for_you.as_ref().and_then(|wait| wait.account.as_deref()))
    }

    /// Paused by the person, not by a limit.
    pub(crate) fn stopped_by_you(&self) -> bool {
        self.held_by == Some(HeldBy::Person)
    }

    /// Whether only the person may let it go: they hold it, or nothing says who does. What a hold
    /// named and hasn't arrived yet is held too.
    fn held_for_person(&self) -> bool {
        let now = disk::now();
        // (The end of a lead's stop can be heard so late that it holds the queue as nobody's: the
        // lead's to lift all the same.)
        let unknown = self.held_by == Some(HeldBy::Unknown) && self.last_stop().is_none_or(|stop| stop.by != HeldBy::Lead);
        unknown || matches!(self.held_by, Some(HeldBy::Person | HeldBy::Age))
            || self.arriving.values().any(|until| *until > now)
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.held_by.is_some()
    }

    /// When it was last stopped, and whose stop it was (`Unknown`: that isn't recorded).
    pub(crate) fn last_stop(&self) -> Option<LastStop> {
        let at = self.stopped?;
        Some(self.stopped_by.filter(|stop| stop.at == at).unwrap_or(LastStop { at, by: HeldBy::Unknown }))
    }

    /// Whether a turn whose end was heard at `at` is the one its last stop was for.
    fn ends_stop(&self, at: u64) -> bool {
        self.stopped.is_some_and(|stopped| at <= stopped.saturating_add(STOP_ENDS))
    }

    pub(crate) fn letter_wait_reason(&self, home: &Path) -> String {
        let returns = "Its answer, if it writes one, comes to you as a message.";
        if !self.is_paused() {
            let line = self.shown(home)["line"]
                .as_str()
                .map_or_else(String::new, |line| format!(" {line}"));
            return format!("Your message is queued for that conversation.{line} {returns}");
        }
        if let Some(wait) = &self.waits_for_you {
            return format!("That conversation stopped. {} Your message waits there. {returns}", limit::waits_line(wait.reason));
        }
        if let Some(limit) = &self.limit_stop {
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

    pub(crate) fn pending_archive(&self) -> bool {
        !self.held.is_empty() || !self.waiting.is_empty()
            || self.arriving.values().any(|until| *until > disk::now())
            || !self.inbox_moved.is_empty() || !self.handoffs.is_empty()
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
            || !self.order.is_empty()
            || self.resumed.is_some()
            || self.resumed_limit_at.is_some()
            || self.limit_stop.is_some()
            || self.stopped.is_some()
            || self.waits_for_you.is_some()
            || self.probes > 0
            || !self.arriving.is_empty()
            || !self.inbox_moved.is_empty()
            || !self.handoffs.is_empty()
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
            self.held_by.get_or_insert(by);
        }
    }

    /// Why it's held at a usage limit, in words; none where it isn't.
    pub(crate) fn limit_line(&self, home: &Path) -> Option<String> {
        let stop = self.limit_stop.as_ref().filter(|stop| self.is_paused() && !stop.due(disk::now()))?;
        Some(limit::line(home, stop))
    }

    fn display_deadline(&self, home: &Path) -> Option<u64> {
        if !self.is_paused() { return None; }
        limit::next_display_change(home, self.limit_stop.as_ref()?)
    }

    pub(crate) fn shown(&self, home: &Path) -> Value {
        let mut value = json!({ "paused": self.is_paused(), "held": self.held });
        if !self.waiting.is_empty() {
            value["waiting"] = json!(self.waiting.iter().map(|row| {
                let mut shown = row.clone();
                shown.payload_revision = None;
                shown.send_now = false;
                shown.edit_hold = false;
                shown.edit_lease = 0;
                shown.news = false;
                shown
            }).collect::<Vec<_>>());
        }
        if self.is_paused() {
            if let Some(line) = self.limit_line(home) {
                value["line"] = json!(line);
            }
            if let Some(stop) = self.limit_stop.as_ref().filter(|stop| !stop.releasing && !stop.due(disk::now())) {
                value["limit"] = limit::shown(home, stop);
            }
            if let Some(wait) = &self.waits_for_you {
                value["line"] = json!(limit::waits_line(wait.reason));
                value["waitsForYou"] = json!({ "reason": wait.reason, "since": wait.since,
                    "said": limit::said(home, wait.account.as_deref(), limit::Status::You(Some(wait.reason)), disk::now()) });
            }
        } else if !self.waiting.is_empty() {
            if !self.inbox_moved.is_empty() {
                value["line"] = json!("Messages wait while Kuvo checks the engine’s inbox.");
            }
        }
        value
    }

    // While the agent gathers news, it mustn't block a later queued message
    // or a failure. Keep the person's order within each group.
    fn next<'a>(&'a self, inbox: &'a [Inbox]) -> Option<&'a str> {
        let open_edit = |id: &str| {
            self.waiting.iter().any(|row| row.id == id && row.edit_hold)
                || inbox.iter().any(|row| row.id == id && row.edit_hold)
        };
        self.order(inbox).into_iter().filter(|id| !open_edit(id)).min_by_key(|id| {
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
    fn stop(&mut self, how: Hold) {
        if how == Hold::LeadStop && !self.held_for_person() {
            self.held_by = Some(HeldBy::Lead);
            self.limit_stop = None;
        } else {
            self.hold_for_person();
        }
        self.cancel_send_now();
        self.note_stop(how);
    }

    fn note_stop(&mut self, how: Hold) {
        let at = disk::now();
        self.stopped = Some(at);
        self.stopped_by = Some(LastStop { at, by: if how == Hold::LeadStop { HeldBy::Lead } else { HeldBy::Person } });
    }

    /// The person's to let go from here, whatever held it before: a limit's reset or another model
    /// doesn't.
    fn hold_for_person(&mut self) {
        self.held_by = Some(HeldBy::Person);
        self.limit_stop = None;
    }

    fn release(&mut self) {
        self.release_from(disk::now());
    }

    /// Released as of `now`: a send that ends at once (at a limit) is after it, and holds it again.
    fn release_from(&mut self, now: u64) {
        self.held_by = None;
        self.resumed = Some(now);
        if self.limit_stop.as_ref().is_some_and(|stop| !stop.releasing) || self.waits_for_you.is_some() {
            self.resumed_limit_at = Some(now);
        }
        self.limit_stop = None;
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
    target: Target<'_>,
    session: &str,
    queue: Queue,
    inbox: &[Inbox],
) -> Result<Value, Refusal> {
    let queue = handoff::pending(engine, target, session, queue, inbox).await?;
    let mut shown = queue.shown(&engine.home);
    let mut items = Vec::new();
    // What others tell a bot is no more the person's while it waits than once it's read: not listed.
    // (One that may not have reached it still needs them.)
    let bots = tokio::sync::OnceCell::new();
    let mut unseen = false;
    // (A wake-up goes by itself, so it isn't listed: but in a held queue it waits as the rest do,
    // until someone lets it go. At a usage limit it still goes by itself.)
    let stays = queue.is_paused() && queue.limit_stop.is_none();
    for id in queue.order(inbox) {
        let held = queue.held.iter().any(|held| held == id);
        if let Some(waiting) = queue.waiting.iter().find(|row| row.id == id) {
            let payload = engine
                .queues
                .waiting_prompt(waiting)
                .await
                .map_err(save_failed)?;
            if !stays && routine_wake(payload.as_ref().and_then(|message| message.metadata.as_ref())) {
                continue;
            }
            if !payload.as_ref().map_or(waiting.from.is_none(), |message| message_origin::from_person(&message.text, message.metadata.as_ref()))
                && *bots.get_or_init(|| engine.is_bots(session)).await
            {
                unseen = true;
                continue;
            }
            let delivery = payload
                .as_ref()
                .map_or(Delivery::Queue, |message| message.delivery);
            let wake = payload
                .as_ref()
                .and_then(|message| wake_summary(&message.text, message.metadata.as_ref()));
            let words = wake.as_deref().unwrap_or(&waiting.text);
            let from = waiting.from.clone()
                .or_else(|| payload.as_ref().and_then(|message| passed_on_by(&message.text, message.metadata.as_ref())));
            let mut item = json!({ "id": id, "words": words, "files": waiting.files,
                "from": from, "on": "box", "delivery": delivery, "held": held });
            if waiting.revision > 0 {
                item["revision"] = json!(waiting.revision);
            }
            if let Some(sender) = payload.as_ref().and_then(|message| sender(&message.text, message.metadata.as_ref())) {
                item["fromSession"] = json!(sender);
            }
            actions::item(&mut item);
            if let Some(message) = &payload {
                item["attachments"] = crate::parts::message_files(&kuvo_store::message_files::Kept::of_home(&engine.home), &message.text, &message.files, message.metadata.as_ref()).await;
                let files = attached(engine, id, &message.text, &waiting.text, &message.files, message.metadata.as_ref()).await;
                if let Some(kept) = listed(files) {
                    item["attached"] = kept;
                }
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
            actions::item(&mut row);
            // A queued start stays over the composer through preparation
            // and any unconfirmed handoff, with the actions for its real state.
            if item.preparing {
                row["shownIn"] = json!("composer");
            }
            row["attachments"] = crate::parts::message_files(&kuvo_store::message_files::Kept::of_home(&engine.home), item.text().unwrap_or_default(), item.files(), item.metadata()).await;
            let files = attached(engine, id, item.text().unwrap_or_default(), &words, item.files(), item.metadata()).await;
            if let Some(kept) = listed(files) {
                row["attached"] = kept;
            }
            items.push(row);
        }
    }
    actions::bar(&mut shown, unseen && items.is_empty());
    shown["items"] = json!(items);
    Ok(shown)
}

/// Whether `shown` says it holds only what isn't listed ([`actions::bar`]).
fn holds_unseen(shown: &Value) -> bool {
    shown["items"].as_array().is_some_and(Vec::is_empty) && (shown["line"] == actions::PAUSED || shown["line"].is_string() && shown["bar"]["idle"]["line"] == actions::PAUSED)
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

async fn transcript_has(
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
        with_items(engine, place.target(), session, queue, &inbox).await
    } else {
        let mut shown = queue.shown(&engine.home);
        shown["items"] = Value::Null;
        actions::bar(&mut shown, false);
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
    engine
        .queues
        .put(session, |state| {
            state.arriving.remove(id);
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
            engine
                .queues
                .put(session, |queue| {
                    let expires = disk::now() + ARRIVING_FOR;
                    queue.stop(Hold::UserStop);
                    queue
                        .arriving
                        .extend(given.iter().map(|id| (id.clone(), expires)));
                })
                .await
                .map_err(save_failed)?;
        }
        // Let in-flight sends finish their handoff before interrupting. A late
        // named send still sees the durable hold once this deadline passes.
        let _turn = tokio::time::timeout(std::time::Duration::from_secs(10), engine.turn(session))
            .await
            .ok();
        return hold_admitted(engine, lease.target(), session, given, turn, Hold::UserStop).await;
    }
    let _turn = engine.turn(session).await;
    if let Some((caller, cancel)) = caller {
        crate::consent::current(caller, cancel)?;
    }
    hold_admitted(engine, lease.target(), session, given, None, Hold::Queue).await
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

pub(crate) async fn hold_on(
    engine: &Engine,
    target: Target<'_>,
    session: &str,
    given: Vec<String>,
    how: Hold,
) -> Result<Value, Refusal> {
    let _admitted = crate::session_move::admit(engine, session, None).await?;
    hold_admitted(engine, target, session, given, None, how).await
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
) -> Result<Value, Refusal> {
    // (Whether it was the person's already: a stop doesn't end that.)
    let mut theirs = false;
    if how != Hold::Queue || !given.is_empty() {
        engine
            .queues
            .put(session, |queue| {
                theirs = queue.held_for_person();
                if how != Hold::Queue {
                    queue.stop(how);
                }
                let expires = disk::now() + ARRIVING_FOR;
                queue
                    .arriving
                    .extend(given.iter().map(|id| (id.clone(), expires)));
            })
            .await
            .map_err(save_failed)?;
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
        .put(session, |queue| {
            // (With nothing waiting, the next message starts it again.)
            let by = queue.held_by.unwrap_or(HeldBy::Person);
            if matches!(how, Hold::UserStopAtRest | Hold::LeadStop) && !theirs && queue.waits_for_you.is_none() {
                queue.held_by = None;
            }
            queue.keep_held(held, &remaining, by);
            if how == Hold::Queue && queue.is_paused() {
                queue.hold_for_person();
            }
        })
        .await
        .map_err(save_failed)?;
    if how != Hold::Queue {
        match turn {
            Some(turn) => {
                let turns = given.into_iter().chain([turn]).collect();
                target.interrupt_turns(session, turns).await
            }
            None => interrupt(engine, target, session, false).await,
        }
        .map_err(queue_failed)?;
        // (A turn the interrupt found ended had ended by itself before now, at a limit perhaps.)
        engine.queues.put(session, |queue| queue.note_stop(how)).await.map_err(save_failed)?;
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
    if matches!(how, Advance::AfterTurn | Advance::Steer)
        && limit::hold_at_cap(engine, target, session).await.map_err(save_failed)?
    {
        return Ok(true);
    }
    // (Waiting for its project to be here: nothing goes, sent now or not.)
    if engine.project_holds(session) {
        return Ok(true);
    }
    // (A coding agent's line starts none the box holds: let go first, so it may start this one.)
    let current = engine
        .queues
        .put(session, |queue| {
            if how == Advance::AfterTurn && queue.is_paused() { return; }
            let routine = |held: &String| entries.iter().any(|item| item.id == *held && item.is_routine());
            queue.held.retain(|held| held != id && !routine(held));
            queue.came_held.retain(|held| held != id && !routine(held));
            queue.order.retain(|ordered| !routine(ordered));
            if matches!(how, Advance::Now | Advance::RetryNow) {
                if let Some(row) = queue.waiting.iter_mut().find(|row| row.id == id) {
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
        if !handoff::send(engine, target, session, id, true).await? {
            return Ok(false);
        }
        if how != Advance::AfterTurn {
            engine
                .queues
                .put(session, |queue| queue.release_from(sending))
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
    // Releasing routine news lets the agent's timer or next prompt take it.
    // Only an explicit Send Now may override its deadline or deferral.
    let now = matches!(how, Advance::Now | Advance::RetryNow) || (!running && !item.is_routine());
    let begins = match target.0.advance_line(session, id, now, how == Advance::RetryNow).await {
        Ok(begins) => begins && !item.is_routine(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(save_failed(error)),
    };
    engine
        .queues
        .put(session, |queue| {
            queue.held.retain(|held| held != id);
            queue.order.retain(|ordered| ordered != id);
            queue.came_held.retain(|held| held != id);
            // (Steered into a turn that goes on, the rest stays held. One a Stop is still ending
            // counts as running too, but what's steered then begins the next: the rest follows.)
            if (now || begins) && how != Advance::AfterTurn {
                queue.release_from(sending);
            }
        })
        .await
        .map_err(save_failed)?;
    Ok(true)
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
    resume_on(engine, lease.target(), session).await
}

pub(crate) async fn resume_move(
    engine: &Engine,
    target: Target<'_>,
    session: &str,
    movement: &str,
) -> Result<(), Refusal> {
    let _turn = engine.turn(session).await;
    let _admitted = crate::session_move::admit(engine, session, Some(movement)).await?;
    resume_on(engine, target, session).await.map(|_| ())
}

/// How `session`'s queue is held, for the agent that started it; with `resume`, let go where its
/// agent's stop or a failed turn holds it.
pub(crate) async fn led_queue(engine: &Engine, session: &str, resume: bool) -> Result<crate::LedQueue, Refusal> {
    use crate::LedQueue;
    let _turn = engine.turn(session).await;
    let _admitted = crate::session_move::admit(engine, session, None).await?;
    let lease = command_target(engine, session).await?;
    let queue = engine.queues.get(session).await.map_err(save_failed)?;
    if queue.held_for_person() {
        return Ok(LedQueue::UsersPause);
    }
    if let Some(wait) = &queue.waits_for_you {
        return Ok(LedQueue::ForUser(limit::waits_line(wait.reason).into()));
    }
    if let Some(stop) = queue.limit_stop.as_ref().filter(|stop| !stop.releasing) {
        return Ok(LedQueue::Limit(limit::line(&engine.home, stop)));
    }
    if !queue.is_paused() {
        return Ok(LedQueue::Open);
    }
    let waiting = inbox(engine, lease.target(), session).await.map_err(queue_failed)?;
    if resume {
        resume_on(engine, lease.target(), session).await?;
    }
    Ok(LedQueue::Paused(queue.order(&waiting).len()))
}

/// The conversation is on `model` now: what waits at another's limit goes on.
pub(crate) async fn model_selected(engine: &Engine, session: &str, model: &Value, at: u64) -> io::Result<()> {
    let text = |field: &str| model[field].as_str().unwrap_or_default().to_owned();
    react(engine, session, QueueEvent::Model { provider: text("providerID"), model: text("id") }, at).await
}

async fn resume_on(engine: &Engine, target: Target<'_>, session: &str) -> Result<Value, Refusal> {
    let current = engine.queues.get(session).await.map_err(save_failed)?;
    engine
        .queues
        .verify_waiting(&current)
        .await
        .map_err(save_failed)?;
    let saved = engine
        .queues
        .put(session, Queue::release)
        .await
        .map_err(save_failed)?;
    if !is_running(engine, target, session)
        .await
        .map_err(queue_failed)?
    {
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
    held_by: Option<HeldBy>,
    held: Vec<String>,
    waiting: Vec<CarriedWaiting>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    order: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    limit_stop: Option<LimitStop>,
}

#[derive(Deserialize, Serialize)]
struct CarriedWaiting {
    shown: Waiting,
    message: Prompt,
}

pub(crate) async fn pack_move(
    engine: &Engine,
    target: Target<'_>,
    sessions: &[String],
) -> Result<BTreeMap<String, Value>, MoveEngineError> {
    let mut packed = BTreeMap::new();
    for session in sessions {
        let state = engine
            .queues
            .get(session)
            .await
            .map_err(MoveEngineError::Storage)?;
        let entries = inbox(engine, target, session).await?;
        if entries.iter().any(|entry| entry.unconfirmed || entry.preparing || entry.send_now)
            || state.waiting.iter().any(|row| row.send_now)
        {
            return Err(MoveEngineError::WaitingQueue);
        }
        if !state.is_paused() && !entries.is_empty() {
            return Err(MoveEngineError::WaitingQueue);
        }
        if !state.is_paused() && state.waiting.is_empty() {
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
                let mut message = engine
                    .queues
                    .waiting_prompt(shown)
                    .await
                    .map_err(|error| MoveEngineError::UnreadableQueue(Some(error)))?
                    .ok_or(MoveEngineError::UnreadableQueue(None))?;
                message.files = carry_prompt_files(std::mem::take(&mut message.files))
                    .await
                    .map_err(|error| MoveEngineError::UnreadableQueue(Some(error)))?;
                let mut shown = shown.clone();
                shown.payload_revision = None;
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
                    .map_err(|error| MoveEngineError::UnreadableQueue(Some(error)))?;
                let (words, from) = entry.shown();
                CarriedWaiting {
                    shown: Waiting {
                        id: own_id,
                        text: words,
                        from,
                        files: file_names(&files),
                        at: disk::now(),
                        revision: 0,
                        payload_revision: None,
                        send_now: false,
                        edit_hold: false,
                        edit_lease: 0,
                        news: is_news(entry.metadata()),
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
        let carried = CarriedQueue {
            held_by: state.held_by,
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
            limit_stop: state.limit_stop,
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
            engine.queues.read_payload(&carried.shown.id, None).await?;
            carried.shown.payload_revision = None;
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
    for (id, row) in queues {
        let _turn = engine.turn(&id).await;
        forget_moved(engine, &id).await?;
        for waiting in &row.waiting {
            engine.queues.save_waiting(&waiting.message).await?;
        }
        engine
            .queues
            .put(&id, |state| {
                // (One that wasn't paused is let go once the move is done.)
                state.held_by = Some(row.held_by.unwrap_or(HeldBy::Unknown));
                state.waiting = row.waiting.into_iter().map(|item| item.shown).collect();
                state.held = row.held;
                state.order = row.order;
                state.limit_stop = row.limit_stop.filter(|_| row.held_by.is_some());
            })
            .await?;
        if row.held_by.is_none() {
            unpaused.push(id);
        }
    }
    Ok(unpaused)
}

pub(crate) async fn forget_moved(engine: &Engine, session: &str) -> io::Result<()> {
    let state = engine.queues.get(session).await?;
    for entry in &state.waiting {
        engine.queues.waiting_prompt(entry).await?;
    }
    engine
        .queues
        .put(session, |queue| *queue = Queue::default())
        .await?;
    for entry in state.waiting {
        engine.queues.remove_payloads(&entry.id).await?;
    }
    Ok(())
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
    files.set_targets(vec![run.join("queues.json"), run.join("fleet-engine-hold.json"),
        home.join("wakes/timezone"), home.join("box/time-zone.json")], vec![(run.join("waiting"), false)]);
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
            let mut shown = snapshot(&engine, &session, false).await?;
            if wants {
                let seen = engine.queues.views.refresh(&engine, &session).await;
                let view = seen.last.as_deref().unwrap_or(&Value::Null);
                actions::bar(&mut shown, holds_unseen(view));
                shown["items"] = view["items"].clone();
            }
            Ok(RouteReply::json::<200>(sessions::typed(shown)?))
        }
    });

    let local = engine.clone();
    routes.register::<events::Spec, _, _>(Access::Any, move |call| {
        let engine = local.clone();
        async move {
            let session = sessions::id(&call)?;
            let mut updates = engine.queues.changes.subscribe();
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
                        yield JsonLine::new(serde_json::from_value::<events::Status200>(value.as_ref().clone())?)?;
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
    let engine = engine.clone();
    let work = async move {
        let _turn = engine.turn(&session).await;
        let _admitted = crate::session_move::admit(&engine, &session, None).await?;
        let lease = command_target(&engine, &session).await?;
        if !advance(&engine, lease.target(), &session, &id, how).await? {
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
    engine
        .queues
        .verify_waiting(&saved)
        .await
        .map_err(save_failed)?;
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
        .put(&session, |queue| queue.order = order)
        .await
        .map_err(save_failed)?;
    Ok(RouteReply::json::<200>(sessions::typed(
        with_items(engine, lease.target(), &session, queue, &inbox).await?,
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
    if !arrival(engine, &session, &id, handoff::HANDOFF_WAIT).await? {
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
    // A native POST still owns this waiting draft: wait for its answer (not under the turn,
    // which that POST holds), a bounded while, and only then say it's still on its way. The
    // client asks once and shows the answer; it never asks again on a timer of its own.
    let mut waited = false;
    loop {
        let prior = engine.queues.get(&session).await.map_err(save_failed)?;
        let check = if prior.contains(&id) { prior.handoffs.check(&id) } else { Ok(()) };
        let Err(refusal) = check else { break };
        if let Some(token) = &token
            && tokio::fs::try_exists(spent_path(engine, &session, &id, token))
                .await
                .map_err(save_failed)?
        {
            return Err(not_waiting());
        }
        if waited {
            return Err(refusal);
        }
        handoff::answered(engine, &session, &id, handoff::HANDOFF_WAIT).await?;
        waited = true;
    }
    let _turn = engine.turn(&session).await;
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
            if !handoff::removable(
                engine,
                lease.as_ref().map(Place::target),
                &session,
                &id,
                &current.handoffs,
                items.as_deref(),
            )
            .await?
            {
                return Err(not_waiting());
            }
            let prompt = engine
                .queues
                .waiting_prompt(waiting)
                .await
                .map_err(save_failed)?
                .ok_or_else(not_waiting)?;
            let mut removed = removed_value(
                &id,
                &prompt.text,
                &waiting.text,
                prompt.delivery,
                &prompt.files,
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
                item.files(),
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
                        .put(&session, |queue| {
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
            .clear(&session, &id)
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
        let lease = command_target(self, session).await?;
        let _turn = self.turn(session).await;
        let how = if by == StoppedBy::Lead { Hold::LeadStop } else { Hold::UserStopAtRest };
        hold_on(self, lease.target(), session, items, how).await
    }

    /// The queue paused for the user, until they write or Resume; `if_limited`: only one a usage
    /// limit paused, so its reset doesn't set it going.
    pub async fn pause_for_user(&self, session: &str, if_limited: bool) -> Result<(), Refusal> {
        if !sessions::valid_id(session) {
            return Ok(());
        }
        let put = self.queues.put(session, |queue| {
            if !if_limited || queue.limit_stop.is_some() {
                queue.stop(Hold::UserStop);
            }
        });
        put.await.map(drop).map_err(save_failed)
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
            "session.inbox.enqueued" if own_steer(&data["item"]) => QueueEvent::Reopen,
            "session.idle" if self.stops.contains_key(session) => return,
            "session.execution.succeeded" | "session.idle" | "session.inbox.enqueued" => {
                QueueEvent::Drain
            }
            "session.execution.interrupted" => match data["reason"].as_str() {
                Some("superseded" | "inactivity" | "agent-exit" | "followup-interrupted") => QueueEvent::Drain,
                Some("restart") => return,
                Some("stopped") => QueueEvent::Stopped,
                _ => QueueEvent::Hold(None),
            },
            "session.execution.failed" => {
                QueueEvent::Failed(limit::classify(&data["error"], at))
            }
            "session.inbox.delivered" | "session.inbox.cancelled" => QueueEvent::Prune,
            "session.deleted" => QueueEvent::Discard,
            _ => return,
        };
        let delay = match &operation {
            QueueEvent::Started | QueueEvent::Reopen => Duration::ZERO,
            QueueEvent::Hold(_) | QueueEvent::Stopped | QueueEvent::Drain => {
                Duration::from_millis(1500)
            }
            _ => Duration::from_millis(100),
        };
        let deadline = now + delay;
        let delay_scope = stop.child_token();
        let delayed = match &operation {
            QueueEvent::Hold(_) | QueueEvent::Stopped => Some(&mut self.stops),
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
        if state.waiting.iter().any(|row| row.payload_revision.is_some()) {
            let _turn = engine.turn(&session).await;
            if let Ok(current) = engine.queues.get(&session).await {
                for row in current.waiting.iter().filter(|row| row.payload_revision.is_some()) {
                    if let Err(error) = engine.queues.seal_waiting(&session, &row.id).await {
                        eprintln!("Kuvo could not reconcile waiting message {}: {error}", row.id);
                    }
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
            || state.limit_stop.is_some()
            || (!state.in_turn() && state.resumed.is_none())
            || !state.inbox_moved.is_empty()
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
    Hold(Option<LimitStop>),
    /// A coding agent's turn the box stopped (Stop, archiving): held, unless resumed since.
    Stopped,
    Failed(Option<LimitStop>),
    /// It was put on another model: one held at the old one's limit, or its account's, goes on.
    Model { provider: String, model: String },
    Prune,
    Discard,
    Started,
    Reopen,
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
    if matches!(operation, QueueEvent::Discard) {
        return engine.queues.discard(session).await;
    }
    if matches!(operation, QueueEvent::Started) {
        engine
            .queues
            .put(session, |state| {
                // (Kept while what waited at that limit still waits: it says why, if it gets old.)
                if state.resumed_limit_at.is_some_and(|resumed| resumed <= at) && !state.waits_since_limit() {
                    state.resumed_limit_at = None;
                }
            })
            .await?;
        return Ok(());
    }
    if matches!(operation, QueueEvent::Reopen) {
        engine
            .queues
            .put(session, |state| {
                if state.limit_stop.as_ref().is_some_and(|stop| stop.cap.is_some()) {
                    return;
                }
                // (What stopped it after the message, the end of the very turn it started perhaps,
                // can be kept first, and holds.)
                let limited = state.limit_stop.as_ref().and_then(|stop| stop.stopped_at);
                if state.stopped.max(limited).is_some_and(|stopped| stopped > at) {
                    return;
                }
                // (As Resume leaves it, whoever held it: nothing of that hold counts any more.)
                if state.is_paused() || state.limit_stop.is_some() {
                    state.release_from(at);
                }
            })
            .await?;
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
    let saved = engine.queues.get(session).await?;
    // (A stop holds what waits as it's made, so its turn's end, which a coding agent can take a
    // moment to say, holds nothing sent or resumed since: what's next goes, as its line doesn't
    // carry on after a turn that was stopped.)
    let operation = match operation {
        QueueEvent::Stopped if !saved.is_paused() && saved.resumed.is_some() => QueueEvent::Drain,
        QueueEvent::Stopped | QueueEvent::Hold(None) if saved.ends_stop(at) => QueueEvent::Drain,
        QueueEvent::Stopped => QueueEvent::Hold(None),
        operation => operation,
    };
    if matches!(operation, QueueEvent::Prune) && saved.held.is_empty() && saved.order.is_empty() {
        return Ok(());
    }
    if matches!(operation, QueueEvent::Drain)
        && (saved.is_paused()
            || saved.limit_stop.is_some()
            || !saved.inbox_moved.is_empty())
    {
        return Ok(());
    }
    if let QueueEvent::Hold(limit) | QueueEvent::Failed(limit) = &operation {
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
        if let Some(limit) = limit
            && (!saved.is_paused() || saved.limit_stop.is_some())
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
                    .put(session, |state| {
                        state.held_by = Some(HeldBy::Limit);
                        state.probes = 0;
                        state.waits_for_you = None;
                        state.limit_stop = Some(limit);
                    })
                    .await?;
                *kept = true;
            }
        }
    }
    let entries = inbox(engine, lease, session)
        .await
        .map_err(io::Error::other)?;
    let waiting = entries
        .iter()
        .filter(|row| row.is_message())
        .collect::<Vec<_>>();
    match operation {
        QueueEvent::Discard | QueueEvent::Started | QueueEvent::Reopen | QueueEvent::Stopped | QueueEvent::Model { .. } => {
            unreachable!("handled locally")
        }
        QueueEvent::Prune => {
            engine
                .queues
                .put(session, |state| {
                    let present = |id: &String| {
                        state.waiting.iter().any(|row| row.id == *id)
                            || waiting.iter().any(|row| row.id == *id)
                    };
                    state.held.retain(present);
                    state.order.retain(present);
                })
                .await?;
        }
        QueueEvent::Hold(_) | QueueEvent::Failed(_) => {
            // The failure event can trail a new answer to an earlier question.
            // That explicit send must survive both inbox reads, including when
            // it arrives between them. A deliberate Stop still holds messages.
            let late_answer = |row: &Inbox| matches!(operation, QueueEvent::Failed(_))
                && row.send_now && row.id.starts_with("msg_ask_");
            let mut queued = Vec::new();
            for item in waiting
                .iter()
                .filter(|row| row.delivery == Delivery::Steer && !saved.held.contains(&row.id))
                .filter(|row| !late_answer(row))
            {
                if set_delivery(engine, lease, session, &item.id, Delivery::Queue)
                    .await
                    .is_ok()
                {
                    queued.push(item.id.clone());
                }
            }
            let mut remaining = inbox(engine, lease, session).await.unwrap_or(entries);
            remaining.retain(|row| !late_answer(row));
            for summary in remaining.iter().filter(|row| !row.is_message()) {
                let _ = lease.take_back(engine, session, &summary.id).await;
            }
            let by = if matches!(operation, QueueEvent::Failed(_)) { HeldBy::Failure } else { HeldBy::Unknown };
            engine
                .queues
                .put(session, |state| state.keep_held(queued, &remaining, by))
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
    if kept.probes == 0 && kept.limit_stop.is_none() {
        return Ok(());
    }
    let _turn = engine.turn(session).await;
    let saved = engine.queues.get(session).await?;
    let over = saved.limit_stop.as_ref().is_some_and(|stop| !stop.releasing && stop.cap.is_none() && stop.stopped_at.is_some_and(|stopped| stopped < at));
    if saved.probes == 0 && !over {
        return Ok(());
    }
    let released = engine
        .queues
        .put(session, |state| {
            state.probes = 0;
            if state.limit_stop.as_ref().is_some_and(|stop| !stop.releasing && stop.cap.is_none() && stop.stopped_at.is_some_and(|stopped| stopped < at)) {
                state.limit_stop = None;
                state.resumed_limit_at = Some(at);
                if state.held_by == Some(HeldBy::Limit) {
                    state.held_by = None;
                }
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
    if queue.is_paused() || !queue.inbox_moved.is_empty() {
        return Ok(true);
    }
    // What waited over a week, as a queue an older Kuvo kept at a limit may have, isn't sent by
    // itself: it waits for the person, as it would at the limit's reset. Only one that
    // waited at a limit says so; any other is paused, with nothing said of a limit.
    if limit::waited_too_long(queue, disk::now()) {
        let now = disk::now();
        engine
            .queues
            .put(session, |state| {
                if !state.is_paused() && limit::waited_too_long(state, now) {
                    state.held_by = Some(HeldBy::Age);
                    if state.waited_at_limit() {
                        state.held_by = Some(HeldBy::Limit);
                        state.waits_for_you = Some(WaitsForYou { reason: WaitReason::Old, since: now, account: None });
                    }
                }
            })
            .await?;
        return Ok(true);
    }
    if limit::hold_at_cap(engine, target, session).await? {
        return Ok(true);
    }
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
