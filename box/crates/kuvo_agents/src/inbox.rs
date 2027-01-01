//! What waits to go to a coding agent, kept in the conversation's
//! `agent.json` (`inbox`), and the rules for what goes next.

use crate::session::{CardAnswer, Prompt, PromptFile, SteerReceipt};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{io::Read, path::PathBuf};

/// How much of an attached text file goes into the message.
const TEXT_FILE_LIMIT: u64 = 200_000;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Delivery {
    /// Into the turn under way where its agent takes one partway, else next.
    #[default]
    Steer,
    /// After the turn under way, in line.
    Queue,
}

impl Delivery {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Steer => "steer",
            Self::Queue => "queue",
        }
    }
}

/// A message handed to the agent whose acceptance isn't known yet. Saved
/// before the handoff, so a restart settles it by the receipt rather than
/// sending it again.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct SavedReceipt {
    pub provider: String,
    pub receipt: ReceiptFields,
    /// No conclusive native refusal is available; only positive evidence or explicit retry can settle it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unconfirmed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<Value>,
    /// Given to the turn under way, which goes on: nothing to settle or take back meanwhile.
    #[serde(default, rename = "underWay", skip_serializing_if = "std::ops::Not::not")]
    pub under_way: bool,
    /// That turn's agent has it and hasn't read it yet. Its row is written where it reads it,
    /// or where the turn ends if it never does.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub taken: bool,
    /// Its agent took it and said it never read it. Saved before its row is, which says only that
    /// it's in the conversation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub missed: bool,
}

impl SavedReceipt {
    /// Whether nobody can say any more if the agent took it: only the person can settle it.
    pub fn left_unconfirmed(&self) -> bool {
        self.unconfirmed && !self.under_way && !self.taken
    }

    /// Its agent took it, in a turn that's over without a word on whether it read it: the agent is
    /// asked, and nothing else starts until it has answered.
    pub fn asks_if_read(&self) -> bool {
        self.taken && !self.under_way
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ReceiptFields {
    pub thread: String,
    pub turn: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder: Option<String>,
}

impl From<SteerReceipt> for ReceiptFields {
    fn from(receipt: SteerReceipt) -> Self {
        Self {
            thread: receipt.thread,
            turn: receipt.turn,
            message: receipt.message,
            holder: receipt.holder,
        }
    }
}

impl From<ReceiptFields> for SteerReceipt {
    fn from(receipt: ReceiptFields) -> Self {
        Self {
            thread: receipt.thread,
            turn: receipt.turn,
            message: receipt.message,
            holder: receipt.holder,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct RowDetails {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Map<String, Value>>,
}

pub type Synthetic = RowDetails;
impl RowDetails {
    pub(crate) fn apply(&self, row: &mut Value) {
        if let Some(description) = &self.description {
            row["description"] = Value::String(description.clone());
        }
        if let Some(metadata) = &self.metadata {
            row["metadata"] = Value::Object(metadata.clone());
        }
    }
}

/// What an empty native history means for this attempt. An interrupted
/// write can still arrive after the lookup. Only a positive reply settles it.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum IfAbsent {
    #[default]
    Retry,
    Carry,
    Wait,
}

impl IfAbsent {
    fn retries(&self) -> bool {
        *self == Self::Retry
    }
}

/// How far a message that begins a turn has come.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Start {
    /// The agent it goes to, once known.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent: String,
    /// The current native message ID. Older lines can name several
    /// attempts of the same agent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handed: Vec<String>,
    /// Which native conversation can answer for this attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
    /// A continuation can carry this message after its original start has left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub carrier: Option<String>,
    #[serde(default, rename = "ifAbsent", skip_serializing_if = "IfAbsent::retries")]
    pub if_absent: IfAbsent,
    /// The agent showed that it has it, and it's about to leave the line.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub heard: bool,
}

/// The local transcript can be staged before the adapter is asked to start.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StartState {
    Preparing,
    Handing,
}

/// One message in line, in the bridge's saved shape. Keys this resident
/// doesn't act on (`adopt`, `compact`, `resume`) stay as they were.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Input {
    pub id: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub files: Vec<Value>,
    #[serde(default)]
    pub delivery: Delivery,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steer_receipt: Option<SavedReceipt>,
    /// A Send Now accepted by the resident, until it leaves the line or the user holds it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub send_now: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_state: Option<StartState>,
    /// Picked to begin a turn, so its row can be in the conversation already though no agent has
    /// it: a start that was cut short begins again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starts: Option<Start>,
    /// Kuvo sent it again by itself with nobody to say whether its agent had it. It does that once.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sent_again: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synthetic: Option<Synthetic>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_answer: Option<CardAnswer>,
    /// Kept for a resident that takes this one's place: it goes first there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held: bool,
    /// Open for editing (`queue.edit`): held until it's saved or let go.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub edit_hold: bool,
    /// When the open edit's lease runs out (ms since epoch); 0 while not held.
    #[serde(default, rename = "editLease", skip_serializing_if = "is_zero_lease")]
    pub edit_lease: u64,
    /// How many times it was edited while it waited: an edit names the one it changes.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub revision: u32,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

fn is_zero(revision: &u32) -> bool {
    *revision == 0
}

fn is_zero_lease(lease: &u64) -> bool {
    *lease == 0
}

impl Input {
    /// A command-result notice Kuvo made to wake a conversation whose command ended.
    pub(crate) fn is_command_result(&self) -> bool {
        self.metadata
            .as_ref()
            .and_then(|metadata| metadata.get("kuvo"))
            .and_then(|kuvo| kuvo.get("commandResult"))
            == Some(&Value::Bool(true))
    }

    /// The selected/handed-over message goes first on the next resident.
    pub fn keep_for_next(&mut self) -> bool {
        let changed = !self.held || self.delivery != Delivery::Steer;
        self.held = true;
        self.delivery = Delivery::Steer;
        changed
    }

    pub fn new(id: String, text: String, files: Vec<Value>, delivery: Delivery) -> Self {
        Self {
            id,
            text,
            files,
            delivery,
            steer_receipt: None,
            send_now: false,
            start_state: None,
            starts: None,
            sent_again: false,
            metadata: None,
            synthetic: None,
            card_answer: None,
            held: false,
            edit_hold: false,
            edit_lease: 0,
            revision: 0,
            other: Map::new(),
        }
    }

    /// An app carry-on note waits for the next turn (the app may Stop with
    /// resume after selecting a model). A parent's relayed child message is
    /// allowed into its active turn, as is an ordinary message. One that began a turn of its own
    /// begins one again.
    pub(crate) fn can_steer_now(&self) -> bool {
        self.starts.is_none() && self.synthetic.as_ref().is_none_or(|note| {
            note.metadata
                .as_ref()
                .and_then(|metadata| metadata.get("kuvo"))
                .and_then(|kuvo| kuvo["relayedTo"].as_str())
                .is_some()
        })
    }

    pub fn is_compaction(&self) -> bool {
        self.other.get("compact").and_then(Value::as_bool) == Some(true)
    }

    /// A summary Kuvo started on its own at the limit, not one the person asked for.
    pub(crate) fn is_automatic_compaction(&self) -> bool {
        self.is_compaction()
            && self.other.get("compactAutomatic").and_then(Value::as_bool) == Some(true)
    }

    fn kuvo(&self) -> Option<&Value> {
        self.metadata.as_ref()?.get("kuvo")
    }

    /// The wake-up, watch or ended command it tells of.
    fn occurrence(&self) -> Option<&str> {
        self.kuvo()?.pointer("/wake/occurrence")?.as_str()
    }

    /// Whether it stays in the line, marked, until its agent takes the turn it begins.
    pub(crate) fn begins_from_line(&self) -> bool {
        self.send_now || self.occurrence().is_some() || self.kuvo().is_some_and(|kuvo| kuvo["routineAt"].is_u64())
    }

    /// Whether it's Kuvo's own word, with nothing of the person's or another agent's in it: a
    /// wake-up, what a watch saw, a command's end or news of its sessions.
    pub(crate) fn is_kuvos_own(&self) -> bool {
        (self.occurrence().is_some() || self.is_command_result() || self.is_session_news())
            && self.kuvo().is_some_and(|kuvo| kuvo["person"] != true)
    }

    /// The repeating wake-up it's a round of (`kuvo_store::wakes::name`).
    fn repeating(&self) -> Option<&str> {
        let mut parts = self.occurrence()?.splitn(3, '-');
        parts.next()?.parse::<i64>().ok()?;
        let letters = parts.next()?;
        parts.next().map(|_| letters)
    }

    /// Whether it's a later round of the wake-up `earlier` is of, which says nothing else.
    pub(crate) fn follows(&self, earlier: &Input) -> bool {
        self.repeating().is_some() && self.repeating() == earlier.repeating()
            && earlier.is_kuvos_own() && earlier.routine_aliases().next().is_none()
    }

    /// The box's routine delivery deadline. A selected or explicitly sent message no longer waits.
    pub(crate) fn is_routine(&self) -> bool {
        !self.send_now && self.start_state.is_none()
            && self.metadata.as_ref().and_then(|m| m.get("kuvo"))
                .is_some_and(|kuvo| kuvo["routineAt"].is_u64())
    }

    pub(crate) fn service_result(&self) -> bool {
        self.kuvo().is_some_and(|kuvo| kuvo["serviceResult"] == true)
    }

    pub(crate) fn is_background_result(&self) -> bool {
        self.is_routine() && self.background_command()
    }

    pub(crate) fn background_command(&self) -> bool {
        self.occurrence().is_some_and(|id| id.starts_with(kuvo_store::message_origin::BACKGROUND_COMMAND))
    }

    /// Keep the earliest deadline and acknowledge retries of every constituent,
    /// both while gathering and after the aggregate reaches the transcript.
    pub(crate) fn append_background_result(&mut self, result: &Input) {
        let at = self.routine_at().into_iter().chain(result.routine_at()).min();
        let mut aliases: Vec<_> = self.routine_aliases().map(str::to_owned).collect();
        aliases.push(result.id.clone());
        let summary = format!("{} background commands ended", aliases.len() + 1);
        let kuvo = self.metadata.as_mut().and_then(|metadata| metadata.get_mut("kuvo"))
            .expect("background result has wake metadata");
        // The agent sees only text. Give it the same heading as the card,
        // leaving the command notes and log excerpts intact underneath.
        const MARKER: &str = "[Wake-up] ";
        let previous = kuvo["wake"]["summary"].as_str().unwrap_or_default();
        let body = self.text.strip_prefix(MARKER).unwrap_or(&self.text);
        let body = body.strip_prefix(&format!("{previous}\n\n")).unwrap_or(body);
        let next = result.text.strip_prefix(MARKER).unwrap_or(&result.text);
        self.text = format!("{MARKER}{summary}\n\n{body}\n\n{next}");
        kuvo["routineAliases"] = serde_json::json!(aliases);
        kuvo["wake"]["summary"] = summary.into();
        if let Some(at) = at {
            kuvo["routineAt"] = at.into();
        }
        // An older resident may have deferred the original result.
        if let Some(fields) = kuvo.as_object_mut() {
            if !result.service_result() {
                fields.remove("serviceResult");
            }
            fields.remove("routineDeferred");
            fields.remove("routineDeferredUntil");
        }
        // A small-model decision about the old text cannot decide this revision.
        self.revision = self.revision.saturating_add(1);
    }

    pub(crate) fn routine_deferred(&self) -> bool {
        self.is_routine() && self.metadata.as_ref().and_then(|m| m.get("kuvo"))
            .is_some_and(|kuvo| kuvo["routineDeferred"] == true)
    }

    pub(crate) fn routine_approved(&self) -> bool {
        self.is_routine() && self.metadata.as_ref().and_then(|m| m.get("kuvo"))
            .is_some_and(|kuvo| kuvo["routineApproved"] == true)
    }

    pub(crate) fn routine_at(&self) -> Option<u64> {
        if !self.is_routine() { return None; }
        kuvo_store::message_origin::routine_deadline(self.metadata.as_ref()?.get("kuvo")?)
    }

    pub(crate) fn routine_aliases(&self) -> impl Iterator<Item = &str> {
        self.metadata.as_ref().and_then(|m| m.get("kuvo"))
            .and_then(|m| m.get("routineAliases")).and_then(Value::as_array)
            .into_iter().flatten().filter_map(Value::as_str)
    }

    pub(crate) fn acknowledges(&self, id: &str) -> bool {
        self.id == id || self.routine_aliases().any(|alias| alias == id)
    }

    /// Whether it's the box's news of sessions the conversation started (`kuvo.note.sessions`,
    /// those it's of): that waits behind every other message queued.
    pub fn is_session_news(&self) -> bool {
        let metadata = self.metadata.as_ref().and_then(|metadata| metadata.get("kuvo"));
        metadata
            .and_then(|kuvo| kuvo.pointer("/note/sessions"))
            .is_some_and(Value::is_array)
    }

    /// Queued and not yet picked or handed on: what a message may go ahead of.
    fn waits_queued(&self) -> bool {
        self.delivery == Delivery::Queue
            && self.steer_receipt.is_none()
            && self.start_state.is_none()
            && !self.held
            && !self.send_now
    }

    /// The turn responsible for this input, including one carried on a continuation.
    pub(crate) fn handoff_turn(&self) -> &str {
        self.starts.as_ref().and_then(|start| start.carrier.as_deref()).unwrap_or(&self.id)
    }

    /// Handed to its agent to begin a turn, which hasn't said yet that it took it.
    pub(crate) fn begins_unanswered(&self) -> bool {
        self.start_state == Some(StartState::Handing)
    }

    /// Handed to its agent, which can't be told to have it: with no turn under way, only the person
    /// can settle it.
    pub(crate) fn waits_for_person(&self) -> bool {
        self.begins_unanswered() || self.steer_receipt.as_ref().is_some_and(SavedReceipt::left_unconfirmed)
    }

    /// Whether the turn it was to begin ended before its agent was even asked (its folder gone, its
    /// account signed out of), and it stays here, where `turn` is the turn under way. (Not one the
    /// person sent again, which goes after that.)
    pub(crate) fn turned_away(&self, turn: Option<&str>) -> bool {
        self.held && !self.send_now && self.start_state == Some(StartState::Preparing) && self.starts.is_none() && turn != Some(self.id.as_str())
    }

    /// As the inbox lists it to clients.
    pub fn listed(&self, session: &str) -> Value {
        self.listed_in(session, None)
    }

    /// The same, where `turn` is the turn under way in its conversation.
    pub(crate) fn listed_in(&self, session: &str, turn: Option<&str>) -> Value {
        let (kind, payload) = self.item();
        let mut listed = serde_json::json!({
            "id": self.id, "sessionID": session, "type": kind,
            "payload": payload, "delivery": self.delivery.as_str(),
        });
        if self.revision > 0 {
            listed["revision"] = self.revision.into();
        }
        if self.send_now {
            listed["sendNow"] = true.into();
        }
        if self.edit_hold {
            listed["editHold"] = true.into();
        }
        // keep_for_next changes delivery to steer for recovery. While preparing
        // a new turn this is still a queued start, not a steer into a running turn. It stays one
        // while that turn's agent says nothing yet, however long it takes: only with that turn
        // gone can nobody say whether the agent took it.
        let begins = self.begins_unanswered() && turn == Some(self.handoff_turn());
        if self.start_state == Some(StartState::Preparing) || begins {
            listed["preparing"] = true.into();
        }
        if self.begins_unanswered() && !begins
            || self.steer_receipt.as_ref().is_some_and(SavedReceipt::left_unconfirmed)
        {
            listed["unconfirmed"] = true.into();
        }
        if self.turned_away(turn) {
            listed["turnedAway"] = true.into();
        }
        if self.steer_receipt.as_ref().is_some_and(|receipt| receipt.under_way) {
            listed["handedOver"] = true.into();
        }
        if self.steer_receipt.as_ref().is_some_and(|receipt| receipt.taken) {
            listed["taken"] = true.into();
        }
        listed
    }

    /// The item an enqueue event carries.
    pub fn item(&self) -> (&'static str, Value) {
        if self.is_compaction() {
            return ("compaction", Value::Object(Map::new()));
        }
        let mut payload = Map::new();
        payload.insert("text".into(), Value::String(self.text.clone()));
        if let Some(synthetic) = &self.synthetic {
            if let Some(description) = &synthetic.description {
                payload.insert("description".into(), Value::String(description.clone()));
            }
            if let Some(metadata) = &synthetic.metadata {
                payload.insert("metadata".into(), Value::Object(metadata.clone()));
            }
            return ("synthetic", Value::Object(payload));
        }
        payload.insert("files".into(), Value::Array(self.files.clone()));
        if let Some(metadata) = &self.metadata {
            payload.insert("metadata".into(), Value::Object(metadata.clone()));
        }
        ("user", Value::Object(payload))
    }

    pub(crate) fn row_details(&self) -> Option<RowDetails> {
        let mut details = self.synthetic.clone().unwrap_or_default();
        if details.metadata.is_none() {
            details.metadata = self.metadata.clone();
        }
        (details.description.is_some() || details.metadata.is_some()).then_some(details)
    }
    pub(crate) fn row(&self) -> Value {
        let mut row = crate::turn_projection::user(&self.prompt_as_sent());
        if let Some(details) = self.row_details() {
            details.apply(&mut row);
        }
        row
    }

    /// The message as you sent it, as its row shows it.
    pub fn prompt_as_sent(&self) -> Prompt {
        Prompt {
            id: self.id.clone(),
            text: self.text.clone(),
            files: self.files.iter().filter_map(prompt_file).collect(),
            synthetic: self.synthetic.is_some(),
            card_answer: self.card_answer,
        }
    }

    /// What the agent is handed: a text file attached goes in the words, as
    /// for the message that starts a turn; other files go as files.
    pub fn prompt(&self) -> Prompt {
        let files = self
            .files
            .iter()
            .filter_map(prompt_file)
            .collect::<Vec<_>>();
        let (text, files) = with_text_files(&self.text, files);
        Prompt {
            id: self.id.clone(),
            text,
            files,
            synthetic: self.synthetic.is_some(),
            card_answer: self.card_answer,
        }
    }
}

/// How a message leaves its conversation's line.
#[derive(Clone, Debug)]
pub(crate) enum Left {
    /// This agent took the steer. Its read event can come later.
    Accepted(String),
    /// Its agent explicitly reported this message as missed.
    Refused,
    /// It began a turn, or needs no agent.
    Began,
    /// Its turn starts, and this agent doesn't have it yet (`Starting`).
    Starts(String),
}

/// What a client sees change in a conversation's line.
#[derive(Clone, Debug)]
pub enum InboxEvent {
    Enqueued {
        session: String,
        input: Box<Input>,
    },
    /// It left the line into the conversation: this row is in its transcript.
    Delivered {
        session: String,
        id: String,
        row: Value,
    },
    Cancelled {
        session: String,
        id: String,
    },
    DeliveryChanged {
        session: String,
        id: String,
        delivery: Delivery,
    },
    /// Its words or files changed while it waited, in its place.
    Edited {
        session: String,
        id: String,
        revision: u32,
    },
    /// A turn started.
    /// `turn`: the id of what began it. `at`: when. `goes_on`: an earlier resident began it.
    Started {
        session: String,
        turn: String,
        at: i64,
        goes_on: bool,
    },
    /// A turn ended: as its agent said, unless you stopped it (`stopped`).
    Ended {
        session: String,
        outcome: Option<crate::session::Outcome>,
        stopped: bool,
        resuming: bool,
        interrupted_followup: bool,
        /// What began it.
        turn: Option<String>,
        /// Its place in the turns' order (`crate::sequence`), as stamped on its conversation
        /// before this was said.
        sequence: u64,
    },
    /// Nothing runs, and what was to go has gone.
    Idle {
        session: String,
    },
    /// What its turn wrote, as it's written: a step, its words as they stream, a tool call, its
    /// model failing and tried again…
    Told {
        session: String,
        told: crate::turn_told::Told,
    },
}

impl InboxEvent {
    /// A piece of words as they stream, which only a client showing them wants.
    pub fn is_delta(&self) -> bool {
        matches!(self, Self::Told { told, .. } if told.is_delta())
    }

    /// Its place in the turns' order (`crate::sequence`): a turn's end has one.
    pub fn sequence(&self) -> Option<u64> {
        match self {
            Self::Ended { sequence, .. } => Some(*sequence),
            _ => None,
        }
    }

    /// The turn it's the end of, by what began it.
    pub fn ended(&self) -> Option<&str> {
        match self {
            Self::Ended { turn, .. } => turn.as_deref(),
            _ => None,
        }
    }

    /// The event in the engine's words: its session, kind and data, as the
    /// box's queue follows the engine's.
    pub fn engine_words(&self) -> (&str, &'static str, Value) {
        use crate::session::Outcome;
        use serde_json::json;
        match self {
            Self::Enqueued { session, input } => {
                let (kind, payload) = input.item();
                let item =
                    json!({"type": kind, "payload": payload, "delivery": input.delivery.as_str()});
                (
                    session,
                    "session.inbox.enqueued",
                    json!({"sessionID": session, "inboxID": input.id, "item": item}),
                )
            }
            Self::Delivered { session, id, row } => {
                let mut data = json!({"sessionID": session, "inboxID": id});
                // (A summary has no message of its own.)
                if !row.is_null() {
                    data["message"] = row.clone();
                }
                (session, "session.inbox.delivered", data)
            }
            Self::Cancelled { session, id } => (
                session,
                "session.inbox.cancelled",
                json!({"sessionID": session, "inboxID": id}),
            ),
            Self::DeliveryChanged {
                session,
                id,
                delivery,
            } => (
                session,
                "session.inbox.delivery.changed",
                json!({"sessionID": session, "inboxID": id, "delivery": delivery.as_str()}),
            ),
            Self::Edited {
                session,
                id,
                revision,
            } => (
                session,
                "session.inbox.edited",
                json!({"sessionID": session, "inboxID": id, "revision": revision}),
            ),
            Self::Told { session, told } => {
                let (kind, data) = told.words(session);
                (session, kind, data)
            }
            Self::Started { session, turn, at, goes_on } => {
                let mut data = json!({"sessionID": session, "turn": turn, "at": at});
                if *goes_on {
                    data["goesOn"] = true.into();
                }
                (session, "session.execution.started", data)
            }
            Self::Ended {
                session,
                outcome,
                stopped,
                resuming,
                interrupted_followup,
                ..
            } => match outcome {
                _ if *interrupted_followup => (
                    session,
                    "session.execution.interrupted",
                    json!({"sessionID": session, "reason": "followup-interrupted"}),
                ),
                _ if *resuming => (
                    session,
                    "session.execution.interrupted",
                    json!({"sessionID": session, "reason": "superseded"}),
                ),
                Some(Outcome::Succeeded) if !stopped => (
                    session,
                    "session.execution.succeeded",
                    json!({"sessionID": session}),
                ),
                Some(Outcome::Failed(error)) if !stopped => (
                    session,
                    "session.execution.failed",
                    json!({"sessionID": session, "error": error.reason()}),
                ),
                Some(Outcome::AgentExited(_)) if !stopped => (
                    session,
                    "session.execution.interrupted",
                    json!({"sessionID": session, "reason": "agent-exit"}),
                ),
                _ if *stopped => (
                    session,
                    "session.execution.interrupted",
                    json!({"sessionID": session, "reason": "stopped"}),
                ),
                _ => (
                    session,
                    "session.execution.interrupted",
                    json!({"sessionID": session}),
                ),
            },
            Self::Idle { session } => (session, "session.idle", json!({"sessionID": session})),
        }
    }
}

/// Where `input` goes in `line`: at its end, but a queued message that isn't session news (the
/// user's, or another agent's) goes ahead of the session news still waiting there, so it never
/// waits behind a bot's wakes (#5632).
pub fn place_in_line(line: &[Input], input: &Input) -> usize {
    let ahead = input.waits_queued() && !input.is_session_news() && !input.is_compaction();
    let news = || {
        line.iter()
            .position(|waiting| waiting.waits_queued() && waiting.is_session_news())
    };
    ahead.then(news).flatten().unwrap_or(line.len())
}

/// What the line does next once nothing runs. `ended` is how the turn that
/// just ended went: after one that succeeded the next in line goes, steered
/// ones first. `go` is a Send Now or a Resume waiting for the session to be
/// free. One being handed over waits for its answer.
pub fn next_in_line(
    line: &[Input],
    ended_succeeded: bool,
    go: bool,
    handing: impl Fn(&str) -> bool,
) -> Option<usize> {
    let free = |input: &Input| input.steer_receipt.is_none()
        && input.start_state != Some(StartState::Handing) && !input.edit_hold && !handing(&input.id);
    // An answer can arrive while the failing turn is still listed as running.
    // Its durable Send Now applies only to that answer. Stop clears it.
    let mut next = line.iter().position(|input| {
        input.delivery == Delivery::Steer
            && (ended_succeeded || go || (input.send_now && input.card_answer.is_some()))
            && free(input)
    });
    if ended_succeeded && next.is_none() {
        next = line.iter().position(free);
    }
    next
}

pub(crate) fn prompt_file(file: &Value) -> Option<PromptFile> {
    let uri = file.get("uri")?.as_str()?.to_owned();
    let name = file.get("name").and_then(Value::as_str).map(str::to_owned);
    match kuvo_store::message_files::inline_bytes(file) {
        Some(Ok((mime, data))) => return Some(PromptFile { mime: mime.to_owned(), data: Some(data), path: None, uri, name }),
        // (Its agent is told where it was.)
        Some(Err(error)) => eprintln!("A message's file can't be read ({error}): {uri}"),
        None => {}
    }
    let mime = file
        .get("mime")
        .and_then(Value::as_str)
        .filter(|mime| !mime.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| mime(&uri));
    if let Some(rest) = uri.strip_prefix("data:") {
        let (head, payload) = rest.split_once(',').unwrap_or((rest, ""));
        let data = if head.ends_with(";base64") {
            payload.to_owned()
        } else {
            STANDARD.encode(percent_decode_str(payload).collect::<Vec<u8>>())
        };
        return Some(PromptFile {
            uri,
            mime,
            name,
            path: None,
            data: Some(data),
        });
    }
    let path = uri
        .starts_with("file:")
        .then(|| url::Url::parse(&uri).ok()?.to_file_path().ok())
        .flatten();
    Some(PromptFile {
        uri,
        mime,
        name,
        path,
        data: None,
    })
}

fn mime(uri: &str) -> String {
    if let Some(rest) = uri.strip_prefix("data:") {
        let kind = rest.split([';', ',']).next().unwrap_or_default();
        return if kind.is_empty() { "text/plain" } else { kind }.to_owned();
    }
    let extension = uri
        .split('?')
        .next()
        .unwrap_or_default()
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "bmp" => "image/bmp",
        "tiff" => "image/tiff",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "md" => "text/markdown",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
    .to_owned()
}

/// Text files in the words, as the engine puts them; the rest stay files.
pub fn with_text_files(text: &str, files: Vec<PromptFile>) -> (String, Vec<PromptFile>) {
    let mut others = Vec::new();
    let mut parts = Vec::new();
    for file in files {
        let contents = (!file.mime.starts_with("image/") && file.mime != "application/pdf")
            .then(|| text_contents(&file))
            .flatten();
        let Some(contents) = contents else {
            others.push(file);
            continue;
        };
        let shown = file
            .path
            .as_ref()
            .map(|path| path.display().to_string())
            .or_else(|| file.name.clone())
            .unwrap_or_else(|| "pasted".into());
        parts.push(format!("<file path=\"{shown}\">\n{contents}\n</file>"));
    }
    let text = if parts.is_empty() {
        text.to_owned()
    } else {
        format!("{text}\n\n{}", parts.join("\n\n"))
    };
    (text, others)
}

fn text_contents(file: &PromptFile) -> Option<String> {
    let bytes = match (&file.data, &file.path) {
        (Some(data), _) => STANDARD.decode(data).ok()?,
        (None, Some(path)) => read_small(path)?,
        (None, None) => return None,
    };
    if bytes.contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn read_small(path: &PathBuf) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > TEXT_FILE_LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(TEXT_FILE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(id: &str, delivery: Delivery) -> Input {
        Input::new(id.into(), id.into(), Vec::new(), delivery)
    }

    #[test]
    fn preparing_a_queued_start_is_distinct_from_steering_in_the_inbox() {
        let mut wake = input("msg_wake", Delivery::Queue);
        wake.keep_for_next();
        wake.start_state = Some(StartState::Preparing);
        let listed = wake.listed("ses_bot");
        assert_eq!(listed["delivery"], "steer");
        assert_eq!(listed["preparing"], true);
        assert!(input("msg_steer", Delivery::Steer).listed("ses_bot")["preparing"].is_null());
    }

    #[test]
    fn after_a_turn_that_succeeded_steered_ones_go_first_then_the_rest() {
        let line = [input("a", Delivery::Queue), input("b", Delivery::Steer)];
        assert_eq!(next_in_line(&line, true, false, |_| false), Some(1));
        assert_eq!(next_in_line(&line[..1], true, false, |_| false), Some(0));
        // After a Stop or an error nothing goes unless asked.
        assert_eq!(next_in_line(&line, false, false, |_| false), None);
        assert_eq!(next_in_line(&line, false, true, |_| false), Some(1));
        assert_eq!(next_in_line(&line[..1], false, true, |_| false), None);
        // One being handed to the agent, or whose handoff is uncertain, waits.
        assert_eq!(next_in_line(&line, true, false, |id| id == "b"), Some(0));
        let mut doubtful = line.clone();
        doubtful[1].steer_receipt = Some(SavedReceipt {
            provider: "codex-cli".into(),
            receipt: ReceiptFields {
                thread: "t".into(),
                turn: "u".into(),
                message: "b".into(),
                holder: None,
            },
            order: None,
            under_way: false,
            taken: false,
            missed: false,
            unconfirmed: false,
        });
        assert_eq!(next_in_line(&doubtful, false, true, |_| false), None);
    }

    #[test]
    fn the_saved_shape_is_the_bridges_and_keeps_what_it_doesnt_know() {
        let saved = serde_json::json!({
            "id": "msg_1", "text": "hi", "files": [{"uri": "file:///tmp/a.png"}],
            "delivery": "queue", "metadata": {"kuvo": {"note": {"from": "Goal"}}},
            "steerReceipt": {"provider": "codex-cli",
                "receipt": {"thread": "t", "turn": "u", "message": "msg_1"}, "order": ["o", 3]},
            "adopt": {"providerID": "codex-cli", "id": "gpt"}, "held": true,
        });
        let input: Input = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(input.delivery, Delivery::Queue);
        assert!(input.held);
        assert_eq!(serde_json::to_value(&input).unwrap(), saved);
        let (kind, payload) = input.item();
        assert_eq!(kind, "user");
        assert_eq!(payload["metadata"]["kuvo"]["note"]["from"], "Goal");
    }

    #[test]
    fn an_attached_text_file_goes_in_the_words_and_a_picture_stays_a_file() {
        let folder = tempfile::tempdir().unwrap();
        let notes = folder.path().join("notes.txt");
        std::fs::write(&notes, "remember this").unwrap();
        let mut input = input("msg_files", Delivery::Steer);
        input.text = "look".into();
        input.files = vec![
            serde_json::json!({"uri": url::Url::from_file_path(&notes).unwrap().to_string()}),
            serde_json::json!({"uri": "data:image/png;base64,AAAA", "name": "shot.png"}),
            serde_json::json!({"uri": "data:text/plain,hello%20there", "name": "pasted.txt"}),
        ];
        let prompt = input.prompt();
        assert_eq!(
            prompt.text,
            format!(
                "look\n\n<file path=\"{}\">\nremember this\n</file>\n\n<file path=\"pasted.txt\">\nhello there\n</file>",
                notes.display()
            )
        );
        assert_eq!(prompt.files.len(), 1);
        assert_eq!(prompt.files[0].mime, "image/png");
        assert_eq!(prompt.files[0].data.as_deref(), Some("AAAA"));
    }

    // What's attached waits as a copy on disk. Its agent and its row get it as if its bytes had
    // waited in the message.
    #[test]
    fn a_file_kept_aside_reaches_its_agent_as_one_carried_in_the_message() {
        let folder = tempfile::tempdir().unwrap();
        let kept = |name: &str, mime: &str, bytes: &[u8]| {
            let path = folder.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            kuvo_store::message_files::inline_at(&path, mime, Some(name)).unwrap()
        };
        // (Longer than a text file named by its path may be to go in the words.)
        let notes = "remember ".repeat(30_000);
        let carried = |mime: &str, name: &str, bytes: &[u8]| serde_json::json!({"uri": format!("data:{mime};base64,{}", STANDARD.encode(bytes)), "name": name});
        let mut inline = input("msg_files", Delivery::Steer);
        inline.text = "look".into();
        let mut aside = inline.clone();
        inline.files = vec![carried("image/png", "shot.png", b"picture"), carried("text/plain", "notes.md", notes.as_bytes())];
        aside.files = vec![kept("shot.png", "image/png", b"picture"), kept("notes.md", "text/plain", notes.as_bytes())];
        let given = |input: &Input| {
            let prompt = input.prompt();
            (prompt.text, prompt.files.into_iter().map(|file| (file.name, file.mime, file.path, file.data)).collect::<Vec<_>>())
        };
        assert_eq!(given(&aside), given(&inline));
        let row = |input: &Input| input.row()["files"].clone();
        assert_eq!(row(&aside), row(&inline));
    }
}
