//! What runs for a conversation besides its own turn (PROTOCOL.md, "Work › Background work"), for the
//! bars over its composer: each command it left running and each subagent at work under it, as the
//! box lists them (`kuvo/work/background/<session>`), read again as the box says it changed
//! (`kuvo/work/background/events`). A command's output is read and it's stopped where it runs.


use serde::Deserialize;
use serde_json::json;

use crate::bots::{WorkSession, WorkState};
use crate::display_words::{self, CountPiece};
use crate::error::{Error, Refusal, Result};
use crate::follow::{Followed, follow_lines};
use crate::paths;
use crate::transport::Request;
use crate::{BoxClient, Follow};

/// A command a conversation left running.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Command {
    pub id: String,
    pub command: String,
    /// When it started (ms).
    pub started: f64,
    /// The folder its engine knows it in.
    #[serde(default)]
    pub folder: Option<String>,
    /// A coding agent's: read through their bridge.
    #[serde(default)]
    pub agents: bool,
    /// Only Grok can stop this task, using this ID.
    #[serde(rename = "grokTask")]
    pub grok_task: Option<String>,
}

/// A subagent at work under a conversation.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Subagent {
    pub session: String,
    /// Since when (ms).
    pub since: f64,
    #[serde(default)]
    pub title: Option<String>,
    /// It waits on you.
    #[serde(default)]
    pub asking: bool,
    #[serde(default)]
    pub provider: Option<String>,
}

/// The box's active session list and counts, including the conversation itself.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Activity {
    #[serde(default, rename = "pendingComputers")]
    pub pending_computers: Vec<crate::areas::SetupComputer>,
    pub working: usize,
    pub asking: usize,
    /// The heading over its sessions, as its box words it (none from an older box:
    /// [`Activity::heading`]).
    #[serde(default)]
    pub words: Option<Vec<CountPiece>>,
    pub sessions: Vec<ActivitySession>,
    #[serde(default, rename = "lastSeenSessions")]
    pub last_seen_sessions: Vec<LastSeenSession>,
}

impl Activity {
    /// The words of the heading over its sessions, not its subagents: its box's, as sent.
    pub fn heading(&self) -> Vec<CountPiece> {
        // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
        self.words.clone().unwrap_or_else(|| {
            let (asking, working): (Vec<_>, Vec<_>) = self.sessions.iter().filter(|row| !row.subagent).partition(|row| row.state == WorkState::Asking);
            display_words::at_work(working.len(), asking.len())
        })
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct LastSeenSession {
    #[serde(flatten)]
    pub row: ActivitySession,
    #[serde(rename = "lastSeen")]
    pub last_seen: f64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ActivitySession {
    pub session: String,
    pub title: String,
    pub state: WorkState,
    pub computer: Option<String>,
    /// A subagent's row, drawn with the conversation's subagents rather than as a session.
    #[serde(default)]
    pub subagent: bool,
    /// An asking row's question, as its box names it: the message in this conversation that tells
    /// of it (`asking: {messageID}`); none until that message has its id, and once it's answered.
    #[serde(default, deserialize_with = "asked_in")]
    pub asking: Option<String>,
    /// The provider or coding agent its model is from, as its box says it (none from an older
    /// box): its row's mark.
    #[serde(default)]
    pub provider: Option<String>,
}

/// `asking: {messageID}`: the message, where it names one.
fn asked_in<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    let asking = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(asking.and_then(|asking| asking.get("messageID")?.as_str().filter(|id| !id.is_empty()).map(str::to_owned)))
}

/// What runs for one conversation besides its turn, the oldest first: Activity's one feed
/// (#5196), drawn as its box sends it.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Background {
    /// What's at work under it (its bot's sessions too, when it's a bot's conversation).
    pub activity: Option<Activity>,
    #[serde(default)]
    pub commands: Vec<Command>,
    #[serde(default)]
    pub subagents: Vec<Subagent>,
    /// Whether anything is at work for it besides its own turn, by its box's one rule (#5606): a
    /// command it left running, or a subagent at work that isn't waiting on you. Never a bot's
    /// other sessions.
    #[serde(default, rename = "atWork")]
    pub at_work: bool,
    /// Its bot's sessions that ended (finished, failed or stopped), the latest first.
    #[serde(default)]
    pub finished: Vec<WorkSession>,
}

/// What a read of a command's output found, as Output shows it (KuvoClient's `ShellRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    /// The end of what it has printed.
    Printed(String),
    /// Its engine no longer has it: it ended, and what it printed went with it.
    Ended,
    /// It couldn't be read now (its computer away); a later read may.
    Unread,
}

/// How much of the end of a command's output Output shows, in bytes.
pub const SHOWN_OUTPUT: usize = 24_000;

#[derive(Deserialize)]
struct Stretch {
    #[serde(default)]
    output: String,
    #[serde(default)]
    size: usize,
}

#[derive(Deserialize)]
struct Located<T> {
    data: T,
}

impl Command {
    fn shell_route(&self, rest: &str) -> String {
        let prefix = if self.agents { "kuvo/agents/" } else { "" };
        format!("{prefix}api/shell/{}{rest}", paths::segment(&self.id))
    }

    fn in_folder(&self, request: Request) -> Request {
        match &self.folder {
            Some(folder) => request.header("x-opencode-directory", paths::query_value(folder)),
            None => request,
        }
    }
}

impl BoxClient {
    /// What runs for `session` besides its turn, each one.
    pub fn session_background(&self, session: &str) -> Result<Background> {
        self.get(&format!("kuvo/work/background/{}", paths::segment(session)))
    }

    /// What runs for `session` besides its turn, each one, now and as it changes (a command past
    /// the counts' limit included).
    pub fn follow_session_background(&self, session: &str) -> Follow<Followed<Background>> {
        let route = format!("kuvo/work/background/{}", paths::segment(session));
        follow_lines(self, format!("{route}/events"))
    }

    /// Stops a command it left running: its agent hears that it ended, with what it printed.
    pub fn stop_command(&self, command: &Command) -> Result<()> {
        let request = command.in_folder(Request::post(format!("kuvo/shell/{}/stop", paths::segment(&command.id)), json!({})));
        let response = self.send(&request)?;
        // (Gone already: it ended as it was stopped.)
        if !response.is_success() && response.status != 404 {
            return Err(Error::Refused(Refusal::from_answer(response.status, &response.body)));
        }
        Ok(())
    }

    /// The end of what `command` has printed: its last [`SHOWN_OUTPUT`] bytes, from the first whole
    /// line in them; with none, all but the character the start cut in two.
    pub fn command_output(&self, command: &Command) -> Output {
        let read = |from: Option<usize>, limit: usize| -> std::result::Result<Stretch, u16> {
            let cursor = from.map(|from| format!("&cursor={from}")).unwrap_or_default();
            let request = command.in_folder(Request::get(command.shell_route(&format!("/output?limit={limit}{cursor}"))));
            let response = self.send(&request).map_err(|_| 0u16)?;
            if !response.is_success() {
                // (The engine's own word that it has no such command, not any 404 on the way.)
                let said = Refusal::from_answer(response.status, &response.body);
                let gone = response.status == 404 && (said.message.starts_with("Shell command not found") || said.message.starts_with("No such command"));
                return Err(if gone { 404 } else { response.status });
            }
            serde_json::from_slice::<Located<Stretch>>(&response.body).map(|located| located.data).map_err(|_| 0)
        };
        let size = match read(None, 1) {
            Ok(stretch) => stretch.size,
            Err(404) => return Output::Ended,
            Err(_) => return Output::Unread,
        };
        let start = size.saturating_sub(SHOWN_OUTPUT);
        match read(Some(start), SHOWN_OUTPUT) {
            Ok(stretch) => Output::Printed(end_of(&stretch.output, start > 0)),
            Err(404) => Output::Ended,
            Err(_) => Output::Unread,
        }
    }
}

/// What's shown of a stretch read from `cut` into the output: from its first whole line, or with
/// none, all but a character the cut left half of.
fn end_of(output: &str, cut: bool) -> String {
    let mut shown = output;
    if cut {
        shown = match output.find(['\n', '\r']) {
            Some(at) if !output[at + 1..].trim_matches(['\n', '\r']).is_empty() => &output[at + 1..],
            _ => output.trim_start_matches('\u{FFFD}'),
        };
    }
    shown.trim_matches(['\n', '\r']).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_cut_at_its_start_shows_from_its_first_whole_line() {
        assert_eq!(end_of("half a line\nwhole one\nlast\n", true), "whole one\nlast");
        assert_eq!(end_of("\u{FFFD}one long line with no end", true), "one long line with no end");
        assert_eq!(end_of("all of it\n", false), "all of it");
    }

    /// The heading is its box's words as sent, whatever its rows say; only a box that sends none
    /// has it made here, of its sessions and not its subagents.
    #[test]
    fn the_sessions_heading_is_the_boxs_or_an_older_boxs_counts() {
        let heading = |words: serde_json::Value, states: &[(&str, bool)]| {
            let sessions: Vec<_> = states.iter().map(|(state, subagent)| json!({ "session": "ses_a", "title": "Look", "state": state, "subagent": subagent })).collect();
            let mut activity = json!({ "working": 0, "asking": 0, "sessions": sessions });
            if !words.is_null() {
                activity["words"] = words;
            }
            let activity: Activity = serde_json::from_value(activity).unwrap();
            let line = |roomy| activity.heading().iter().map(|piece| piece.fitting(roomy)).collect::<String>();
            (line(true), line(false))
        };
        let said = |wide: &str, narrow: &str| (wide.to_owned(), narrow.to_owned());
        let mixed = [("working", false), ("asking", false), ("working", false), ("asking", true)];
        let sent = json!([{ "text": "One needs you", "short": "One", "attention": true }, { "text": ", two busy" }]);
        assert_eq!(heading(sent, &mixed), said("One needs you, two busy", "One, two busy"), "as sent");
        assert_eq!(heading(json!([]), &mixed), said("", ""), "a box that says nothing is drawn saying nothing");

        let none = serde_json::Value::Null;
        assert_eq!(heading(none.clone(), &mixed), said("1 waiting for you · 2 working", "1 waiting · 2 working"), "an older box");
        assert_eq!(heading(none.clone(), &[("working", true)]), said("", ""), "an older box, only subagents");
        assert_eq!(heading(none, &[]), said("", ""), "an older box, none");
    }

    #[test]
    fn a_command_of_the_coding_agents_is_read_through_their_bridge() {
        let background: Background = serde_json::from_str(r#"{"commands":[{"id":"sh_1","command":"npm run dev","started":5,"folder":"/p"},{"id":"sh_2","command":"make","started":6,"agents":true}],"subagents":[{"session":"ses_2","since":4,"title":"Look","asking":true}]}"#).unwrap();
        assert_eq!(background.commands[0].shell_route("/output"), "api/shell/sh_1/output");
        assert_eq!(background.commands[1].shell_route("/output"), "kuvo/agents/api/shell/sh_2/output");
        assert!(background.subagents[0].asking);
    }
}
