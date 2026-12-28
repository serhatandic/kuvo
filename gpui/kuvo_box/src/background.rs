//! What runs for a conversation besides its own turn (PROTOCOL.md, "Work › Background work"), for the
//! bars over its composer: each command it left running and each subagent at work under it, as the
//! box lists them (`kuvo/work/background/<session>`), read again as the box says it changed
//! (`kuvo/work/background/events`). A command's output is read and it's stopped where it runs.


use serde::Deserialize;
use serde_json::json;

use crate::bots::{WorkSession, WorkState};
use crate::section_lines::{self, SectionLine};
use crate::error::{Error, Refusal, Result};
use crate::follow::Followed;
use crate::paths;
use crate::transport::Request;
use crate::{BoxClient, Follow};

/// The older rows of Activity's lists are read a page at a time.
pub const PAGES: &str = "work.finished.pages";
/// How many ended sessions a box lists at once; one without [`PAGES`] says of no others.
pub const FINISHED_FIRST: usize = 60;

/// The last row held of a list that's read on from it: its time (ms) and its session.
pub type Before = (u64, String);

/// `before` as a box reads it.
pub(crate) fn before(before: Option<&Before>) -> String {
    before.map(|(at, session)| format!("before={at}.{}", paths::query_value(session))).unwrap_or_default()
}

/// More of a bot's sessions that ended, the latest started first.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct FinishedPage {
    pub finished: Vec<WorkSession>,
    /// There are others after these.
    pub more: bool,
}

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
    /// What it's called, as its box says it: what its agent said it's for, or how it starts
    /// ([`Command::title`]).
    #[serde(default)]
    title: Option<String>,
    /// How long it has run, as its box words it: "24m".
    #[serde(default, rename = "startedShort")]
    pub started_short: Option<String>,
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
    /// Its sessions (not its subagents) on one line ([`Background::sessions_line`]).
    #[serde(default)]
    line: Option<SectionLine>,
    /// Which computers can't be reached, as its box words it: "windows-pc last seen 2h ago".
    #[serde(default, rename = "awayWords")]
    pub away_words: Option<String>,
    /// How many of its bot's sessions ended since you last looked at it, but those that failed.
    #[serde(default, rename = "endedSinceVisit")]
    pub ended_since_visit: usize,
    pub sessions: Vec<ActivitySession>,
    #[serde(default, rename = "lastSeenSessions")]
    pub last_seen_sessions: Vec<LastSeenSession>,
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
    /// How long it has been at work, as its box words it: "12m".
    #[serde(default, rename = "sinceShort")]
    pub since_short: Option<String>,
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
    /// Its commands on one line ([`Background::commands_line`]).
    #[serde(default, rename = "commandsLine")]
    commands_line: Option<SectionLine>,
}

impl Background {
    /// Its sessions on one line, as its box says it.
    pub fn sessions_line(&self, now: f64) -> SectionLine {
        // COMPAT(2027-03-11): an older box says no line: worded here by the box's own rule. Goes with the app's other old-box fallbacks.
        self.activity.as_ref().and_then(|activity| activity.line.clone()).unwrap_or_else(|| {
            let rows = || self.activity.iter().flat_map(|activity| &activity.sessions).filter(|row| !row.subagent);
            let asking = rows().filter(|row| row.state == WorkState::Asking).count();
            section_lines::sessions(section_lines::Sessions {
                working: rows().count() - asking,
                asking,
                away: self.activity.iter().flat_map(|activity| &activity.last_seen_sessions).filter(|seen| !seen.row.subagent).count(),
                failed: self.finished.iter().filter(|session| session.failed_unseen()).count(),
                ended: self.finished.len(),
                last_ended: self.finished.iter().filter_map(|session| session.ended).max_by(f64::total_cmp),
                unheard: self.activity.as_ref().is_some_and(|activity| !activity.pending_computers.is_empty()),
            }, now).0
        })
    }

    /// How many of its bot's sessions ended, those `finished` leaves out too.
    pub fn ended(&self, now: f64) -> usize {
        let rows = self.activity.iter().flat_map(|activity| activity.sessions.iter().chain(activity.last_seen_sessions.iter().map(|seen| &seen.row)));
        self.sessions_line(now).count.saturating_sub(rows.filter(|row| !row.subagent).count()).max(self.finished.len())
    }

    /// Its commands on one line, as its box says it.
    pub fn commands_line(&self, now: f64) -> SectionLine {
        // COMPAT(2027-03-11): an older box says no line: worded here by the box's own rule. Goes with the app's other old-box fallbacks.
        self.commands_line.clone().unwrap_or_else(|| {
            let titles: Vec<(String, f64)> = self.commands.iter().map(|command| (command.title(), command.started)).collect();
            section_lines::commands(&titles.iter().map(|(title, started)| (title.as_str(), *started)).collect::<Vec<_>>(), now).0
        })
    }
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
    /// What it's called.
    pub fn title(&self) -> String {
        // COMPAT(2027-03-11): an older box sends only the command. Goes with the app's other old-box fallbacks.
        self.title.clone().unwrap_or_else(|| section_lines::command_title(None, &self.command))
    }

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
        crate::follow::follow_lines_saying_unready(self, format!("{route}/events?changes=fields"))
    }

    /// The next of `session`'s bot's ended sessions after `last`, only those with `find` in their
    /// titles where it's given ([`PAGES`]).
    pub fn finished_sessions(&self, session: &str, last: Option<&Before>, find: Option<&str>) -> Result<FinishedPage> {
        let find = find.map(|find| format!("&find={}", paths::query_value(find))).unwrap_or_default();
        self.get(&format!("kuvo/work/background/{}/finished?{}{find}", paths::segment(session), before(last)))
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
            crate::client::read::<Located<Stretch>>(&request, &response).map(|located| located.data).map_err(|_| 0)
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

    /// Each line is its box's as sent, whatever its rows say; only a box that sends none has them
    /// made here, of its sessions and not its subagents, by the box's own rule.
    #[test]
    fn the_lines_are_the_boxs_or_made_for_an_older_box() {
        let words = |line: SectionLine| (line.words.iter().map(|piece| piece.text.as_str()).collect::<String>(), line.count);
        let mut feed = json!({
            "commands": [{ "id": "sh_1", "command": "tail -f\n  merge.log", "started": 60_000. }],
            "finished": [{ "session": "ses_e", "state": "failed" }, { "session": "ses_f", "state": "finished" }],
            "activity": {
                "working": 2, "asking": 1,
                "sessions": [
                    { "session": "ses_a", "title": "A", "state": "working" },
                    { "session": "ses_b", "title": "B", "state": "asking" },
                    { "session": "ses_c", "title": "C", "state": "working", "subagent": true }
                ],
                "lastSeenSessions": [{ "session": "ses_d", "title": "D", "state": "working", "lastSeen": 1. }]
            }
        });
        let older: Background = serde_json::from_value(feed.clone()).unwrap();
        assert_eq!(words(older.sessions_line(180_000.)), ("1 waiting on you, 1 failed, 1 at work, 1 away".into(), 5));
        assert_eq!(words(older.commands_line(180_000.)), ("tail -f, 2m".into(), 1));

        feed["activity"]["line"] = json!({ "words": [{ "text": "As its box says" }], "count": 9 });
        feed["commandsLine"] = json!({ "words": [], "count": 0 });
        feed["commands"][0]["title"] = json!("Follow the merge log");
        let sent: Background = serde_json::from_value(feed).unwrap();
        assert_eq!(words(sent.sessions_line(0.)), ("As its box says".into(), 9));
        assert_eq!((older.ended(0.), sent.ended(0.)), (2, 6), "all but the three listed as not ended");
        assert_eq!(words(sent.commands_line(0.)), (String::new(), 0));
        assert_eq!(sent.commands[0].title(), "Follow the merge log");
    }

    #[test]
    fn a_command_of_the_coding_agents_is_read_through_their_bridge() {
        let background: Background = serde_json::from_str(r#"{"commands":[{"id":"sh_1","command":"npm run dev","started":5,"folder":"/p"},{"id":"sh_2","command":"make","started":6,"agents":true}],"subagents":[{"session":"ses_2","since":4,"title":"Look","asking":true}]}"#).unwrap();
        assert_eq!(background.commands[0].shell_route("/output"), "api/shell/sh_1/output");
        assert_eq!(background.commands[1].shell_route("/output"), "kuvo/agents/api/shell/sh_2/output");
        assert!(background.subagents[0].asking);
    }
}
