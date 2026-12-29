//! A conversation's messages, as its engine keeps them (`api/session/<id>/message`) or, for a
//! coding agent's session, its agents bridge (`kuvo/agents/api/session/<id>/message`), and how its
//! live events (`api/event`) change what's shown until the next read.
//!
//! The engine's transcript: a user message, each model step (an assistant message with its text,
//! thinking and tool calls), the engine's notes, commands you ran, switches of mode and model,
//! summaries, and the end of each turn (`idle`). A kind this client doesn't know is kept by its id,
//! type and time.

use std::collections::HashMap;
use std::sync::Arc;

use kuvo_wire::page::{checked, restore_tool};
use serde::Deserialize;
use serde_json::Value;

use crate::parts::Parts;
use crate::paths;

mod activity;
mod stretch;
pub use activity::{Activity, Line};
pub use stretch::{Found, Place, Reader, Way};

/// Where a conversation lives on its box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Where {
    /// The box's engine (`api/…`).
    Engine,
    /// The coding agents' bridge (`kuvo/agents/api/…`): Claude Code, Codex, Grok Build…
    Agents,
}

impl Where {
    /// The prefix its routes take.
    pub fn prefix(self) -> &'static str {
        match self {
            Where::Engine => "",
            Where::Agents => "kuvo/agents/",
        }
    }

    /// `api/session/<id>` there, then `rest`.
    pub fn session_route(self, session: &str, rest: &str) -> String {
        format!("{}api/session/{}{}", self.prefix(), paths::segment(session), rest)
    }

    /// Its event stream.
    pub fn events_route(self) -> String {
        format!("{}api/event", self.prefix())
    }
}

/// The setup's answer about which computer has a conversation.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Location {
    Here(Runtime),
    Peer { on: crate::sessions::OnComputer },
}

#[derive(Debug, Clone, Deserialize)]
pub struct Runtime {
    pub place: Where,
    #[serde(flatten)]
    pub run: Run,
}

/// Whether a turn is under way, and which: its id, where the box says it (`queue.stop.turn`), for
/// Stop to name the turn that was on screen.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Run {
    pub running: bool,
    #[serde(default)]
    pub turn: Option<String>,
    /// What the turn is doing, where its computer says it (an older one doesn't).
    #[serde(default, deserialize_with = "activity::or_none")]
    pub activity: Option<Activity>,
}

impl From<bool> for Run {
    fn from(running: bool) -> Run {
        Run { running, ..Run::default() }
    }
}

pub(crate) fn peer_route(computer: &str, session: &str, resource: &str) -> String {
    format!("kuvo/peer-session/{}/{}/{resource}", paths::segment(computer), paths::segment(session))
}

impl Location {
    pub(crate) fn read_route(&self, session: &str, local: String, resource: &str) -> String {
        match self {
            Self::Here(_) => local,
            Self::Peer { on } => peer_route(&on.id, session, resource),
        }
    }

    pub(crate) fn message_route(&self, session: &str, local: String) -> String {
        if let Self::Peer { on } = self
            && let Some((_, query)) = local.split_once('?')
        {
            return peer_route(&on.id, session, &format!("messages?{query}"));
        }
        local
    }
}

/// Words sent again in place of one of yours (`BoxClient::edit_resend`): the new message's `id`
/// (the same one asked again after an answer that was lost, with the same words) and its `text`.
/// Everything else the message went with (its files, comments, the agents it named) its box keeps.
#[derive(Debug, Clone, PartialEq)]
pub struct EditResend {
    pub id: String,
    pub text: String,
    /// Where what's pasted is in `text` now, all of it (UTF-8 byte offsets); none: nothing said, its
    /// box moving the old marks with their words (a message with none, and none pasted now).
    pub pasted: Option<Vec<crate::parts::Pasted>>,
}

/// When something happened, in ms since 1970.
#[derive(Debug, Clone, Copy, PartialEq, Default, Deserialize)]
pub struct Time {
    #[serde(default)]
    pub created: f64,
    #[serde(default)]
    pub completed: Option<f64>,
}

/// One entry of a conversation. The live reader, recent pages and drawn rows share
/// the same attachments and tool output. A delta writes only its own message.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    User(Arc<UserMessage>),
    /// One model step.
    Assistant(Arc<Step>),
    /// Words the engine or a plugin added for you, kept apart from your messages.
    Synthetic(Note),
    /// The engine's notices ("Instructions updated").
    System(Note),
    /// A command you ran yourself in the conversation's folder.
    Shell(ShellRun),
    /// The end of a turn, and how it went (`succeeded`, `failed`, `interrupted`), with what its
    /// box says of it when the page is read.
    Idle { id: String, time: Time, outcome: String, end: Option<TurnEnd> },
    /// Anything else (a switch of mode or model, a summary, a kind from a newer engine): kept by
    /// its id, type and time, with all it said.
    Other { id: String, kind: String, time: Time, raw: Value },
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct UserMessage {
    pub id: String,
    pub time: Time,
    #[serde(default)]
    pub text: String,
    /// Files sent with it, as the engine keeps them.
    #[serde(default)]
    pub files: std::sync::Arc<[Value]>,
    #[serde(default)]
    pub metadata: Option<Value>,
    /// The parts its box read of it, for one from before that keeps none (`kuvo/messages/parts`).
    #[serde(skip)]
    pub read_parts: Option<Parts>,
    /// Its box offers to edit it and send it again in its place (`canEdit`, worked out by the box
    /// on each read: `agents.edit-resend`). False where the box doesn't say.
    #[serde(default, rename = "canEdit")]
    pub can_edit: bool,
    /// Files reported on the page. Live events can precede the file details.
    pub attachments: Option<Vec<crate::attachments::Said>>,
}

impl UserMessage {
    /// The parts its box kept with it, if it kept any.
    pub fn kept_parts(&self) -> Option<Parts> {
        Parts::kept(self.metadata.as_ref())
    }

    /// Its parts, to draw it by: kept with it, else as its box read them, else (not read yet, or its
    /// box couldn't) its text as it is.
    pub fn parts(&self) -> Parts {
        self.kept_parts().or_else(|| self.read_parts.clone()).unwrap_or_else(|| Parts::words(self.text.clone()))
    }

    /// One of the box's own notes to the agent (`kuvo.note`), which has no parts to read.
    pub fn is_box_note(&self) -> bool {
        self.metadata.as_ref().and_then(|metadata| metadata.get("kuvo")?.get("note")).is_some()
    }

    /// What its sessions told a lead, for one of the box's notes that tells it (`kuvo.news`, as its
    /// box reads the note): each a message from that session.
    pub fn news(&self) -> Vec<News> {
        let Some(news) = self.metadata.as_ref().and_then(|metadata| metadata.get("kuvo")?.get("news")?.as_array().cloned()) else { return Vec::new() };
        news.into_iter().filter_map(|each| serde_json::from_value(each).ok()).collect()
    }

    /// The text of a note of its sessions' news its box couldn't read into `kuvo.news` (worded as a
    /// newer box words it): shown whole, rather than lost.
    pub fn unread_news(&self) -> Option<String> {
        let kuvo = self.metadata.as_ref()?.get("kuvo")?;
        let from = kuvo.get("note")?.get("from")?.as_str()?;
        (from == "Its sessions" && kuvo.get("news").is_none() && !self.text.trim().is_empty()).then(|| self.text.trim().to_owned())
    }

    /// The wake-up (or watch) it is, as its box marks it on the page (`kuvo.wake` with its `note`):
    /// its card's summary and the note it opens to.
    pub fn wake(&self) -> Option<Wake> {
        let wake = self.metadata.as_ref()?.get("kuvo")?.get("wake")?.clone();
        serde_json::from_value(wake).ok()
    }

    /// Your answer to a question (`kuvo.yourAnswer`): drawn as a message of yours.
    pub fn your_answer(&self) -> Option<YourAnswer> {
        let kept = self.metadata.as_ref()?.get("kuvo")?.get("yourAnswer")?.clone();
        serde_json::from_value(kept).ok()
    }

    /// Whether it's drawn as a card rather than as your words: another agent wrote it, it's the
    /// box's note of a lead's sessions' news, or it's a wake-up.
    pub fn is_letter(&self) -> bool {
        // (Its news is for apps that don't draw your answers as yours.)
        if self.your_answer().is_some() { return false; }
        !self.news().is_empty() || self.unread_news().is_some() || self.parts().mail.is_some() || self.wake().is_some() || self.group_result().is_some() || self.is_passed_on()
    }

    /// Not yours, says its box (`kuvo.person`), and nothing else of it says whose. One from before
    /// the mark isn't told apart here.
    pub fn is_passed_on(&self) -> bool {
        let Some(kuvo) = self.metadata.as_ref().and_then(|metadata| metadata.get("kuvo")) else { return false };
        kuvo["person"] == false && !self.is_box_note()
    }

    /// The group chat it gives this bot a turn in (`kuvo.groupTurn`).
    pub fn group_turn(&self) -> Option<GroupTurn> {
        group_turn(self.metadata.as_ref())
    }

    /// The group chat that has the result the person asked for here (`kuvo.groupResult`).
    pub fn group_result(&self) -> Option<GroupTurn> {
        let kuvo = self.metadata.as_ref()?.get("kuvo")?;
        let group_chat = serde_json::from_value(kuvo.pointer("/groupResult/groupChat")?.clone()).ok()?;
        Some(GroupTurn { group_chat, name: kuvo.pointer("/note/line").and_then(Value::as_str).unwrap_or("Group Chat").to_owned() })
    }

    /// Your answer to what a group chat's turn asked: a part of that turn.
    pub fn answers_group(&self) -> bool {
        let Some(kuvo) = self.metadata.as_ref().and_then(|metadata| metadata.get("kuvo")) else { return false };
        kuvo["groupCard"].is_string() || kuvo["questionAnswer"]["turn"].is_string()
    }
}

/// A group chat a bot's turn is for, and its name then.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupTurn {
    pub group_chat: crate::group_chats::Reference,
    #[serde(default)]
    pub name: String,
}

fn group_turn(metadata: Option<&Value>) -> Option<GroupTurn> {
    serde_json::from_value(metadata?.get("kuvo")?.get("groupTurn")?.clone()).ok()
}

/// What you answered a question, as its box words it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct YourAnswer {
    /// What was asked.
    pub title: String,
    /// What you said.
    pub words: String,
    /// The question again, to answer differently: none where it can't be changed (any more).
    #[serde(default)]
    pub change: Option<Box<crate::asks::Question>>,
}

/// A line where an agent asked something you've answered since: `answer` is that message.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AskedHere {
    pub line: String,
    pub answer: String,
}

/// A wake-up's message, as its box marks it: what its card shows, and the whole note.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Wake {
    pub summary: String,
    pub note: String,
}

/// One of a lead's sessions telling it what it did: which session (its address, "" where it isn't
/// known), what happened in a word or two ("finished", "asks"), and what it said. A group chat's
/// new lines in a bot's conversation are one too, `group` naming the chat (its id; none from an
/// older card the box couldn't name it on).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct News {
    #[serde(default)]
    pub session: String,
    pub title: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub said: String,
    #[serde(default)]
    pub group: Option<String>,
}

/// Ways to continue on the computer that ran the turn.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "id", rename_all = "camelCase")]
pub enum StopAction {
    OpenAccounts { label: String },
    SignInAgain { label: String, account: String, name: String, side: String },
    UseModel { label: String, model: crate::typed::ModelRef },
    /// `account`'s agent back on its normal version.
    GoBack { label: String, account: String },
}

/// A turn's end, as its box words it (#5615): its line (none where it shows nothing) and its tone
/// (`danger`, `quiet`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnEnd {
    pub actions: Vec<StopAction>,
    /// What else to know about it, where it offers something.
    pub detail: Option<String>,
    pub line: Option<String>,
    pub tone: Option<String>,
    /// Ended at its agent's usage limit, as its box marks it (`kuvo.limit`, #5631); none otherwise.
    pub limit: Option<LimitEnd>,
}

/// A turn that ended at its agent's usage limit: whose limit (`plan`, or one `model`'s), its reset
/// where the agent said it, and whether it's a try that ended there again (`again`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitEnd {
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub resets_at: Option<u64>,
    #[serde(default)]
    pub again: bool,
    /// Its words, absent on a retry, including its
    /// title, the account, what it says once it went on (`past`), and whether it's the newest,
    /// which says what its conversation's queue says while it's held (`live`).
    #[serde(default)]
    pub said: Option<LimitEndSaid>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LimitEndSaid {
    pub title: String,
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub past: Option<String>,
    #[serde(default)]
    pub live: bool,
}

/// How a step that stopped with an error says so, in its box's words (`kuvo.stopped`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Stopped {
    pub title: String,
    pub line: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Step {
    pub id: String,
    pub time: Time,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub model: Option<Value>,
    #[serde(default)]
    pub content: Vec<Content>,
    #[serde(default)]
    pub finish: Option<String>,
    #[serde(default)]
    pub error: Option<Value>,
    /// Kuvo's marks on it, as its box keeps them (`kuvo.posted`).
    #[serde(default)]
    pub metadata: Option<Value>,
}

impl Step {
    /// What it asked that's answered further down (`kuvo.asked`).
    pub fn asked(&self) -> Vec<AskedHere> {
        let asked = self.metadata.as_ref().and_then(|metadata| metadata.get("kuvo")?.get("asked")).cloned();
        asked.and_then(|asked| serde_json::from_value(asked).ok()).unwrap_or_default()
    }

    /// The group chat its words were posted to, as its box marked them (`kuvo.posted`): a bot's
    /// answer to one of its groups. None for any other step, and from a box that marks none.
    pub fn posted(&self) -> Option<Posted> {
        let posted = self.metadata.as_ref()?.get("kuvo")?.get("posted")?.clone();
        serde_json::from_value(posted).ok()
    }

    /// How it stopped with an error, as its box words it (`kuvo.stopped`).
    pub fn stopped(&self) -> Option<Stopped> {
        let stopped = self.metadata.as_ref()?.get("kuvo")?.get("stopped")?.clone();
        serde_json::from_value(stopped).ok()
    }

    /// Its parts whose words only say its agent reached its usage limit (`kuvo.limitWords`, #5631):
    /// the limit's state says them instead.
    pub fn limit_words(&self) -> Vec<usize> {
        self.metadata.as_ref().and_then(|metadata| metadata.get("kuvo")?.get("limitWords")).and_then(|parts| serde_json::from_value(parts.clone()).ok()).unwrap_or_default()
    }

    /// The group chat whose turn a page begins in the middle of with it, as its box says
    /// (`kuvo.groupTurn`).
    pub fn group_turn(&self) -> Option<GroupTurn> {
        group_turn(self.metadata.as_ref())
    }

}

/// The group chat a bot's words were posted to: its id, and its name then.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Posted {
    pub group: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Note {
    pub id: String,
    pub time: Time,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ShellOutput {
    pub output: String,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ShellRun {
    pub id: String,
    pub time: Time,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub exit: Option<i64>,
    #[serde(default)]
    pub output: Option<ShellOutput>,
}

/// One block of a step's output.
#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    Text(String),
    /// Thinking, with whether it's done.
    Reasoning { text: String, done: bool },
    /// A tool call: its name and state as the engine says (`state.status`: `streaming`, `running`,
    /// `completed`, `failed`). `title` and `doing`: what it did and does, in plain words, as its box
    /// says them for a tool that isn't the engine's own. The next page read can add a failed
    /// step's `failure`, a session it started or answered, a send's result or reply, or the
    /// scheduled time of a wake-up. See "Tool steps" in PROTOCOL.md.
    Tool { id: String, name: String, state: Value, integration: Option<String>, title: Option<String>, doing: Option<String>, failure: Option<Failure>, started: Option<StartedSession>, answered: Option<StartedSession>, sent: Option<SendResult>, reply: Option<SendReply>, wake_at: Option<i64>, cancel_summary: Option<String>, queue_number: Option<u64>, you_answered: Option<String>, not_done: Option<String>, changed: Vec<crate::asks::ProposalRecord> },
    Other { kind: String, raw: Value },
}

/// What a step changed at once, a line each. A box from before says one, by itself.
fn changed_lines(told: Option<&Value>) -> Vec<crate::asks::ProposalRecord> {
    let one = |line: &Value| serde_json::from_value(line.clone()).ok();
    match told {
        Some(Value::Array(lines)) => lines.iter().filter_map(one).collect(),
        Some(line) => one(line).into_iter().collect(),
        None => Vec::new(),
    }
}

/// How a message an agent sent (`send_message`) went, as its box says it (PROTOCOL.md, "Tool
/// steps"): what came of it, who it was for (from the call, even where nothing was sent), and the
/// box's words for it. Never the tool's own reply, which is the agent's.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SendResult {
    pub outcome: SendOutcome,
    pub target: String,
    pub words: String,
    /// Sent, but its delivery couldn't be confirmed: its words are said under the message.
    #[serde(default)]
    pub unconfirmed: bool,
}

/// The answer a message waited for, from a release when `send_message` could wait (PROTOCOL.md,
/// "Tool steps"): who answered, and what they wrote.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SendReply {
    pub from: String,
    pub text: String,
}

/// What came of a message sent: `refused`, nothing was sent (the call was wrong); `sent`,
/// accepted (its words say where delivery couldn't be confirmed); `failed`, sent and not
/// delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SendOutcome {
    Refused,
    Sent,
    Failed,
}

/// The session a `start_session` step made (or an `answer_ask` step answered), as its box names it
/// on the step: its address, its title then, and the computer it was started on (or answered on).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct StartedSession {
    pub session: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub computer: Option<StartedComputer>,
    /// What was answered, in its box's words, where the call gave it as JSON.
    #[serde(default)]
    pub answer: Option<AnswerWords>,
}

/// An answer to one or several questions: in one line, and whole, each question with its answer.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AnswerWords {
    pub line: String,
    pub words: String,
}

/// The computer a session was started on: its key (`here` on an unpaired computer) and its name.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct StartedComputer {
    pub id: String,
    #[serde(default)]
    pub name: String,
}

/// A failed tool step as its box words it: `line`, one short line for its row ("Ran 1 command ·
/// blocked"), `reason`, the word after its dot, and `error`, all it said, for when it's opened.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Failure {
    pub line: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub error: String,
}

impl Content {
    fn is_text(&self) -> bool {
        matches!(self, Content::Text(_))
    }
    fn is_reasoning(&self) -> bool {
        matches!(self, Content::Reasoning { .. })
    }
}

impl<'de> Deserialize<'de> for Content {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Value::deserialize(deserializer)?;
        let kind = raw.get("type").and_then(Value::as_str).unwrap_or("").to_owned();
        let text = || raw.get("text").and_then(Value::as_str).unwrap_or("").to_owned();
        Ok(match kind.as_str() {
            "text" => Content::Text(text()),
            "reasoning" => Content::Reasoning { text: text(), done: raw.pointer("/time/completed").is_some_and(|done| !done.is_null()) },
            "tool" => Content::Tool {
                id: raw.get("id").and_then(Value::as_str).unwrap_or("").to_owned(),
                name: tool_name(raw.get("name").and_then(Value::as_str).unwrap_or("")).to_owned(),
                state: raw.get("state").cloned().unwrap_or(Value::Null),
                integration: raw.get("integration").and_then(Value::as_str).filter(|id| !id.is_empty()).map(str::to_owned),
                title: raw.get("title").and_then(Value::as_str).filter(|title| !title.trim().is_empty()).map(str::to_owned),
                doing: raw.get("doing").and_then(Value::as_str).filter(|doing| !doing.trim().is_empty()).map(str::to_owned),
                failure: raw.get("failure").cloned().and_then(|failure| serde_json::from_value::<Failure>(failure).ok()).filter(|failure| !failure.line.trim().is_empty()),
                started: named_session(&raw, "startedSession"),
                answered: named_session(&raw, "answeredSession"),
                sent: raw.get("sendResult").cloned().and_then(|sent| serde_json::from_value::<SendResult>(sent).ok()),
                reply: raw.get("sendReply").cloned().and_then(|reply| serde_json::from_value::<SendReply>(reply).ok()).filter(|reply| !reply.text.trim().is_empty()),
                wake_at: raw.get("wakeAt").and_then(Value::as_i64).filter(|at| *at > 0),
                cancel_summary: raw.get("cancelSummary").and_then(Value::as_str).map(str::to_owned),
                you_answered: raw.get("youAnswered").and_then(Value::as_str).map(str::to_owned),
                not_done: raw.get("notDone").and_then(Value::as_str).map(str::to_owned),
                changed: changed_lines(raw.get("changed")),
                queue_number: raw.get("queueNumber").and_then(Value::as_u64)
                    .or_else(|| {
                        (matches!(raw["name"].as_str(), Some("kuvo-browser_queue_add" | "kuvo_queue_add" | "queue_add"))
                            && raw["state"]["status"] == "completed")
                            .then(|| raw.pointer("/state/metadata/number").and_then(Value::as_u64))
                            .flatten()
                    }),
            },
            _ => Content::Other { kind, raw },
        })
    }
}

/// A session a step names (`startedSession`, `answeredSession`), where it names one.
fn named_session(raw: &Value, field: &str) -> Option<StartedSession> {
    raw.get(field).cloned().and_then(|named| serde_json::from_value::<StartedSession>(named).ok()).filter(|named| !named.session.is_empty())
}

fn tool_name(name: &str) -> &str {
    // `bash` in a conversation recorded before the engine named it `shell`.
    if name == "bash" { "shell" } else { name }
}

impl<'de> Deserialize<'de> for Message {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;
        let raw = Value::deserialize(deserializer)?;
        let kind = raw.get("type").and_then(Value::as_str).ok_or_else(|| D::Error::missing_field("type"))?.to_owned();
        let parse = |raw: Value| -> Result<Message, D::Error> {
            Ok(match kind.as_str() {
                "user" => Message::User(Arc::new(serde_json::from_value(raw).map_err(D::Error::custom)?)),
                "assistant" => Message::Assistant(Arc::new(serde_json::from_value(raw).map_err(D::Error::custom)?)),
                "synthetic" => Message::Synthetic(serde_json::from_value(raw).map_err(D::Error::custom)?),
                "system" => Message::System(serde_json::from_value(raw).map_err(D::Error::custom)?),
                "shell" => Message::Shell(serde_json::from_value(raw).map_err(D::Error::custom)?),
                "idle" => Message::Idle {
                    id: raw.get("id").and_then(Value::as_str).unwrap_or("").to_owned(),
                    time: serde_json::from_value(raw.get("time").cloned().unwrap_or(Value::Null)).unwrap_or_default(),
                    outcome: raw.get("outcome").and_then(Value::as_str).unwrap_or("").to_owned(),
                    // (A box that words it says `line` always: `null` where it shows nothing.)
                    end: raw.get("line").map(|line| TurnEnd {
                        actions: raw.pointer("/metadata/kuvo/stop/actions").and_then(Value::as_array)
                            .into_iter().flatten().filter_map(|a| serde_json::from_value(a.clone()).ok()).collect(),
                        detail: raw.pointer("/metadata/kuvo/stop/detail").and_then(Value::as_str).map(str::to_owned),
                        line: line.as_str().filter(|line| !line.trim().is_empty()).map(str::to_owned),
                        tone: raw.get("tone").and_then(Value::as_str).map(str::to_owned),
                        limit: raw.pointer("/metadata/kuvo/limit").and_then(|limit| serde_json::from_value(limit.clone()).ok()),
                    }),
                },
                _ => Message::Other {
                    id: raw.get("id").and_then(Value::as_str).unwrap_or("").to_owned(),
                    kind: kind.clone(),
                    time: serde_json::from_value(raw.get("time").cloned().unwrap_or(Value::Null)).unwrap_or_default(),
                    raw,
                },
            })
        };
        parse(raw)
    }
}

impl Message {
    /// The card it's the record of, as it was answered, or left unanswered (`kuvo.proposal`).
    pub fn proposal(&self) -> Option<crate::asks::ProposalRecord> {
        let metadata = match self {
            Message::User(user) => user.metadata.as_ref(),
            Message::Synthetic(note) => note.metadata.as_ref(),
            _ => None,
        };
        serde_json::from_value(metadata?.get("kuvo")?.get("proposal")?.clone()).ok()
    }

    pub fn id(&self) -> &str {
        match self {
            Message::User(m) => &m.id,
            Message::Assistant(m) => &m.id,
            Message::Synthetic(m) | Message::System(m) => &m.id,
            Message::Shell(m) => &m.id,
            Message::Idle { id, .. } | Message::Other { id, .. } => id,
        }
    }

    pub fn created(&self) -> f64 {
        match self {
            Message::User(message) => message.time.created,
            Message::Assistant(message) => message.time.created,
            Message::Synthetic(note) | Message::System(note) => note.time.created,
            Message::Shell(run) => run.time.created,
            Message::Idle { time, .. } | Message::Other { time, .. } => time.created,
        }
    }
}

/// A page of messages as the engine answers it: `{data, cursor}`. Read through the client's own
/// box while the conversation's computer isn't answering, it's that box's last copy, with `away`.
#[derive(Debug, Clone, Deserialize)]
pub struct Page {
    pub data: Vec<Message>,
    #[serde(default)]
    pub cursor: Option<Cursor>,
    #[serde(default)]
    pub away: Option<Away>,
    /// The nearest box's wake attempt, independently of the cached transcript's reach.
    #[serde(default)]
    pub wake: Option<RentalWake>,
    /// Its project being put on the computer it runs on, as its nearest box says it (`projects.place`).
    #[serde(default)]
    pub project: Option<crate::project_place::Project>,
    /// Its project's files coming home, and what came (`moves.projects`).
    #[serde(default)]
    pub landing: Option<crate::project_place::Landing>,
    /// Where the words asked for are, on a page that answers only that.
    #[serde(default)]
    pub found: Option<Found>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RentalWake {
    /// `starting`, `delayed` or `retry`.
    pub state: String,
    pub message: String,
    /// Try Again's label, once it's given up on.
    #[serde(default)]
    pub retry: Option<String>,
}

/// The conversation's computer isn't answering: what's shown is the last copy the client's own box
/// carried of it (PROTOCOL.md, "Opening a conversation through another box").
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Away {
    pub computer: AwayComputer,
    /// When it was last heard from (ms), once it's been away a while.
    #[serde(default, rename = "lastSeen")]
    pub last_seen: Option<f64>,
    /// It's only switching to a new release.
    #[serde(default)]
    pub updating: bool,
    /// While it switches: when it should be back (ms), as long as its last switch took, where its
    /// box has seen one.
    #[serde(default, rename = "backAt")]
    pub back_at: Option<f64>,
    /// It's a rented computer stopped while idle: on standby, not away (it wakes when used).
    #[serde(default)]
    pub standby: bool,
    /// Nothing of the conversation is kept here: only its computer has it.
    #[serde(default)]
    pub missing: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct AwayComputer {
    pub id: String,
    pub name: String,
}

/// Where a page leads.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Cursor {
    #[serde(default)]
    pub previous: Option<String>,
    #[serde(default)]
    pub next: Option<String>,
    /// The way on from the newest of a page read round a message, while there may be some.
    #[serde(default)]
    pub later: Option<String>,
    /// There's more before the page, though it isn't full: its box left some of it out (a bot's
    /// quiet work).
    #[serde(default)]
    pub more: bool,
}

impl Page {
    /// The way back to the messages before it, where there may be more: it was full, or its box
    /// says so. (OpenCode gives one on every page.)
    pub fn earlier(&self, limit: usize) -> Option<String> {
        let cursor = self.cursor.as_ref()?;
        (cursor.more || self.data.len() >= limit).then(|| cursor.next.clone().or_else(|| cursor.previous.clone())).flatten()
    }
}

/// A box that opens a conversation in one answer (`kuvo/sessions/<id>/open`).
pub const OPEN: &str = "sessions.open";

/// Open a page of the session with its project and any landing at home.
pub(crate) fn open_route(session: &str, limit: usize, had: Option<&kuvo_wire::page::Page>) -> String {
    // (Which page it has, so only what changed since is sent; a box from before sends it whole.)
    let since = had.map_or("", |had| &had.name);
    format!("kuvo/sessions/{}/open?limit={limit}&since={since}&takes=1", paths::segment(session))
}

/// A conversation opened in one answer (`kuvo/sessions/<id>/open`): where it is, its newest page
/// (or, while its computer is away, the last copy its nearest box kept, with `away`), whether it
/// runs, and the parts of your messages on it, as its box read them.
#[derive(Debug, Clone, Deserialize)]
pub struct Opened {
    #[serde(flatten)]
    pub page: Page,
    #[serde(default)]
    place: Option<Where>,
    #[serde(default)]
    running: Option<bool>,
    #[serde(default)]
    turn: Option<String>,
    #[serde(default, deserialize_with = "activity::or_none")]
    activity: Option<Activity>,
    #[serde(default)]
    on: Option<crate::sessions::OnComputer>,
    #[serde(default)]
    parts: Vec<OpenedParts>,
    /// The running turn’s label.
    #[serde(rename = "workingTitle")]
    pub working_title: String,
    /// Its page as its box sent it, to name when it's read again.
    #[serde(skip)]
    pub(crate) read: Option<kuvo_wire::page::Page>,
}

#[derive(Debug, Clone, Deserialize)]
struct OpenedParts {
    id: String,
    text: String,
    parts: Parts,
}

impl Opened {
    /// Where it is and the runtime it's in there, while its computer answers.
    pub fn found(&self) -> Option<(Location, Where)> {
        let place = self.place.filter(|_| self.page.away.is_none())?;
        let location = match &self.on {
            Some(on) => Location::Peer { on: on.clone() },
            None => Location::Here(Runtime { place, run: self.run().unwrap_or_default() }),
        };
        Some((location, place))
    }

    /// Whether it's where a follow reads it (`location`, in runtime `place`): it moved, if not.
    pub(crate) fn is_at(&self, location: &Location, place: Where) -> bool {
        match (location, &self.on) {
            (Location::Here(_), None) => self.place == Some(place),
            (Location::Peer { on: there }, Some(on)) => on.id == there.id && (self.page.away.is_some() || self.place == Some(place)),
            _ => false,
        }
    }

    /// Whether it runs, while its computer answers.
    pub fn running(&self) -> Option<bool> {
        self.running
    }

    /// Whether it runs and in which turn, while its computer answers.
    pub fn run(&self) -> Option<Run> {
        self.running.map(|running| Run { running, turn: self.turn.clone().filter(|_| running), activity: self.activity.clone().filter(|_| running) })
    }

    /// The parts its box read, by message id and the text they're of.
    pub(crate) fn take_parts(&mut self) -> Vec<((String, String), Parts)> {
        std::mem::take(&mut self.parts).into_iter().map(|read| ((read.id, read.text), read.parts)).collect()
    }
}

/// The newest `limit` messages' route, newest first (a client shows them reversed).
pub fn newest_route(place: Where, session: &str, limit: usize) -> String {
    place.session_route(session, &format!("/message?limit={limit}&order=desc"))
}

/// The `limit` messages before `cursor` (a page's [`Page::earlier`]).
pub fn earlier_route(place: Where, session: &str, cursor: &str, limit: usize) -> String {
    place.session_route(session, &format!("/message?limit={limit}&cursor={}", paths::query_value(cursor)))
}

/// A conversation as a client shows it: its messages, oldest first, and whether a run is under way.
#[derive(Debug, Clone, PartialEq)]
pub struct Conversation {
    pub session: String,
    pub place: Where,
    /// Oldest first: the newest read, and any earlier pages read before them.
    pub messages: Vec<Message>,
    pub running: bool,
    /// The turn under way, where the box says which: what Stop names.
    pub turn: Option<String>,
    /// What its row says while a turn runs, as its box words it (`workingTitle` where it's
    /// opened in one answer, #5615): none from a box that doesn't.
    pub working_title: Option<String>,
    /// What the turn under way is doing, as its computer says it: none from an older one.
    pub activity: Option<Activity>,
    /// Whether the turn under way is one a bot is at by itself, as its computer says it: none
    /// where it hasn't said (an older one never does). One that's yours stays yours to its end.
    unasked: Option<bool>,
    /// Why it is at it, in its computer's words: said once, as the turn starts or is read.
    why: Option<String>,
    /// Whether the last turn ended well, as its computer said when it did: none while one is under way,
    /// and where that wasn't heard.
    succeeded: Option<bool>,
    /// The way back to messages before these, while there may be some.
    pub earlier: Option<String>,
    /// The way on to messages after these, where they aren't the newest (a stretch further back).
    pub later: Option<String>,
    /// Local order of the newest page request. Streamed and earlier rows
    /// retain it so neither can confirm a later queue change.
    pub page_read: Option<kuvo_protocol::waiting::Reading>,
    /// Live delivery receipts for inputs folded into a different transcript
    /// row. Keep them only for as long as that row is in the conversation.
    folded_inputs: HashMap<String, String>,
    /// The last page shown here, still awaiting a complete newest read.
    pub cached: bool,
    /// Its computer isn't answering: these are its last copy, as the client's own box kept it.
    pub away: Option<Away>,
    pub wake: Option<RentalWake>,
    /// Its project being put on the computer it runs on (none: it wasn't put there).
    pub project: Option<crate::project_place::Project>,
    /// What came home with it, or is on its way into its folder (none: nothing did).
    pub landing: Option<crate::project_place::Landing>,
    /// Whether an earlier page has been read (the way back is then its own, not the newest's).
    paged: bool,
    /// How many times the box's accounts, models, or settings (or this
    /// conversation's model) were heard to change: a client reads the conversation's model again
    /// as it goes up (PROTOCOL.md, "A session's model").
    pub models_changed: u64,
    /// Each message's revision, by id: it goes up as the message changes, so a client redraws only
    /// what did ([`Conversation::revision`]).
    revisions: HashMap<String, u64>,
    revision: u64,
}

/// The parts boxes read of messages from before (`kuvo/messages/parts`), by id, with the text each
/// was read from: asked once for each message, and put on it each time it's read again.
#[derive(Debug, Default)]
pub struct ReadParts(HashMap<String, (String, Parts)>);

impl ReadParts {
    /// While opening a saved page, keep only parts that still belong to that page.
    pub(crate) fn retain_for(&mut self, messages: &[Message]) {
        self.0.retain(|id, (text, _)| messages.iter().any(|message| {
            matches!(message, Message::User(user) if user.id == *id && user.text == *text && !user.is_box_note() && user.kept_parts().is_none())
        }));
    }

    /// Of `messages`, yours and other agents' whose parts are still to be read from their box (none
    /// kept with them, none read yet, not the box's own notes): their ids and texts. One that ran one
    /// of the engine's commands is among them: its box keeps it as typed, by its id.
    pub fn unread(&self, messages: &[Message]) -> Vec<(String, String)> {
        messages
            .iter()
            .filter_map(|message| match message {
                Message::User(user) if !user.is_box_note() && user.kept_parts().is_none() && self.0.get(&user.id).is_none_or(|(text, _)| *text != user.text) => {
                    Some((user.id.clone(), user.text.clone()))
                }
                _ => None,
            })
            .collect()
    }

    /// What a box read, kept by id.
    pub fn take(&mut self, read: Vec<((String, String), Parts)>) {
        if self.0.len() > 20_000 {
            self.0.clear();
        }
        for ((id, text), parts) in read {
            self.0.insert(id, (text, parts));
        }
    }

    /// Puts what was read on each of `messages` it's for.
    pub fn apply(&self, messages: &mut [Message]) {
        for message in messages {
            if let Message::User(user) = message
                && user.read_parts.is_none()
                && let Some((text, parts)) = self.0.get(&user.id)
                && *text == user.text
            {
                Arc::make_mut(user).read_parts = Some(parts.clone());
            }
        }
    }
}

/// The events that say the box's accounts, models, or settings changed
/// (PROTOCOL.md, "A session's model").
pub use kuvo_protocol::events::MODELS_CHANGED;

/// What an event asks of what's shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applied {
    /// Not this conversation's, or nothing to change.
    Nothing,
    /// Shown now (streamed words, a step begun or ended).
    Changed,
    /// Its messages are to be read again (a tool's call or end, a message delivered, a turn's end).
    ReadAgain,
    /// Shown now, with a read for the box's complete message and tool labels.
    ChangedAndReadAgain,
}

impl Conversation {
    pub fn new(session: impl Into<String>, place: Where) -> Conversation {
        Conversation {
            session: session.into(),
            place,
            messages: Vec::new(),
            running: false,
            turn: None,
            working_title: None,
            activity: None,
            unasked: None,
            why: None,
            succeeded: None,
            earlier: None,
            later: None,
            away: None,
            wake: None,
            project: None,
            landing: None,
            cached: false,
            page_read: None,
            paged: false,
            models_changed: 0,
            revisions: HashMap::new(),
            folded_inputs: HashMap::new(),
            revision: 0,
        }
    }

    /// Other waiting IDs accounted for by the rows on this page. Gathered
    /// messages carry their own aliases even when we missed the live event.
    pub fn delivery_aliases(&self) -> impl Iterator<Item = &str> {
        let gathered = self.messages.iter().filter_map(|message| {
            let metadata = match message {
                Message::User(user) => user.metadata.as_ref(),
                Message::Synthetic(note) => note.metadata.as_ref(),
                _ => None,
            }?;
            metadata.pointer("/kuvo/routineAliases")?.as_array()
        });
        gathered.flatten().filter_map(Value::as_str).chain(self.folded_inputs.keys().map(String::as_str))
    }

    fn retain_receipts(&mut self) {
        self.folded_inputs.retain(|_, row| self.messages.iter().any(|message| message.id() == row));
    }

    /// Message `id`'s revision: the same while it's unchanged, higher once it's changed.
    pub fn revision(&self, id: &str) -> u64 {
        self.revisions.get(id).copied().unwrap_or(0)
    }

    fn changed(&mut self, id: &str) {
        self.revision += 1;
        self.revisions.insert(id.to_owned(), self.revision);
    }

    /// The parts read of messages from before, put on those they're for (each one changed marked).
    pub fn take_parts(&mut self, parts: &ReadParts) {
        let before: Vec<bool> = self.messages.iter().map(|message| matches!(message, Message::User(user) if user.read_parts.is_some())).collect();
        parts.apply(&mut self.messages);
        let now: Vec<String> = self
            .messages
            .iter()
            .zip(before)
            .filter_map(|(message, had)| match message {
                Message::User(user) if !had && user.read_parts.is_some() => Some(user.id.clone()),
                _ => None,
            })
            .collect();
        for id in now {
            self.changed(&id);
        }
    }

    /// An earlier page's messages (newest first, as the engine answers), put ahead of those shown;
    /// `earlier`, the way back from it.
    pub fn take_earlier(&mut self, mut newest_first: Vec<Message>, earlier: Option<String>) {
        newest_first.reverse();
        newest_first.retain(|message| !self.messages.iter().any(|shown| shown.id() == message.id()));
        for message in &newest_first {
            let id = message.id().to_owned();
            self.changed(&id);
        }
        // Nothing new, and no further back: there's nothing before.
        self.earlier = earlier.filter(|next| !newest_first.is_empty() || self.earlier.as_ref() != Some(next));
        self.paged = true;
        newest_first.append(&mut self.messages);
        self.messages = newest_first;
    }

    /// One of the engine's events (`{id, type, data}`) applied: the words a step streams, as they
    /// come; anything else this conversation's is left to a read.
    pub fn apply(&mut self, event: &Value) -> Applied {
        let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
        // The box's accounts, models, or settings changed: the conversation's
        // model is to be read again.
        if MODELS_CHANGED.contains(&kind) {
            self.models_changed += 1;
            return Applied::Changed;
        }
        let applied = self.apply_own(kind, event);
        if applied != Applied::Nothing
            && let Some(step) = event.pointer("/data/assistantMessageID").and_then(Value::as_str).filter(|step| !step.is_empty())
        {
            let step = step.to_owned();
            if applied == Applied::Changed
                && let Some(groups) = event.pointer("/data/stepGroups").filter(|v| v.is_array())
                && let Some(row) = self.step(&step)
                && let Some(metadata) = row.metadata.get_or_insert_with(|| serde_json::json!({})).as_object_mut()
                && let Some(kuvo) = metadata.entry("kuvo").or_insert_with(|| serde_json::json!({})).as_object_mut()
            {
                kuvo.insert("stepGroups".into(), groups.clone());
            }
            self.changed(&step);
        }
        applied
    }

    fn apply_own(&mut self, kind: &str, event: &Value) -> Applied {
        let data = event.get("data").cloned().unwrap_or(Value::Null);
        if data.get("sessionID").and_then(Value::as_str) != Some(self.session.as_str()) {
            return Applied::Nothing;
        }
        let step = data.get("assistantMessageID").and_then(Value::as_str).unwrap_or("").to_owned();
        let ordinal = data.get("ordinal").and_then(Value::as_u64).map(|n| n as usize);
        match kind {
            "session.execution.started" => {
                self.running = true;
                self.turn = data.get("turn").and_then(Value::as_str).map(str::to_owned);
                self.activity = None;
                self.unasked = data["unasked"].as_bool();
                self.why = data["why"].as_str().map(str::to_owned);
                self.succeeded = None;
                Applied::Changed
            }
            "session.idle" if self.running => {
                self.running = false;
                self.turn = None;
                self.activity = None;
                Applied::ChangedAndReadAgain
            }
            "session.execution.succeeded" | "session.execution.failed" | "session.execution.interrupted" => {
                self.succeeded = Some(kind == "session.execution.succeeded");
                self.running = false;
                self.turn = None;
                self.activity = None;
                Applied::ChangedAndReadAgain
            }
            "session.activity.updated" if self.running => {
                let said = serde_json::from_value(data["activity"].clone()).ok();
                if self.take_activity(said) { Applied::Changed } else { Applied::Nothing }
            }
            // Transcript events can be replayed on top of a newer runtime read. Only the
            // box's execution events and runtime reads say whether the turn runs.
            "session.step.started" => {
                if self.step(&step).is_none() && !step.is_empty() {
                    let created = data.get("started").and_then(Value::as_f64).unwrap_or(0.0);
                    self.messages.push(Message::Assistant(Arc::new(Step {
                        id: step,
                        time: Time { created, completed: None },
                        agent: data.get("agent").and_then(Value::as_str).map(str::to_owned),
                        model: data.get("model").cloned(),
                        content: Vec::new(),
                        finish: None,
                        error: None,
                        metadata: None,
                    })));
                }
                Applied::Changed
            }
            "session.text.started" | "session.reasoning.started" => {
                let text = kind == "session.text.started";
                match self.step(&step) {
                    Some(found) => {
                        let count = found.content.iter().filter(|c| if text { c.is_text() } else { c.is_reasoning() }).count();
                        if ordinal.is_none_or(|ordinal| ordinal >= count) {
                            found.content.push(if text { Content::Text(String::new()) } else { Content::Reasoning { text: String::new(), done: false } });
                        }
                        Applied::Changed
                    }
                    None => Applied::ReadAgain,
                }
            }
            "session.text.delta" | "session.reasoning.delta" => {
                let text = kind == "session.text.delta";
                let delta = data.get("delta").and_then(Value::as_str).unwrap_or("");
                let at = data.get("at").and_then(Value::as_u64).map(|at| at as usize);
                match self.block(&step, ordinal, text) {
                    Some(Content::Text(words)) | Some(Content::Reasoning { text: words, done: false }) => match new_part(delta, at, words) {
                        Some(new) => {
                            words.push_str(&new);
                            Applied::Changed
                        }
                        None => Applied::Nothing,
                    },
                    // Its start was missed: its end brings the words whole.
                    _ => Applied::Nothing,
                }
            }
            "session.text.ended" | "session.reasoning.ended" => {
                let text = kind == "session.text.ended";
                if let Some(mark) = data.get("textCheck") {
                    let Some(block) = self.block(&step, ordinal, text) else { return Applied::ReadAgain };
                    let words = match block {
                        Content::Text(words) | Content::Reasoning { text: words, .. } => words,
                        _ => return Applied::ReadAgain,
                    };
                    if !checked(&Value::String(words.clone()), mark) {
                        return Applied::ReadAgain;
                    }
                    if let Content::Reasoning { done, .. } = block {
                        *done = true;
                    }
                    return Applied::Changed;
                }
                let whole = data.get("text").and_then(Value::as_str).unwrap_or("").to_owned();
                let ended = if text { Content::Text(whole) } else { Content::Reasoning { text: whole, done: true } };
                if let Some(block) = self.block(&step, ordinal, text) {
                    *block = ended;
                    return Applied::Changed;
                }
                // Its start was missed: the words show now, and the step's read puts them in place.
                match self.step(&step) {
                    Some(found) => {
                        found.content.push(ended);
                        Applied::Changed
                    }
                    None => Applied::ReadAgain,
                }
            }
            "session.step.ended" | "session.step.failed" => {
                if let Some(found) = self.step(&step) {
                    found.time.completed = Some(event.get("created").and_then(Value::as_f64).unwrap_or(found.time.created));
                    found.finish = data.get("finish").and_then(Value::as_str).map(str::to_owned).or(found.finish.take());
                    found.error = data.get("error").cloned().filter(|error| !error.is_null());
                    if data["marked"] == true {
                        return Applied::Changed;
                    }
                    return Applied::ChangedAndReadAgain;
                }
                Applied::ReadAgain
            }
            "session.tool.input.started" | "session.tool.input.delta" | "session.tool.input.ended"
            | "session.tool.called" | "session.tool.progress" | "session.tool.success" | "session.tool.failed" => self.apply_tool(&step, kind, &data),
            "session.inbox.delivered" => {
                if let Some(unasked) = data["unasked"].as_bool() {
                    self.take_unasked(unasked);
                }
                // A handoff without a transcript row requires a read.
                let Ok(message @ (Message::User(_) | Message::Synthetic(_))) = serde_json::from_value(data["message"].clone()) else { return Applied::ReadAgain };
                let Some(input) = data["inboxID"].as_str() else { return Applied::ReadAgain };
                let folded = input != message.id();
                if folded {
                    self.folded_inputs.insert(input.to_owned(), message.id().to_owned());
                }
                if self.messages.iter().any(|shown| shown.id() == message.id()) {
                    if folded { return Applied::ChangedAndReadAgain; }
                    return Applied::ReadAgain;
                }
                self.changed(message.id());
                self.messages.push(message);
                Applied::ChangedAndReadAgain
            }
            // An edit removes this message and everything after it. Drop the old rows before
            // the replacement streams, even if the read triggered by this event is still pending.
            "session.revert.committed" => {
                if self.place == Where::Agents
                    && let Some(to) = data["to"].as_str()
                    && let Some(at) = self.messages.iter().position(|message| message.id() == to)
                {
                    self.messages.truncate(at);
                    self.retain_receipts();
                    return Applied::ChangedAndReadAgain;
                }
                Applied::ReadAgain
            }
            // What adds or changes a message: read whole.
            "session.retry.scheduled"
            | "session.synthetic"
            | "session.shell.started"
            | "session.shell.ended"
            | "session.compaction.started"
            | "session.compaction.failed"
            | "session.compaction.ended"
            | "session.instructions.updated"
            // (One of its rows marked by its box: a bot's answer posted to its group.)
            | "session.message.updated"
            | "session.agent.selected"
            // (Its project on the computer it runs on changed: `project` on its page.)
            | "project.updated" => Applied::ReadAgain,
            // Its model was changed (here or by another client): read it again, and its messages.
            "session.model.selected" => {
                self.models_changed += 1;
                Applied::ReadAgain
            }
            _ => Applied::Nothing,
        }
    }

    fn apply_tool(&mut self, step: &str, kind: &str, data: &Value) -> Applied {
        let Some(id) = data["id"].as_str() else { return Applied::Nothing };
        let Some(step) = self.step(step) else { return Applied::ReadAgain };
        let existing = step.content.iter_mut().find(|content| matches!(content, Content::Tool { id: key, .. } if key == id));

        if kind == "session.tool.input.started" {
            let Some(name) = data["name"].as_str().map(tool_name) else { return Applied::Nothing };
            if let Some(Content::Tool { name: previous, .. }) = existing {
                *previous = name.to_owned();
            } else {
                step.content.push(Content::Tool {
                    id: id.to_owned(), name: name.to_owned(), state: serde_json::json!({ "status": "streaming", "input": "" }), integration: None, title: None, doing: None, failure: None, started: None, answered: None, sent: None, reply: None, wake_at: None, cancel_summary: None, queue_number: None, you_answered: None, not_done: None, changed: Vec::new(),
                });
            }
            return Applied::Changed;
        }

        let Some(existing) = existing else { return Applied::ReadAgain };
        let Content::Tool { state, .. } = existing else { return Applied::ReadAgain };
        if let Some(tool) = data.get("tool") {
            if matches!(state["status"].as_str(), Some("completed" | "error")) {
                return Applied::Nothing;
            }
            let mut tool = tool.clone();
            if tool["type"] != "tool" || tool["id"] != id || !tool["state"].is_object()
                || restore_tool(&mut tool["state"], state, data).is_none()
            {
                return Applied::ReadAgain;
            }
            let Ok(part) = serde_json::from_value(tool) else { return Applied::ReadAgain };
            *existing = part;
            return Applied::Changed;
        }
        match (kind, state["status"].as_str()) {
            ("session.tool.input.delta", Some("streaming")) => {
                let (Some(delta), Some(input)) = (data["delta"].as_str(), state["input"].as_str()) else { return Applied::Nothing };
                let at = data["at"].as_u64().map(|at| at as usize);
                let Some(new) = new_part(delta, at, input) else { return Applied::Nothing };
                state["input"] = Value::String(input.to_owned() + &new);
                Applied::Changed
            }
            ("session.tool.input.ended", Some("streaming")) => {
                state["input"] = data["text"].clone();
                Applied::Changed
            }
            ("session.tool.called", Some("streaming" | "pending" | "running")) => {
                state["status"] = Value::String("running".into());
                state["input"] = data["input"].clone();
                Applied::ChangedAndReadAgain
            }
            ("session.tool.progress", Some("running")) => {
                let mut next = serde_json::json!({"metadata":data["metadata"]});
                if restore_tool(&mut next, state, data).is_none() {
                    return Applied::ReadAgain;
                }
                state["metadata"] = next["metadata"].take();
                Applied::Changed
            }
            ("session.tool.success" | "session.tool.failed", Some("streaming" | "pending" | "running")) => {
                let failed = kind == "session.tool.failed";
                state["status"] = Value::String(if failed { "error" } else { "completed" }.into());
                state["content"] = data["content"].clone();
                if let Some(metadata) = data.get("metadata") {
                    state["metadata"] = metadata.clone();
                }
                if failed {
                    state["error"] = data["error"].clone();
                }
                Applied::ChangedAndReadAgain
            }
            _ => Applied::Nothing,
        }
    }

    /// A read's messages (newest first, as asked) in place of what was shown, then `during`, the
    /// events that came while it was on its way. A block of a step still being written keeps the
    /// words shown for it where they go on from the read's: the engine keeps a block's words only
    /// once it ends, and the coding agents' bridge keeps some of them, so a read mid-reply has
    /// fewer than what streamed. Pieces for such a block that came meanwhile are in the shown words
    /// already, and are left out. `run`: whether the box says a run is under way (and which), where it said.
    pub fn catch_up(&mut self, mut newest_first: Vec<Message>, earlier: Option<String>, during: &[Value], run: Option<impl Into<Run>>) {
        newest_first.reverse();
        // What was shown before the newest read's (earlier pages, and those the newest left
        // behind as more came) stays ahead of it, while it reaches it. After a gap (the read and
        // what's shown share nothing: more came than a read holds while nothing was heard, or a
        // revert went back past it all), it starts again from the read.
        // A complete read has no earlier page. Even a shared id can be a newly streamed
        // reply to an edit that replaced the entire old conversation.
        let reaches = earlier.is_some() && self.messages.iter().any(|shown| newest_first.iter().any(|read| read.id() == shown.id()));
        let mut older: Vec<Message> = if reaches {
            self.messages.iter().take_while(|shown| !newest_first.iter().any(|read| read.id() == shown.id())).cloned().collect()
        } else {
            self.paged = false;
            Vec::new()
        };
        if !self.paged && older.is_empty() {
            self.earlier = earlier;
        }
        let read_from = older.len();
        older.extend(newest_first);
        let shown = std::mem::replace(&mut self.messages, older);
        self.retain_receipts();
        let mut kept: Vec<(String, bool, usize)> = Vec::new();
        for message in self.messages[read_from..].iter_mut().rev() {
            let Message::Assistant(step) = message else { continue };
            if step.time.completed.is_some() {
                break;
            }
            let Some(before) = shown.iter().rev().find_map(|message| match message {
                Message::Assistant(before) if before.id == step.id => Some(before),
                _ => None,
            }) else {
                continue;
            };
            for text in [true, false] {
                let words_of = |content: &Content| match content {
                    Content::Text(words) if text => Some(words.clone()),
                    Content::Reasoning { text: words, done: false } if !text => Some(words.clone()),
                    _ => None,
                };
                let is_kind = |content: &Content| if text { content.is_text() } else { content.is_reasoning() };
                let shown_blocks: Vec<Option<String>> = before.content.iter().filter(|c| is_kind(c)).map(words_of).collect();
                let read_count = step.content.iter().filter(|c| is_kind(c)).count();
                for (ordinal, shown_words) in shown_blocks.into_iter().enumerate() {
                    let Some(shown_words) = shown_words else { continue };
                    if ordinal < read_count {
                        let Some(block) = Arc::make_mut(step).content.iter_mut().filter(|c| is_kind(c)).nth(ordinal) else { continue };
                        let Some(read_words) = words_of(block) else { continue };
                        if !shown_words.starts_with(&read_words) {
                            continue;
                        }
                        if shown_words.len() > read_words.len() {
                            *block = if text { Content::Text(shown_words) } else { Content::Reasoning { text: shown_words, done: false } };
                        }
                    } else {
                        // Not in the read at all yet.
                        Arc::make_mut(step).content.push(if text { Content::Text(shown_words) } else { Content::Reasoning { text: shown_words, done: false } });
                    }
                    kept.push((step.id.clone(), text, ordinal));
                }
            }
        }
        // What the read changed: compared off the UI's thread, here, with the parts read before kept.
        let before: HashMap<&str, &Message> = shown.iter().map(|message| (message.id(), message)).collect();
        let mut changed = Vec::new();
        for message in &mut self.messages[read_from..] {
            let was = before.get(message.id()).copied();
            if let (Message::User(user), Some(Message::User(was))) = (&mut *message, was)
                && user.read_parts.is_none()
                && user.text == was.text
                && let Some(parts) = &was.read_parts
            {
                Arc::make_mut(user).read_parts = Some(parts.clone());
            }
            if let (Message::Assistant(step), Some(Message::Assistant(was))) = (&mut *message, was)
                && !Arc::ptr_eq(step, was)
            {
                keep_tools(Arc::make_mut(step), was);
            }
            if was != Some(&*message) {
                changed.push(message.id().to_owned());
            } else if let Some(previous @ (Message::Assistant(_) | Message::User(_))) = was {
                // An unchanged row can still be on screen after a fresh read.
                *message = previous.clone();
            }
        }
        for id in changed {
            self.changed(&id);
        }
        if let Some(Run { running, turn, activity }) = run.map(Into::into) {
            let turn = turn.filter(|_| running);
            // (A read may be older than what its events said since, unless it's of another turn.)
            if !running || turn != self.turn {
                self.activity = None;
                self.unasked = None;
                self.why = None;
            }
            self.running = running;
            if running {
                self.succeeded = None;
            }
            self.turn = turn;
            if running && activity.is_some() {
                self.take_activity(activity);
            }
        }
        for event in during {
            let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
            // Counted as they came: not again.
            if MODELS_CHANGED.contains(&kind) || kind == "session.model.selected" {
                continue;
            }
            let text = match kind {
                "session.text.delta" => true,
                "session.reasoning.delta" => false,
                _ => {
                    self.apply(event);
                    continue;
                }
            };
            let data = event.get("data").cloned().unwrap_or(Value::Null);
            let step = data.get("assistantMessageID").and_then(Value::as_str).unwrap_or("");
            let ordinal = data.get("ordinal").and_then(Value::as_u64).map(|n| n as usize).or_else(|| {
                let found = self.messages.iter().rev().find_map(|message| match message {
                    Message::Assistant(found) if found.id == step => Some(found),
                    _ => None,
                })?;
                found.content.iter().filter(|c| if text { c.is_text() } else { c.is_reasoning() }).count().checked_sub(1)
            });
            if ordinal.is_some_and(|ordinal| kept.iter().any(|(id, kind, at)| id == step && *kind == text && *at == ordinal)) {
                continue;
            }
            self.apply(event);
        }
    }

    /// What the turn is doing now (none: not known), unless something newer was heard. Whether
    /// that changed it.
    fn take_activity(&mut self, said: Option<Activity>) -> bool {
        let said = match (said, &self.activity) {
            (Some(said), Some(now)) if said.order < now.order => return false,
            (Some(said), Some(now)) => Some(said.after(now)),
            (said, _) => said,
        };
        let changed = said != self.activity;
        if let Some(said) = &said {
            self.take_unasked(said.unasked);
            if said.why.is_some() {
                self.why.clone_from(&said.why);
            }
        }
        self.activity = said;
        changed
    }

    /// What was said before you wrote in the turn may still come after.
    fn take_unasked(&mut self, said: bool) {
        self.unasked = Some(said && self.unasked != Some(false));
    }

    /// Whether a bot is at work by itself, so no answer is on its way to you.
    pub fn unasked(&self) -> bool {
        self.running && self.unasked == Some(true)
    }

    /// Whether its last turn ended by itself, with nothing gone wrong: not where that isn't known.
    pub fn ended_well(&self) -> bool {
        !self.running && self.succeeded.unwrap_or_else(|| {
            matches!(self.messages.last(), Some(Message::Idle { outcome, .. }) if outcome == "succeeded")
        })
    }

    /// Why it is, while it's at work by itself: none where its computer doesn't say.
    pub fn why(&self) -> Option<&str> {
        self.why.as_deref().filter(|_| self.unasked())
    }

    fn step(&mut self, id: &str) -> Option<&mut Step> {
        self.messages.iter_mut().rev().find_map(|message| match message {
            Message::Assistant(step) if step.id == id => Some(Arc::make_mut(step)),
            _ => None,
        })
    }

    /// The step's `ordinal`th block of its kind (its last without one).
    fn block(&mut self, step: &str, ordinal: Option<usize>, text: bool) -> Option<&mut Content> {
        let found = self.step(step)?;
        let mut blocks: Vec<&mut Content> = found.content.iter_mut().filter(|c| if text { c.is_text() } else { c.is_reasoning() }).collect();
        match ordinal {
            Some(ordinal) if ordinal < blocks.len() => Some(blocks.swap_remove(ordinal)),
            Some(_) => None,
            None => blocks.pop(),
        }
    }
}

/// A live phase can have more streamed input or output than its page. Keep only extensions of
/// the same phase. The page owns lifecycle transitions and can replay a tool under the same id.
fn keep_tools(step: &mut Step, before: &Step) {
    if step.time.created != before.time.created {
        return;
    }
    for tool in &before.content {
        let Content::Tool { id, state: live, .. } = tool else { continue };
        let read = step.content.iter_mut().find(|part| matches!(part, Content::Tool { id: key, .. } if key == id));
        let Some(Content::Tool { state, .. }) = read else { continue };
        if state["status"] == "streaming" && live["status"] == "streaming"
            && let (Some(read), Some(input)) = (state["input"].as_str(), live["input"].as_str())
            && !read.is_empty() && input.starts_with(read) && input != read
        {
            state["input"] = live["input"].clone();
        } else if state["status"] == "running" && live["status"] == "running"
            && let (Some(metadata), Some(live)) = (state.get_mut("metadata").and_then(Value::as_object_mut), live["metadata"].as_object())
        {
            for (key, value) in live {
                if let Some(existing) = metadata.get_mut(key)
                    && let (Some(old), Some(new)) = (existing.as_str(), value.as_str())
                    && !old.is_empty() && new.starts_with(old) && new != old
                {
                    *existing = value.clone();
                }
            }
        }
    }
}

/// What of `delta` is new after `text`: all of it, or (where the bridge says where it goes, in
/// UTF-16 units) only what goes past what's there, so a delta a read already has isn't doubled.
fn new_part(delta: &str, at: Option<usize>, text: &str) -> Option<String> {
    let Some(at) = at else { return Some(delta.to_owned()) };
    let have = text.encode_utf16().count();
    if at > have {
        // A gap: words were missed. The block's end (or the next read) puts it right.
        return None;
    }
    let skip = have - at;
    let units: Vec<u16> = delta.encode_utf16().collect();
    if skip >= units.len() {
        return None;
    }
    String::from_utf16(&units[skip..]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leads_idle_event_ends_its_turn_while_its_sessions_keep_streaming() {
        let mut lead = Conversation::new("ses_lead", Where::Agents);
        let event = |kind, session| serde_json::json!({"type":kind,"data":{"sessionID":session}});
        lead.apply(&event("session.execution.started", "ses_lead"));
        assert!(lead.running);
        for child in ["ses_a", "ses_b", "ses_c", "ses_d"] {
            lead.apply(&event("session.execution.started", child));
        }
        // The follow missed the execution result, but the box still says this turn is idle.
        lead.apply(&event("session.idle", "ses_lead"));
        lead.apply(&event("session.step.started", "ses_a"));
        assert!(!lead.running);
    }

    /// Whose a bot's turn is, as its box says it: a turn you wrote in stays yours whatever was said
    /// before that and comes after, and one of a box that never says it isn't called the bot's own.
    #[test]
    fn a_bots_turn_that_became_yours_stays_yours() {
        let mut chat = Conversation::new("ses_a", Where::Agents);
        let tell = |chat: &mut Conversation, kind: &str, mut data: Value| {
            data["sessionID"] = "ses_a".into();
            chat.apply(&serde_json::json!({ "type": kind, "data": data }));
            chat.unasked()
        };
        let line = |order: u64, unasked: Option<bool>| {
            let mut activity = serde_json::json!({ "title": "Working", "mark": "make", "phase": "running", "order": order });
            if let Some(unasked) = unasked { activity["unasked"] = unasked.into(); }
            serde_json::json!({ "activity": activity })
        };
        assert!(tell(&mut chat, "session.execution.started", serde_json::json!({ "turn": "t1", "unasked": true, "why": "Working for Neon" })));
        assert!(tell(&mut chat, "session.activity.updated", line(1, Some(true))));
        assert_eq!(chat.why(), Some("Working for Neon"), "said once, as it starts");
        let yours = serde_json::json!({ "inboxID": "m1", "unasked": false, "message": { "id": "m1", "type": "user", "time": { "created": 1 }, "text": "How far is it?" } });
        assert!(!tell(&mut chat, "session.inbox.delivered", yours));
        assert!(!tell(&mut chat, "session.activity.updated", line(2, Some(true))));
        assert_eq!(chat.why(), None);
        assert!(!tell(&mut chat, "session.activity.updated", line(3, None)));
        assert!(!tell(&mut chat, "session.execution.succeeded", serde_json::json!({})));

        assert!(tell(&mut chat, "session.execution.started", serde_json::json!({ "turn": "t2", "unasked": true })));
        assert_eq!(chat.why(), None, "nothing of the turn before");
        assert!(!tell(&mut chat, "session.execution.succeeded", serde_json::json!({})), "over, it's at nothing");
        assert!(!tell(&mut chat, "session.execution.started", serde_json::json!({ "turn": "t3" })), "a box that doesn't say");
        assert!(!tell(&mut chat, "session.activity.updated", line(9, None)));
    }

    #[test]
    fn replaying_transcript_events_cannot_restart_an_ended_agent_turn() {
        let mut chat = Conversation::new("ses_a", Where::Agents);
        let during = ["session.step.started", "session.text.started", "session.reasoning.started"]
            .map(|kind| serde_json::json!({"type":kind,"data":{"sessionID":"ses_a","assistantMessageID":"msg_reply"}}));
        chat.catch_up(vec![], None, &during, Some(false));
        assert!(!chat.running);
    }

    #[test]
    fn an_authoritative_delivery_streams_the_transcript_row_once() {
        let mut conversation = Conversation::new("ses_1", Where::Agents);
        let delivery = serde_json::json!({ "type": "session.inbox.delivered", "data": { "sessionID": "ses_1", "inboxID": "msg_1", "message": {
            "id": "msg_1", "type": "user", "time": { "created": 1 }, "text": "While you work",
        } } });
        assert_eq!(conversation.apply(&delivery), Applied::ChangedAndReadAgain);
        assert!(matches!(conversation.messages.as_slice(), [Message::User(user)] if user.text == "While you work"));
        conversation.apply(&delivery);
        assert_eq!(conversation.messages.len(), 1);
    }

    /// A live failure triggers a read for the box’s delivery result.
    #[test]
    fn a_send_heard_failing_requests_its_result() {
        let mut conversation = Conversation::new("ses_1", Where::Engine);
        conversation.catch_up(serde_json::from_value(serde_json::json!([
            { "type": "assistant", "id": "m2", "time": { "created": 2 }, "content": [
                { "type": "tool", "id": "t1", "name": "kuvo-browser_send_message", "state": { "status": "running", "input": { "to": "Mira", "text": "Hi" } } }
            ] }
        ])).unwrap(), None, &[], Some(true));
        let failed = serde_json::json!({ "type": "session.tool.failed", "data": { "sessionID": "ses_1", "assistantMessageID": "m2", "id": "t1", "error": "Say what to write (text)." } });
        assert_eq!(conversation.apply(&failed), Applied::ChangedAndReadAgain);
        let Some(Message::Assistant(step)) = conversation.messages.first() else { panic!("its step") };
        let Content::Tool { state, .. } = &step.content[0] else { panic!("its tool step") };
        assert_eq!(state["status"], "error");
    }

    #[test]
    fn a_delta_the_shown_words_have_already_isnt_doubled() {
        // Where the bridge says where it goes: only what's past the words shown.
        assert_eq!(new_part("lo there", Some(3), "Hello").as_deref(), Some(" there"));
        assert_eq!(new_part("lo", Some(3), "Hello"), None);
        // A gap (words missed): nothing, until the block's end or a read.
        assert_eq!(new_part("xyz", Some(9), "Hello"), None);
        // The engine says nothing of where: all of it.
        assert_eq!(new_part("!", None, "Hello").as_deref(), Some("!"));
    }

    #[test]
    fn every_kind_of_message_is_read_and_one_unknown_is_kept() {
        let page: Page = serde_json::from_value(serde_json::json!({ "data": [
            { "type": "user", "id": "m1", "time": { "created": 1 }, "text": "Hi" },
            { "type": "assistant", "id": "m2", "time": { "created": 2 }, "agent": "build", "model": {}, "content": [
                { "type": "reasoning", "text": "hm", "time": { "created": 2, "completed": 3 } },
                { "type": "tool", "id": "t1", "name": "bash", "state": { "status": "completed" } },
                { "type": "image", "url": "x" }
            ] },
            { "type": "idle", "id": "m3", "time": { "created": 4 }, "outcome": "succeeded" },
            { "type": "agent-switched", "id": "m4", "time": { "created": 5 }, "agent": "plan" }
        ] })).unwrap();
        let Message::Assistant(step) = &page.data[1] else { panic!() };
        assert_eq!(step.content[0], Content::Reasoning { text: "hm".into(), done: true });
        assert!(matches!(&step.content[1], Content::Tool { name, .. } if name == "shell"));
        assert!(matches!(&step.content[2], Content::Other { kind, .. } if kind == "image"));
        assert!(matches!(&page.data[2], Message::Idle { outcome, .. } if outcome == "succeeded"));
        assert!(matches!(&page.data[3], Message::Other { kind, id, .. } if kind == "agent-switched" && id == "m4"));
    }

    // #5290: a bot's answer its box marks as posted to a group, after the answer was shown.
    #[test]
    fn a_step_its_box_marks_later_is_read_again_and_drawn_anew() {
        let page = |posted: Option<serde_json::Value>| -> Vec<Message> {
            let mut row = serde_json::json!({ "type": "assistant", "id": "m2", "time": { "created": 2 }, "content": [{ "type": "text", "text": "Friday works." }] });
            if let Some(posted) = posted {
                row["metadata"] = serde_json::json!({ "kuvo": { "posted": posted } });
            }
            serde_json::from_value(serde_json::json!([row])).unwrap()
        };
        let mut conversation = Conversation::new("ses_1", Where::Engine);
        conversation.catch_up(page(None), None, &[], Some(true));
        let before = conversation.revision("m2");
        let marked = serde_json::json!({ "type": "session.message.updated", "data": { "sessionID": "ses_1", "messageID": "m2" } });
        assert_eq!(conversation.apply(&marked), Applied::ReadAgain);
        conversation.catch_up(page(Some(serde_json::json!({ "group": "grp_a", "title": "Launch crew" }))), None, &[], Some(true));
        assert!(conversation.revision("m2") > before);
        let Some(Message::Assistant(step)) = conversation.messages.iter().find(|message| message.id() == "m2") else { panic!() };
        assert_eq!(step.posted(), Some(Posted { group: "grp_a".into(), title: "Launch crew".into() }));
    }

    fn line(order: u64, phase: &str, elapsed: u64) -> serde_json::Value {
        let line = serde_json::json!({ "step": phase, "verb": "Editing", "object": "a.rs", "running": true, "look": "work", "kind": "reading" });
        serde_json::json!({ "phase": phase, "mark": "make", "title": "Editing", "elapsed": elapsed, "steps": 2, "order": order, "line": line })
    }

    fn told(activity: serde_json::Value) -> serde_json::Value {
        serde_json::json!({ "type": "session.activity.updated", "data": { "sessionID": "ses_1", "activity": activity } })
    }

    fn started(turn: &str) -> serde_json::Value {
        serde_json::json!({ "type": "session.execution.started", "data": { "sessionID": "ses_1", "turn": turn } })
    }

    #[test]
    fn what_a_turn_is_doing_shows_while_it_runs_and_goes_with_it() {
        let mut conversation = Conversation::new("ses_1", Where::Agents);
        // (Heard after its turn ended.)
        assert_eq!(conversation.apply(&told(line(1, "editing", 0))), Applied::Nothing);
        conversation.apply(&started("t1"));
        assert_eq!(conversation.apply(&told(line(2, "editing", 90_000))), Applied::Changed);
        let shown = conversation.activity.clone().unwrap();
        assert_eq!((shown.title.as_str(), shown.mark.as_str(), shown.steps), ("Editing", "make", Some(2)));
        assert!(shown.since.unwrap().elapsed().as_secs() >= 90);
        let said = shown.line.clone().unwrap();
        assert_eq!((said.verb.as_str(), said.object.as_str(), said.look.as_str(), said.running, said.kind.as_deref()), ("Editing", "a.rs", "work", true, Some("reading")));
        // Said again a moment later: it began when it did.
        conversation.apply(&told(line(3, "editing", 89_000)));
        assert_eq!(conversation.activity.as_ref().unwrap().since, shown.since);
        // Not known any more, then the end of the turn.
        assert_eq!(conversation.apply(&told(Value::Null)), Applied::Changed);
        assert_eq!(conversation.activity, None);
        conversation.apply(&told(line(4, "editing", 0)));
        conversation.apply(&serde_json::json!({ "type": "session.execution.succeeded", "data": { "sessionID": "ses_1" } }));
        assert_eq!(conversation.activity, None);
    }

    #[test]
    fn a_read_never_puts_an_older_line_back_and_an_older_box_says_none() {
        let run = |turn: &str, activity: serde_json::Value| -> Run {
            serde_json::from_value(serde_json::json!({ "running": true, "turn": turn, "activity": activity })).unwrap()
        };
        let mut conversation = Conversation::new("ses_1", Where::Agents);
        conversation.catch_up(Vec::new(), None, &[], Some(run("t1", line(5, "editing", 0))));
        conversation.apply(&told(line(7, "running", 0)));
        conversation.catch_up(Vec::new(), None, &[told(line(7, "running", 0))], Some(run("t1", line(6, "editing", 0))));
        assert_eq!(conversation.activity.as_ref().unwrap().phase, "running");
        // An older box's read, or one with a line this app can't read: what was heard stays.
        conversation.catch_up(Vec::new(), None, &[], Some(run("t1", serde_json::json!("busy"))));
        assert_eq!(conversation.activity.as_ref().unwrap().phase, "running");
        // Another turn: nothing of the one before.
        conversation.catch_up(Vec::new(), None, &[], Some(run("t2", Value::Null)));
        assert_eq!(conversation.activity, None);
        assert!(conversation.running);
    }

    #[test]
    fn a_message_keeps_its_revision_until_it_changes_and_model_changes_are_counted() {
        let page = |text: &str| -> Vec<Message> {
            serde_json::from_value(serde_json::json!([
                { "type": "assistant", "id": "m2", "time": { "created": 2 }, "content": [{ "type": "text", "text": text }] },
                { "type": "user", "id": "m1", "time": { "created": 1 }, "text": "Hi" }
            ]))
            .unwrap()
        };
        let mut conversation = Conversation::new("ses_1", Where::Engine);
        conversation.catch_up(page("Hel"), None, &[], Some(true));
        let (user, step) = (conversation.revision("m1"), conversation.revision("m2"));
        // Read again, the same: nothing changed.
        conversation.catch_up(page("Hel"), None, &[], Some(true));
        assert_eq!((conversation.revision("m1"), conversation.revision("m2")), (user, step));
        // Words stream into the step: only it changed.
        let delta = serde_json::json!({ "type": "session.text.delta", "data": { "sessionID": "ses_1", "assistantMessageID": "m2", "ordinal": 0, "delta": "lo" } });
        assert_eq!(conversation.apply(&delta), Applied::Changed);
        assert_eq!(conversation.revision("m1"), user);
        assert!(conversation.revision("m2") > step);
        // The box's models changed, or this conversation's model: counted, for the client to read it again.
        assert_eq!(conversation.apply(&serde_json::json!({ "type": "provider.updated", "data": {} })), Applied::Changed);
        assert_eq!(conversation.apply(&serde_json::json!({ "type": "session.model.selected", "data": { "sessionID": "ses_1" } })), Applied::ReadAgain);
        assert_eq!(conversation.apply(&serde_json::json!({ "type": "session.model.selected", "data": { "sessionID": "ses_2" } })), Applied::Nothing);
        assert_eq!(conversation.models_changed, 2);
        // One heard while a read was on its way isn't counted again as the read takes it up.
        let heard = serde_json::json!({ "type": "model.updated", "data": {} });
        conversation.apply(&heard);
        conversation.catch_up(page("Hello"), None, &[heard], Some(true));
        assert_eq!(conversation.models_changed, 3);
    }
}
