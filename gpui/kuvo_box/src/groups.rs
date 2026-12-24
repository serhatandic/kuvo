//! A box's group chats (PROTOCOL.md, `kuvo/groups`): those that live on it, one chat's messages
//! followed as they come, who can be in one there (`kuvo/groups/joinable`), and what a client does
//! to them: write, stop, keep going, mark read, hand out a wrap-up's parts, make, change and
//! delete. The coding agents' bridge there runs them and decides every rule (who talks next, who a
//! message names, what a chat may be): this reads and sends.
//!
//! Times are as the box says them, seconds since 1970 (`time`, `next`, `started`, `finished`); the
//! app's clock is in milliseconds ([`GroupMessage::at_ms`]).

use serde::Deserialize;
use kuvo_protocol::bot_words::{self, Mark};
use serde_json::{Map, Value, json};

use crate::areas::Look;
use crate::client::BoxClient;
use crate::error::Result;
use crate::follow::{Follow, Followed, follow_lines, follow_lines_filled};
use crate::paths;
use crate::transport::Request;

/// A bot as a chat lists it: who it is, how it looks (none: its description doesn't say), its own
/// conversation and folder there, and, for one of your other computers', that computer's name (its
/// conversation is there, not on the box asked).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct GroupMember {
    pub id: String,
    pub name: String,
    #[serde(default, deserialize_with = "lenient")]
    pub look: Option<Look>,
    #[serde(default)]
    pub session: String,
    #[serde(default)]
    pub directory: String,
    #[serde(default)]
    pub agents: bool,
    #[serde(default)]
    pub computer: Option<String>,
    /// That computer's key, where its box names it: how its conversation and asks are reached.
    #[serde(default, rename = "box")]
    pub key: Option<String>,
}

impl GroupMember {
    /// Its conversation, where it can be opened from the box asked: not one on another computer,
    /// nor one its computer didn't name.
    pub fn openable_session(&self) -> Option<&str> {
        (self.computer.is_none() && !self.session.is_empty()).then_some(self.session.as_str())
    }
}

/// Who does what after a wrap-up: its bot, its part, and how it's going (`proposed`, `waiting`,
/// `working`, `done`, `failed`, or a word a newer box adds), with the bots whose parts come first.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct GroupTask {
    pub id: String,
    pub bot: String,
    pub task: String,
    #[serde(default)]
    pub state: String,
    pub title: String,
    #[serde(default)]
    pub after: Vec<String>,
}

/// A message in a chat: who wrote it (none: you, or the chat itself), its words, when (seconds),
/// and what kind it is (`message`, `wrapUp`, `note`, `meeting`, or a newer box's word); a bot's
/// tool calls on its turn (as the agents' bridge records them), the parts a wrap-up hands out, and
/// the task a bot reports back on.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct GroupMessage {
    pub id: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub time: f64,
    /// When, as the box words it: "12m ago" in a chat, "12m" on a row.
    #[serde(default, rename = "timeWords")]
    pub time_words: Option<String>,
    #[serde(default, rename = "timeShort")]
    pub time_short: Option<String>,
    /// On the chat's row, the message in one plain line after who said it: "Mira: It passed."
    #[serde(default)]
    pub line: Option<String>,
    #[serde(default = "message_kind")]
    pub kind: String,
    #[serde(default)]
    pub steps: Vec<Value>,
    #[serde(default, deserialize_with = "readable")]
    pub tasks: Vec<GroupTask>,
    #[serde(default)]
    pub report: Option<String>,
    /// What was pasted in its words (a log, some code), where it is in them: as a session's
    /// message has it (`parts::Pasted`).
    #[serde(default, deserialize_with = "readable")]
    pub pasted: Vec<crate::parts::Pasted>,
}

fn message_kind() -> String {
    "message".into()
}

impl GroupMessage {
    /// When it was said, in milliseconds since 1970 (the app's clock).
    pub fn at_ms(&self) -> f64 {
        self.time * 1000.0
    }
}

/// A chat's meeting: the next one (seconds), its topic, and how often it comes back (as kuvo-wake
/// writes it; none for once).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct GroupMeeting {
    pub next: f64,
    #[serde(default)]
    pub topic: String,
    #[serde(default)]
    pub every: Option<String>,
}

/// A chat that lives on the box asked, as `kuvo/groups` lists it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Group {
    pub id: String,
    pub name: String,
    /// When it was made (seconds). An older computer doesn't say.
    #[serde(default)]
    pub created: Option<f64>,
    #[serde(default)]
    pub purpose: Option<String>,
    #[serde(default, deserialize_with = "readable")]
    pub members: Vec<GroupMember>,
    /// The bot talking now.
    #[serde(default)]
    pub speaking: Option<String>,
    #[serde(default)]
    pub discussing: bool,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub unread: bool,
    /// Waiting on you: the bell has an ask of one of its bots, in its turn.
    #[serde(default)]
    pub asking: bool,
    #[serde(default, deserialize_with = "lenient")]
    pub last: Option<GroupMessage>,
    #[serde(default, deserialize_with = "lenient")]
    pub meeting: Option<GroupMeeting>,
}

impl Group {
    /// The mark beside it in a list, by the rule every chat has.
    pub fn mark(&self) -> Option<Mark> {
        bot_words::Chat { asking: self.asking, working: self.speaking.is_some() || (self.discussing && !self.paused), unread: self.unread, waiting: false, away: false }.mark()
    }

    /// One of its bots, by id.
    pub fn member(&self, id: &str) -> Option<&GroupMember> {
        self.members.iter().find(|member| member.id == id)
    }
}

/// The chats that live on a box, as `kuvo/groups` and its events list them.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Groups {
    #[serde(default, deserialize_with = "readable")]
    pub groups: Vec<Group>,
}

/// What the bot talking is doing now, and its conversation's own line (an older computer says none).
#[derive(Debug, Clone, PartialEq)]
pub struct Doing {
    pub step: Activity,
    pub said: Option<crate::messages::Activity>,
}

impl<'de> Deserialize<'de> for Doing {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let raw = Value::deserialize(deserializer)?;
        let said = raw.get("said").and_then(|said| crate::messages::Activity::deserialize(said).ok());
        Ok(Doing { step: serde_json::from_value(raw).map_err(serde::de::Error::custom)?, said })
    }
}

/// What the bot talking is doing now: a tool it called (as a message's `steps` hold one, without
/// its output, and in words, which an older box doesn't say), the line its thinking is on, or its reply being written.
#[derive(Debug, Clone, PartialEq)]
pub enum Activity {
    Tool { call: Value, words: Option<String> },
    Thinking(String),
    Writing,
    /// A kind a newer box names.
    Other,
}

impl<'de> Deserialize<'de> for Activity {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let raw = Value::deserialize(deserializer)?;
        Ok(match raw.get("kind").and_then(Value::as_str) {
            Some("tool") => Activity::Tool {
                call: raw.get("call").cloned().unwrap_or(Value::Null),
                words: raw.pointer("/call/line").and_then(Value::as_str).filter(|words| !words.is_empty()).map(str::to_owned),
            },
            Some("thinking") => Activity::Thinking(raw.get("text").and_then(Value::as_str).unwrap_or("").to_owned()),
            Some("writing") => Activity::Writing,
            _ => Activity::Other,
        })
    }
}

/// One chat as the box says it now: its latest messages (none: a line of its events whose
/// messages are as they were, so the ones shown stay), who's talking and what they're doing,
/// whether a discussion is under way or paused, whether the bot talking still has something of
/// its own to finish first, and the bots whose part waits on their own conversation, stopped.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Chat {
    #[serde(default)]
    pub messages: Option<Vec<GroupMessage>>,
    #[serde(default)]
    pub speaking: Option<String>,
    #[serde(default)]
    pub busy: bool,
    #[serde(default)]
    pub discussing: bool,
    #[serde(default)]
    pub paused: bool,
    #[serde(default, deserialize_with = "readable")]
    pub activity: Vec<Doing>,
    #[serde(default)]
    pub stopped: Vec<String>,
    /// What the chat itself asks: whether to start with the work as it's split. An older box
    /// says none, and the split's own card asks.
    #[serde(default, deserialize_with = "readable")]
    pub asks: Vec<crate::asks::Ask>,
}

/// The message whose split the ask `id` is about.
pub fn split_of(id: &str) -> Option<&str> {
    id.strip_prefix("split:")
}

impl Chat {
    /// Whether the split in `message` is asked about over the message box.
    pub fn asks_split(&self, message: &str) -> bool {
        self.asks.iter().any(|ask| split_of(ask.id()) == Some(message))
    }

    /// A line with its messages, as the latest that had them said (kept in `last`): a line whose
    /// messages are as they were has them back, so none is lost when a line is passed over.
    pub fn filled(mut self, last: &mut Option<Vec<GroupMessage>>) -> Chat {
        match &self.messages {
            Some(messages) => *last = Some(messages.clone()),
            None => self.messages = last.clone(),
        }
        self
    }
}

/// New Group, as it's sent: its name, its bots (by id, of those `kuvo/groups/joinable` names) and
/// what it's for.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NewGroup {
    pub name: String,
    pub members: Vec<String>,
    pub purpose: String,
}

/// A change to a chat: only what's given changes (an empty purpose is none).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GroupChange {
    pub name: Option<String>,
    pub purpose: Option<String>,
    pub members: Option<Vec<String>>,
}

impl GroupChange {
    pub fn body(&self) -> Value {
        let mut body = Map::new();
        if let Some(name) = &self.name {
            body.insert("name".into(), json!(name));
        }
        if let Some(purpose) = &self.purpose {
            body.insert("purpose".into(), json!(purpose));
        }
        if let Some(members) = &self.members {
            body.insert("members".into(), json!(members));
        }
        Value::Object(body)
    }

    pub fn is_empty(&self) -> bool {
        self.name.is_none() && self.purpose.is_none() && self.members.is_none()
    }
}

/// One that doesn't read as a `T` (a newer box's shape) is none, not a failed answer.
fn lenient<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(deserializer: D) -> std::result::Result<Option<T>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

/// Those of a list that read as a `T`: one a newer box words differently is left out, not the list.
fn readable<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(deserializer: D) -> std::result::Result<Vec<T>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    Ok(value.as_array().map(|values| values.iter().filter_map(|value| serde_json::from_value(value.clone()).ok()).collect()).unwrap_or_default())
}

fn route(group: &str, rest: &str) -> String {
    format!("kuvo/groups/{}{rest}", paths::segment(group))
}

impl BoxClient {
    /// The group chats that live on this box.
    pub fn groups(&self) -> Result<Vec<Group>> {
        Ok(self.get::<Groups>("kuvo/groups")?.groups)
    }

    /// Follows the chats that live on this box: the list now, and again as it changes.
    pub fn follow_groups(&self) -> Follow<Followed<Groups>> {
        follow_lines(self, "kuvo/groups/events".into())
    }

    /// One chat as it is now.
    pub fn group_chat(&self, group: &str) -> Result<Chat> {
        self.get(&route(group, ""))
    }

    /// Follows one chat: as it is now, then again as it changes (a line may leave its messages
    /// out: they're as they were).
    pub fn follow_group(&self, group: &str) -> Follow<Followed<Chat>> {
        let mut last = None;
        follow_lines_filled(self, route(group, "/events"), move |chat: Chat| chat.filled(&mut last))
    }

    /// Who can be in a chat made on this box: its bots, the first made first, then those of your
    /// other computers that take a chat's turns.
    pub fn joinable(&self) -> Result<Vec<GroupMember>> {
        #[derive(Deserialize)]
        struct Answer {
            #[serde(deserialize_with = "readable")]
            bots: Vec<GroupMember>,
        }
        Ok(self.get::<Answer>("kuvo/groups/joinable")?.bots)
    }

    /// Writes to a chat: the words (the box there names whoever they name) and what was pasted in
    /// them, where it is in them (`parts::pasted_for`).
    pub fn write_to_group(&self, group: &str, text: &str, pasted: &[crate::parts::Pasted]) -> Result<()> {
        let mut body = json!({ "text": text });
        if !pasted.is_empty() {
            body["pasted"] = json!(pasted);
        }
        self.done(&Request::post(route(group, ""), body))
    }

    /// Stops the discussion under way.
    pub fn stop_group(&self, group: &str) -> Result<()> {
        self.done(&Request::post(route(group, "/stop"), json!({})))
    }

    /// Carries on a discussion paused after its turns.
    pub fn keep_going(&self, group: &str) -> Result<()> {
        self.done(&Request::post(route(group, "/keep-going"), json!({})))
    }

    /// Says you've read what's in it now.
    pub fn group_viewed(&self, group: &str) -> Result<()> {
        self.done(&Request::post(route(group, "/viewed"), json!({})))
    }

    /// Hands each proposed part of a wrap-up (`message`) to its bot.
    pub fn start_work(&self, group: &str, message: &str) -> Result<()> {
        self.done(&Request::post(route(group, "/start"), json!({ "message": message })))
    }

    /// Resumes a bot's own conversation, whose queue a stopped part waits on (`stopped`): the part
    /// goes on. Asked of the box the bot lives on.
    pub fn resume_queue(&self, session: &str) -> Result<()> {
        self.done(&Request::post(format!("kuvo/sessions/{}/queue/resume", paths::segment(session)), json!({})))
    }

    /// Makes a group chat on this box: as the list has it now (none should it not list by then).
    pub fn make_group(&self, new: &NewGroup) -> Result<Option<Group>> {
        let mut body = json!({ "name": new.name, "members": new.members });
        if !new.purpose.trim().is_empty() {
            body["purpose"] = json!(new.purpose);
        }
        self.changed(Request::post("kuvo/groups", body))
    }

    /// Changes a chat: as the list has it now (none should it not list by then).
    pub fn change_group(&self, group: &str, change: &GroupChange) -> Result<Option<Group>> {
        self.changed(Request { method: "PATCH".into(), path: route(group, ""), headers: Vec::new(), body: Some(change.body()) })
    }

    /// Deletes a chat: its messages and seats go, and its bots forget it.
    pub fn delete_group(&self, group: &str) -> Result<()> {
        self.done(&Request::delete(route(group, "")))
    }

    fn changed(&self, request: Request) -> Result<Option<Group>> {
        #[derive(Deserialize)]
        struct Answer {
            #[serde(default, deserialize_with = "lenient")]
            group: Option<Group>,
        }
        Ok(self.value::<Answer>(&request)?.group)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A chat's events may leave its messages out: they're as they were, not none.
    #[test]
    fn a_line_without_messages_isnt_an_empty_chat() {
        let line: Chat = serde_json::from_value(json!({ "speaking": "bot_mira", "discussing": true, "paused": false, "activity": [{ "kind": "thinking", "text": "Weighing it" }, { "kind": "later" }] })).unwrap();
        assert_eq!(line.messages, None);
        assert_eq!(line.activity.iter().map(|doing| &doing.step).collect::<Vec<_>>(), [&Activity::Thinking("Weighing it".into()), &Activity::Other]);
        // What it last did stays while it thinks, from a box that says its line.
        let said: Chat = serde_json::from_value(json!({ "discussing": true, "activity": [{ "kind": "thinking", "text": "Hm", "said": {
            "title": "Read a.rs", "line": { "step": "t", "verb": "Read", "object": "a.rs", "nods": 2, "timed": "thinking {}", "from": 10_000, "elapsed": 3_000 } } }] })).unwrap();
        let line = said.activity[0].said.as_ref().and_then(|said| said.line.as_ref()).unwrap();
        assert_eq!((line.verb.as_str(), line.object.as_str(), line.nods, line.since.is_some()), ("Read", "a.rs", 2, true));
        // A step comes with its words, from a box that says them.
        let step = |line: Option<&str>| {
            let said: Chat = serde_json::from_value(json!({ "discussing": true, "paused": false, "activity": [{ "kind": "tool", "call": { "name": "read", "line": line } }] })).unwrap();
            match said.activity.into_iter().next().map(|doing| doing.step) {
                Some(Activity::Tool { words, .. }) => words,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!((step(Some("Reading a.rs")).as_deref(), step(None)), (Some("Reading a.rs"), None));
        let full: Chat = serde_json::from_value(json!({ "messages": [], "discussing": false, "paused": false })).unwrap();
        assert_eq!(full.messages, Some(Vec::new()));
    }

    /// A bot's reply comes on a line with the messages, and who talks next on one without: should
    /// the first be passed over for the second, the second carries them.
    #[test]
    fn a_line_without_messages_carries_the_last_ones_said() {
        let mut last = None;
        let reply: Chat = serde_json::from_value(json!({ "messages": [{ "id": "m1", "author": "bot_a", "text": "Done.", "time": 1.0, "kind": "message" }], "discussing": true, "paused": false })).unwrap();
        let next: Chat = serde_json::from_value(json!({ "speaking": "bot_b", "discussing": true, "paused": false })).unwrap();
        let _passed_over = reply.filled(&mut last);
        let taken = next.filled(&mut last);
        assert_eq!(taken.messages.map(|messages| messages.len()), Some(1));
        assert_eq!(taken.speaking.as_deref(), Some("bot_b"));
    }

    /// What was pasted in a message is read as a session's message has it; marks it can't read
    /// leave the message intact.
    #[test]
    fn group_messages_keep_the_pasted_parts_the_client_can_read() {
        let said: GroupMessage = serde_json::from_value(json!({ "id": "m1", "text": "Log:\nx", "time": 1.0, "kind": "message", "pasted": [{ "start": 5, "end": 6 }] })).unwrap();
        assert_eq!(said.pasted, [crate::parts::Pasted { start: 5, end: 6 }]);
        let plain: GroupMessage = serde_json::from_value(json!({ "id": "m2", "text": "Hi", "time": 1.0, "kind": "message" })).unwrap();
        assert!(plain.pasted.is_empty());
        let newer: GroupMessage = serde_json::from_value(json!({ "id": "m3", "text": "Hi", "time": 1.0, "kind": "message", "pasted": [{ "from": 1 }, { "start": 0, "end": 1 }] })).unwrap();
        assert_eq!(newer.pasted, [crate::parts::Pasted { start: 0, end: 1 }]);
    }

    /// Times are the box's seconds; a member of another computer isn't opened from here.
    #[test]
    fn a_message_is_read_in_the_boxs_seconds_and_a_member_elsewhere_isnt_opened() {
        let group: Group = serde_json::from_value(json!({
            "id": "grp_1", "name": "Crew", "discussing": false, "paused": false, "unread": false,
            "members": [
                { "id": "bot_a", "name": "Ada", "session": "ses_a", "directory": "/a", "agents": false },
                { "id": "bot_b", "name": "Bo", "session": "ses_b", "directory": "", "agents": false, "computer": "devbox", "look": { "color": "sky", "shape": "round", "face": "calm" } },
                { "id": "bot_c", "name": "Cy", "look": 7, "session": "", "directory": "", "agents": false }
            ],
            "last": { "id": "m1", "text": "Done.", "time": 1_794_650_000.0, "kind": "message" }
        }))
        .unwrap();
        assert_eq!(group.last.unwrap().at_ms(), 1_794_650_000_000.0);
        assert_eq!(group.members[0].openable_session(), Some("ses_a"));
        assert_eq!(group.members[1].openable_session(), None, "its conversation is on devbox");
        assert_eq!(group.members[2].look, None, "a look it can't read is none, not the member");
    }
}
