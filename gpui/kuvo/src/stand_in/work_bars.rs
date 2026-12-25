//! The stand-in's modes and what runs besides a turn, as a box answers them (PROTOCOL.md,
//! "Approval" and "Work › Background work"): each conversation's mode (this computer's own, Full
//! Access confirmed once here, are `kuvo/approval`'s, which the settings' stand-in keeps and hands
//! in as `here`; the modes themselves are the box's), each command a conversation left running with what it printed, and each subagent
//! at work under it.

use std::collections::{BTreeMap, HashMap};
use std::sync::mpsc::Sender;

use serde_json::{Value, json};

use kuvo_box::background::FINISHED_FIRST;
use kuvo_protocol::approval;

/// This computer's modes, as its box keeps them (`kuvo/approval`); what they're called and which
/// are offered come from the box's own definition (`kuvo_protocol::approval`).
#[derive(Clone, Debug)]
pub struct Here {
    /// Full Access confirmed on this computer.
    pub full_access: bool,
    /// The mode a new conversation starts in: the one picked last.
    pub default: String,
    /// Your other computers may start work here.
    pub other_computers: bool,
}

impl Default for Here {
    fn default() -> Self {
        Here { full_access: false, default: approval::FIRST.to_owned(), other_computers: false }
    }
}

impl Here {
    /// `kuvo/approval`'s answer.
    pub fn answer(&self) -> Value {
        approval::here(self.full_access, &self.default, self.other_computers)
    }
}

#[derive(Default)]
pub struct WorkBars {
    /// Each conversation's mode, as picked.
    pub approvals: HashMap<String, String>,
    /// A coding agent's subagents, by the conversation that started them, whose mode they run with.
    pub parents: HashMap<String, String>,
    /// What runs for each conversation besides its turn: `{commands, subagents}`.
    pub background: BTreeMap<String, Value>,
    /// What each command printed, by its id; one stopped is gone.
    pub printed: HashMap<String, String>,
    /// Commands stopped, in order.
    pub stopped: Vec<String>,
    /// Those following the counts (`kuvo/work/background/events`), one conversation's
    /// (`kuvo/work/background/<session>/events`, with its session) and bots' work (`kuvo/work/events`).
    pub followers: HashMap<u64, Sender<String>>,
    pub session_followers: HashMap<u64, (String, Sender<String>)>,
    pub work_followers: HashMap<u64, Sender<String>>,
    /// When each bot's work last changed.
    pub work_changed: BTreeMap<String, f64>,
    /// It's from before older rows could be read: it counts only those it lists.
    pub counts_listed: bool,
    /// Older rows can't be read now.
    pub pages_fail: bool,
}

/// `rows` after the last a client has (`before=<ms>.<session>`), `time` being each one's place, the
/// latest first: a page of `most`, and whether there are more.
pub fn page(rows: &[Value], time: &str, before: Option<&str>, most: usize) -> (Vec<Value>, bool) {
    let place = |row: &Value| (row[time].as_f64().unwrap_or_default() as u64, row["session"].as_str().unwrap_or_default().to_owned());
    let before = before.and_then(|said| said.split_once('.')).map(|(at, session)| (at.parse().unwrap_or(0), session.to_owned()));
    let mut left: Vec<Value> = rows.iter().filter(|row| before.as_ref().is_none_or(|before| place(row) < *before)).cloned().collect();
    left.sort_by_key(|row| std::cmp::Reverse(place(row)));
    let more = left.len() > most;
    left.truncate(most);
    (left, more)
}

/// What a bot's own conversation's feed carries of its work: its sessions at work, and those that
/// ended (`stand_in::bots::Bots::conversation_work`).
pub type BotWork = Option<(Vec<Value>, Vec<Value>)>;

impl WorkBars {
    /// `session`'s mode as the box shows it, with this computer's (`here`).
    pub fn shown(&self, session: &str, here: &Here) -> Value {
        let picked = self.approvals.get(session).cloned().unwrap_or_else(|| here.default.clone());
        if picked == "fullAccess" && !here.full_access {
            return json!({ "approval": picked, "effective": "askFirst", "held": { "reason": "fullAccessOff", "why": approval::FULL_ACCESS_OFF }, "stored": true, "plan": false, "options": approval::options(false) });
        }
        json!({ "approval": picked, "effective": picked, "stored": true, "plan": false, "options": approval::options(here.full_access) })
    }

    /// How many run for each session, as `kuvo/work/background` counts them.
    pub fn counts(&self) -> Value {
        let mut sessions = serde_json::Map::new();
        for (session, work) in &self.background {
            let (commands, subagents) = (work["commands"].as_array().map_or(0, Vec::len), work["subagents"].as_array().map_or(0, Vec::len));
            if commands + subagents > 0 {
                sessions.insert(session.clone(), json!({ "commands": commands, "subagents": subagents, "tasks": 0, "since": 0 }));
            }
        }
        json!({ "sessions": sessions })
    }

    /// What runs for `session`, each one, as Activity's one feed says it: a bot's conversation
    /// (`bot`) with its bot's sessions at work and those that ended, and whether anything is at work
    /// for it besides its turn (`atWork`), by the box's rule: a command it left running, or a
    /// subagent at work that isn't waiting on you. (What a test gave is said as it gave it.)
    pub fn of(&self, session: &str, bot: BotWork) -> Value {
        let mut work = self.background.get(session).cloned().unwrap_or_else(|| json!({ "commands": [], "subagents": [] }));
        for rows in ["commands", "subagents"] {
            if !work[rows].is_array() {
                work[rows] = json!([]);
            }
        }
        if work.get("atWork").is_none() {
            let busy = !work["commands"].as_array().is_some_and(Vec::is_empty)
                || work["subagents"].as_array().is_some_and(|rows| rows.iter().any(|row| row["asking"] != json!(true)));
            work["atWork"] = json!(busy);
        }
        let (bot_rows, finished) = bot.unwrap_or_default();
        if work.get("finished").is_none() {
            work["finished"] = json!(finished);
        }
        let mut work = self.with_subagent_rows(work, bot_rows);
        let all = work["finished"].as_array().cloned().unwrap_or_default();
        let since = all.iter().filter(|row| row["group"] == "new").count();
        if since > 0 {
            if !work["activity"].is_object() {
                work["activity"] = json!({ "working": 0, "asking": 0, "sessions": [] });
            }
            work["activity"]["endedSinceVisit"] = json!(since);
        }
        let (mut listed, more) = page(&all, "ended", None, FINISHED_FIRST);
        if more {
            // (Its line counts them all; an older box's only those it lists, as the app does.)
            if !self.counts_listed && work["activity"]["line"].is_null() {
                let count = |state: &str| work["activity"]["sessions"].as_array().into_iter().flatten().filter(|row| row["subagent"] != true && row["state"] == state).count();
                let of = kuvo_protocol::section_lines::Sessions { working: count("working"), asking: count("asking"), ended: all.len(),
                    away: work["activity"]["lastSeenSessions"].as_array().map_or(0, Vec::len),
                    failed: all.iter().filter(|row| row["state"] == "failed" && row["acknowledged"] != true).count(),
                    ..Default::default()
                };
                let line = kuvo_protocol::section_lines::sessions(of, 0.).0;
                if !work["activity"].is_object() {
                    work["activity"] = json!({ "working": 0, "asking": 0, "sessions": [] });
                }
                work["activity"]["line"] = json!(line);
            }
            // (One that failed is said from the start, however long ago it was.)
            let ahead: Vec<Value> = all.iter().filter(|row| row["group"] == "failed" && !listed.contains(row)).cloned().collect();
            listed.splice(0..0, ahead);
            work["finished"] = json!(listed);
        }
        work
    }

    /// `work` with its activity: the bot's sessions at work (`bot_rows`), those it was given, then its
    /// subagents, as a box lists them together.
    fn with_subagent_rows(&self, mut work: Value, bot_rows: Vec<Value>) -> Value {
        let subagents = work["subagents"].as_array().cloned().unwrap_or_default();
        if !bot_rows.is_empty() || !subagents.is_empty() {
            // (One list: a bot's session it was given already is listed once.)
            let given = work["activity"]["sessions"].as_array().cloned().unwrap_or_default();
            let mut sessions: Vec<Value> = bot_rows.into_iter().filter(|row| !given.iter().any(|each| each["session"] == row["session"])).collect();
            sessions.extend(given);
            sessions.extend(subagents.iter().map(|row| {
                let mut activity = json!({
                    "session": row["session"], "title": row["title"].as_str().unwrap_or("Subagent"),
                    "state": if row["asking"] == true { "asking" } else { "working" }, "subagent": true,
                });
                if let Some(provider) = row["provider"].as_str() { activity["provider"] = json!(provider); }
                activity
            }));
            let asking = sessions.iter().filter(|row| row["state"] == "asking").count();
            if !work["activity"].is_object() {
                work["activity"] = json!({});
            }
            let activity = &mut work["activity"];
            (activity["working"], activity["asking"]) = (json!(sessions.len() - asking), json!(asking));
            activity["sessions"] = json!(sessions);
        }
        work
    }

    /// The counts' followers, and each conversation's, hear them as they are now (`bot`: what a
    /// bot's own conversation carries of its work).
    pub fn changed(&mut self, bot: &dyn Fn(&str) -> BotWork) {
        let line = self.counts().to_string();
        self.followers.retain(|_, sender| sender.send(line.clone()).is_ok());
        let lines: Vec<(u64, String)> = self.session_followers.iter().map(|(id, (session, _))| (*id, self.of(session, bot(session)).to_string())).collect();
        for (id, line) in lines {
            if self.session_followers.get(&id).is_some_and(|(_, sender)| sender.send(line).is_err()) {
                self.session_followers.remove(&id);
            }
        }
    }

    /// What it answers of `route`, if it's one of these.
    pub fn answer(&mut self, method: &str, route: &str, body: &Value, folder: Option<&str>, here: &mut Here) -> Option<(u16, Value)> {
        let segments: Vec<&str> = route.split('/').collect();
        Some(match (method, segments.as_slice()) {
            ("GET", ["kuvo", "sessions", session, "approval"]) => match self.parents.get(*session) {
                // (A subagent: its conversation's, which is changed there.)
                Some(parent) => {
                    let mut shown = self.shown(parent, here);
                    shown["parent"] = json!(parent);
                    (200, shown)
                }
                None => (200, self.shown(session, here)),
            },
            ("PUT", ["kuvo", "sessions", session, "approval"]) => {
                let Some(picked) = body.get("approval").and_then(Value::as_str).filter(|mode| approval::offered(mode).is_some()) else {
                    return Some((400, json!({ "message": "That isn't a mode." })));
                };
                if picked == "fullAccess" && !here.full_access {
                    return Some((409, json!({ "message": "Full Access isn’t on for this computer.", "reason": "fullAccessOff" })));
                }
                self.approvals.insert((*session).to_owned(), picked.to_owned());
                // (The last picked is what a new one starts with.)
                here.default = picked.to_owned();
                (200, self.shown(session, here))
            }
            ("GET", ["kuvo", "work", "background"]) => (200, self.counts()),
            ("POST", ["kuvo", "shell", id, "stop"]) => {
                let id = (*id).to_owned();
                let mut found = false;
                for work in self.background.values_mut() {
                    if let Some(commands) = work["commands"].as_array_mut() {
                        let before = commands.len();
                        commands.retain(|command| command["id"] != json!(id));
                        found |= commands.len() != before;
                    }
                }
                if !found {
                    return Some((404, json!({ "message": "No such command." })));
                }
                self.printed.remove(&id);
                self.stopped.push(id);
                // (Its followers hear it from the stand-in, which knows the bots: `background_changed`.)
                (200, json!({ "stopped": "signal" }))
            }
            ("GET", ["api", "shell", id, "output"]) | ("GET", ["kuvo", "agents", "api", "shell", id, "output"]) => {
                // (Known only in its own folder, as the engine knows it.)
                let known = self.background.values().flat_map(|work| work["commands"].as_array().cloned().unwrap_or_default()).find(|command| command["id"] == json!(id));
                match (known, self.printed.get(*id)) {
                    (Some(command), Some(printed)) if command["folder"].as_str() == folder || command["agents"] == json!(true) => {
                        (200, json!({ "location": { "directory": folder }, "data": { "output": printed, "cursor": printed.len(), "size": printed.len() } }))
                    }
                    _ => (404, json!({ "message": "Shell command not found" })),
                }
            }
            _ => return None,
        })
    }
}
