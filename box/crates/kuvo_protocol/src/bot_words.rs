//! What a bot's row says: its line (what it's doing), the mark beside its name, its model, and
//! which of an edit's refusals say all there is to say. The box puts them on its answer as it
//! makes it, from the row's own facts: one another computer told it of is worded here too, so it
//! reads the same whatever version that computer runs. Nothing here is saved or told to a peer.
//! An app words a row by the same rule where an older box sent it none.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::display_words::{AT_WORK, WAITING_ON_YOU, age};

/// The sessions choice on a bot's move card and in the app's Move dialog.
pub fn take_sessions(count: usize, staying: usize) -> String {
    match (count.saturating_sub(staying), count) {
        (_, 1) => "Also take its session".into(),
        (go, count) if go > 0 && go < count => format!("Also take {go} of its {count} sessions"),
        (_, count) => format!("Also take its {count} sessions"),
    }
}

/// What a bot with no name is refused with.
pub const NEEDS_NAME: &str = "A bot needs a name.";
/// What a change to a bot on its way to another computer is refused with.
pub const MOVING: &str = "It’s moving to another computer. Try again once it’s there.";
const DELETE_WHILE_MOVING: (&str, &str) = ("This bot is moving to ", ". You can delete it once the move finishes.");

/// What Delete is refused with while a bot is on its way to `computer`.
pub fn deleting_while_moving(computer: &str) -> String {
    format!("{}{computer}{}", DELETE_WHILE_MOVING.0, DELETE_WHILE_MOVING.1)
}
pub const SHORTEN_JOB: &str = "Shorten Job to 200 characters or fewer.";
pub const SHORTEN_INSTRUCTIONS: &str = "Shorten Instructions to 8,000 characters or fewer.";

/// An inline edit kept as a draft when the bot's computer became unavailable.
pub fn unsaved_edit(field: &str, submit: &str) -> String {
    format!("{field} wasn’t saved. Press {submit} in that field to try again.")
}

/// A refusal's `reason` where its message says what's wrong with the change and what to do.
pub const EXPLAINED: &str = "explained";

/// Whether a refused change's message is the whole of what to show for it.
pub fn explains(message: &str) -> bool {
    [NEEDS_NAME, MOVING, SHORTEN_JOB, SHORTEN_INSTRUCTIONS].contains(&message)
        || message.strip_prefix(DELETE_WHILE_MOVING.0).is_some_and(|rest| rest.ends_with(DELETE_WHILE_MOVING.1))
}

/// What a bot's row says under its name. None: its job.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    pub words: String,
    /// The part of `words` that waits on you (where it first stands in them).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<String>,
    /// It says a wake-up started it: only while the box is heard.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waking: bool,
    /// With `waking`, what it says once the box isn't heard. None: its job.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept: Option<String>,
}

/// Which mark a row has. A client draws none for one a newer box names.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MarkKind {
    NeedsYou,
    Unread,
    AtWork,
    Wake,
    Blocked,
    /// It waits for one of its own to answer: nobody works.
    Waits,
    Offline,
    ChangeWaiting,
    ChangeRefused,
    #[default]
    #[serde(other)]
    Other,
}

/// The mark beside a bot's name, and what it means.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mark {
    pub kind: MarkKind,
    pub words: String,
    /// The time beside a `wake` mark ("3h").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short: Option<String>,
}

/// What a bot is doing, as its computer said it (`now`).
#[derive(Debug, Clone, Copy, Default)]
pub struct Doing<'a> {
    pub state: &'a str,
    pub working: u64,
    pub asking: u64,
    pub waking: bool,
    pub blocked_by: Option<&'a str>,
    /// When the newest of its sessions last changed (ms), with none at work or asking.
    pub finished: Option<f64>,
}

/// A bot on one of your other computers: which, and how it stands with this one.
#[derive(Debug, Clone, Copy, Default)]
pub struct There<'a> {
    pub computer: &'a str,
    pub away: bool,
    /// A change or a delete is held here for it.
    pub waiting: bool,
    /// Its computer refused a change, lately.
    pub refused: bool,
}

/// The facts a row is worded from.
#[derive(Debug, Clone, Copy, Default)]
pub struct Row<'a> {
    pub doing: Option<Doing<'a>>,
    pub paused: bool,
    pub unfinished: bool,
    /// Its next wake as it's worded: `wakesShort`, `wakesWords`.
    pub wake: Option<(&'a str, &'a str)>,
    /// None for one that lives on the box asked.
    pub there: Option<There<'a>>,
}

impl Doing<'_> {
    /// In words, what waits on you first: "1 waiting on you · 1 at work", "Waiting on you", "2 at
    /// work"; stopped, why; with none of them, how long ago it last did anything. With when the
    /// words next change (ms).
    fn line(&self, at: f64) -> Option<(Line, Option<i64>)> {
        let quiet = |words: String| Line { words, ..Line::default() };
        if self.state == "needsYou" && self.asking == 0 {
            let words = "Needs a sign-in".to_owned();
            return Some((Line { waiting: Some(words.clone()), ..quiet(words) }, None));
        }
        if self.state == "blocked" {
            let why = if self.blocked_by == Some("limit") { "Hit a usage limit" } else { "Stopped on an error" };
            return Some((quiet(why.into()), None));
        }
        let line = match (self.working, self.asking) {
            (0, 0) => {
                let last = age(self.finished?, at)?;
                return Some((quiet(format!("Last active {}", last.words)), last.changes_at));
            }
            (working, 0) => quiet(format!("{working} at work")),
            (0, _) => Line { waiting: Some(WAITING_ON_YOU.into()), ..quiet(WAITING_ON_YOU.into()) },
            (working, asking) => {
                let waiting = format!("{asking} waiting on you");
                Line { words: format!("{waiting} · {working} at work"), waiting: Some(waiting), ..Line::default() }
            }
        };
        Some((line, None))
    }

    fn mark(&self) -> Option<Mark> {
        let (kind, words) = if self.asking > 0 || self.state == "needsYou" {
            (MarkKind::NeedsYou, WAITING_ON_YOU)
        } else if self.state == "blocked" {
            (MarkKind::Blocked, "Blocked")
        } else if self.working > 0 || matches!(self.state, "working" | "thinking") {
            (MarkKind::AtWork, AT_WORK)
        } else if self.state == "done" {
            // It finished something you haven't opened yet.
            (MarkKind::Unread, "New reply")
        } else {
            return None;
        };
        Some(mark(kind, words))
    }
}

/// What a group chat's mark is worked out from: the same marks as a bot's, in the same order.
#[derive(Debug, Clone, Copy, Default)]
pub struct Chat {
    /// It waits on you: an ask of one of its bots, or your first message.
    pub asking: bool,
    /// Its members are at it now.
    pub working: bool,
    /// Something was said since you looked.
    pub unread: bool,
    /// It waits for one of its members, who isn't at it yet.
    pub waiting: bool,
    /// Its computer can't be reached: what it was doing isn't known to go on.
    pub away: bool,
}

impl Chat {
    pub fn mark(self) -> Option<Mark> {
        let now = self.asking || self.working || self.waiting;
        let (kind, words) = if now && self.away {
            (MarkKind::Offline, "Offline")
        } else if self.asking {
            (MarkKind::NeedsYou, WAITING_ON_YOU)
        } else if self.working {
            (MarkKind::AtWork, AT_WORK)
        } else if self.unread {
            (MarkKind::Unread, "New reply")
        } else if self.waiting {
            (MarkKind::Waits, "Waiting for a member")
        } else {
            return None;
        };
        Some(mark(kind, words))
    }
}

fn mark(kind: MarkKind, words: impl Into<String>) -> Mark {
    Mark { kind, words: words.into(), short: None }
}

impl There<'_> {
    fn name(&self) -> &str {
        if self.computer.trim().is_empty() { "another computer" } else { self.computer }
    }
}

impl Row<'_> {
    /// What it says under its name at `at` (ms), and when those words next change with nothing
    /// else changing (ms).
    pub fn line(&self, at: f64) -> (Option<Line>, Option<i64>) {
        let plain = |words: String| (Some(Line { words, ..Line::default() }), None);
        let doing = |doing: Option<Doing<'_>>| doing.and_then(|doing| doing.line(at)).unzip();
        let Some(there) = &self.there else {
            let kept = if self.unfinished { plain("Unfinished".into()) } else { let (line, next) = doing(self.doing); (line, next.flatten()) };
            return match &self.doing {
                Some(now) if now.waking && now.asking == 0 && now.state != "blocked" => {
                    let line = Line { words: "Waking up…".into(), waking: true, kept: kept.0.map(|line| line.words), waiting: None };
                    (Some(line), kept.1)
                }
                _ => kept,
            };
        };
        let computer = there.name();
        if there.waiting {
            return plain(format!("Waiting for {computer}"));
        }
        if there.refused {
            return plain(format!("{computer} didn’t take a change"));
        }
        if self.unfinished {
            return plain("Unfinished".into());
        }
        // (Its computer away, what it last said isn't now: only where it lives.)
        match doing(self.doing.filter(|_| !there.away)) {
            (Some(line), next) => (Some(Line { words: format!("{} · {computer}", line.words), ..line }), next.flatten()),
            (None, _) => plain(format!("On {computer}")),
        }
    }

    /// The mark beside its name.
    pub fn mark(&self) -> Option<Mark> {
        if let Some(there) = &self.there {
            if there.away {
                return Some(mark(MarkKind::Offline, "Offline"));
            }
            if there.refused {
                return Some(mark(MarkKind::ChangeRefused, format!("Change declined on {}", there.name())));
            }
        }
        self.doing.and_then(|doing| doing.mark().or_else(|| self.wakes(doing.waking))).or_else(|| {
            let there = self.there.as_ref().filter(|there| there.waiting)?;
            Some(mark(MarkKind::ChangeWaiting, format!("Waiting for {}", there.name())))
        })
    }

    fn wakes(&self, waking: bool) -> Option<Mark> {
        // (Once due, it's no longer ahead.)
        let (short, words) = self.wake.filter(|(_, words)| !waking && !self.paused && *words != "due now")?;
        Some(Mark { short: Some(short.to_owned()), ..mark(MarkKind::Wake, format!("Wakes {words}")) })
    }
}

/// Puts `line` and `mark` on a row of `kuvo/bots`, its wake already worded; `elsewhere` for one
/// on another computer. When its words next change with nothing else changing (ms).
pub fn word(row: &mut Value, elsewhere: bool, at: f64) -> Option<i64> {
    let said = |name: &str| row[name] == true;
    let now = &row["now"];
    let facts = Row {
        doing: now.is_object().then(|| Doing {
            state: now["state"].as_str().unwrap_or_default(),
            working: now["working"].as_u64().unwrap_or(0),
            asking: now["asking"].as_u64().unwrap_or(0),
            waking: now["waking"] == true,
            blocked_by: now["blockedBy"].as_str(),
            finished: now["finished"].as_f64(),
        }),
        paused: said("paused"),
        unfinished: said("unfinished"),
        wake: row["wakesShort"].as_str().zip(row["wakesWords"].as_str()),
        there: elsewhere.then(|| There {
            computer: row["computer"].as_str().unwrap_or_default(),
            away: said("away"),
            waiting: said("waiting"),
            refused: said("refused"),
        }),
    };
    let ((line, next), mark) = (facts.line(at), facts.mark());
    // Keep the activity line for older clients. Only offer a reply as
    // subtitle when nothing more important needs this space.
    let show_reply = !facts.unfinished && !said("updating")
        && !facts.there.is_some_and(|t| t.away || t.refused || t.waiting)
        && facts.doing.is_some_and(|d| d.asking == 0 && !matches!(d.state, "blocked" | "needsYou" | "offline"));
    let fields = row.as_object_mut()?;
    if !show_reply {
        fields.remove("lastReply");
    }
    for (name, value) in [("line", line.map(|line| json!(line))), ("mark", mark.map(|mark| json!(mark)))] {
        match value {
            Some(value) => fields.insert(name.into(), value),
            None => fields.remove(name),
        };
    }
    next
}

/// A model and the effort it runs at: "Opus 5.5 · High", "Opus 5.5 · Default" at its own, and its
/// name alone where it has no efforts to pick from.
pub fn model(name: &str, effort: Option<&str>, has_efforts: bool) -> String {
    match effort {
        Some(effort) => format!("{name} · {}", effort_title(effort)),
        None if has_efforts => format!("{name} · Default"),
        None => name.to_owned(),
    }
}

/// What a bot's model says where its provider's models are known and it isn't one of them.
pub const NO_MODEL_THERE: &str = "Model unavailable";
/// What a bot without a model says.
pub const NO_MODEL: &str = "None";

/// An effort's name as it's shown ("xhigh" is "Extra").
pub fn effort_title(id: &str) -> String {
    match id.to_lowercase().as_str() {
        "xhigh" | "x-high" | "extra-high" | "extra_high" | "extrahigh" => "Extra".into(),
        "max" | "maximum" => "Max".into(),
        "none" | "off" => "Off".into(),
        _ => {
            let mut chars = id.chars();
            chars.next().map(|first| first.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
        }
    }
}

/// The effort said beside a model's name: the one picked, else the one it runs at. None while it's
/// left to the model, whose name says it all.
pub fn effort_beside(picked: Option<&str>, runs_at: Option<&str>) -> Option<String> {
    let named = |level: &&str| !matches!(level.trim(), "" | "default");
    picked.filter(named).or(runs_at.filter(named)).map(effort_title)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: f64 = 3_600_000.;
    const AT: f64 = 1_800_000_000_000.;

    #[test]
    fn an_effort_is_said_beside_a_model_only_when_its_known() {
        assert_eq!(effort_beside(Some("xhigh"), Some("low")), Some(effort_title("xhigh")));
        assert_eq!(effort_beside(None, Some("high")), Some(effort_title("high")));
        assert_eq!(effort_beside(Some("default"), Some("high")), Some(effort_title("high")));
        assert_eq!(effort_beside(Some("default"), None), None);
        assert_eq!(effort_beside(Some(""), Some("default")), None);
    }

    /// A row worded as the box answers it: its line's words, then its mark's kind and words.
    fn said(mut row: Value, elsewhere: bool) -> (Value, Value) {
        word(&mut row, elsewhere, AT);
        (row["line"].clone(), row["mark"].clone())
    }

    fn here(now: Value) -> (Value, Value) {
        said(json!({ "now": now }), false)
    }

    #[test]
    fn a_reply_yields_to_attention_and_offline_marks_without_replacing_the_activity_line() {
        for elsewhere in [false, true] {
            let mut row = json!({"computer":"Studio", "now":{"state":"working","working":1}, "lastReply":"Ready."});
            word(&mut row, elsewhere, AT);
            assert_eq!(row["lastReply"], "Ready.");
            assert_eq!(row["mark"]["kind"], "atWork");
            assert_eq!(row["line"]["words"], if elsewhere { "1 at work · Studio" } else { "1 at work" });
            for now in [json!({"state":"blocked"}), json!({"state":"needsYou"}), json!({"working":1,"asking":1})] {
                let mut urgent = row.clone();
                urgent["now"] = now;
                word(&mut urgent, elsewhere, AT);
                assert!(urgent.get("lastReply").is_none());
            }
            if elsewhere {
                row["away"] = json!(true);
                word(&mut row, true, AT);
                assert_eq!(row["mark"]["kind"], "offline");
                assert!(row.get("lastReply").is_none());
            }
        }
    }

    #[test]
    fn a_group_chat_is_marked_as_a_bot_is() {
        let kind = |chat: Chat| chat.mark().map(|mark| (mark.kind, mark.words));
        let all = Chat { asking: true, working: true, unread: true, waiting: true, away: false };
        assert_eq!(kind(all), Some((MarkKind::NeedsYou, "Waiting on you".into())));
        assert_eq!(kind(Chat { asking: false, ..all }), Some((MarkKind::AtWork, "At work".into())));
        assert_eq!(kind(Chat { unread: true, waiting: true, ..Chat::default() }), Some((MarkKind::Unread, "New reply".into())));
        assert_eq!(kind(Chat { waiting: true, ..Chat::default() }), Some((MarkKind::Waits, "Waiting for a member".into())));
        assert_eq!(kind(Chat::default()), None);
        // Its computer away: what it was doing isn't said to go on; what you haven't read is.
        assert_eq!(kind(Chat { away: true, ..all }), Some((MarkKind::Offline, "Offline".into())));
        assert_eq!(kind(Chat { away: true, unread: true, ..Chat::default() }), Some((MarkKind::Unread, "New reply".into())));
        assert_eq!(kind(Chat { away: true, ..Chat::default() }), None);
    }

    #[test]
    fn a_bot_here_says_what_its_doing_and_is_marked_for_it() {
        let cases = [
            (json!({"working": 1, "asking": 1, "state": "needsYou"}), json!({"words": "1 waiting on you · 1 at work", "waiting": "1 waiting on you"}), json!({"kind": "needsYou", "words": "Waiting on you"})),
            (json!({"working": 0, "asking": 2, "state": "needsYou"}), json!({"words": "Waiting on you", "waiting": "Waiting on you"}), json!({"kind": "needsYou", "words": "Waiting on you"})),
            (json!({"working": 2, "asking": 0, "state": "thinking"}), json!({"words": "2 at work"}), json!({"kind": "atWork", "words": "At work"})),
            (json!({"working": 0, "asking": 0, "state": "blocked", "blockedBy": "limit"}), json!({"words": "Hit a usage limit"}), json!({"kind": "blocked", "words": "Blocked"})),
            (json!({"working": 0, "asking": 0, "state": "blocked", "blockedBy": "error"}), json!({"words": "Stopped on an error"}), json!({"kind": "blocked", "words": "Blocked"})),
            (json!({"working": 0, "asking": 0, "state": "done", "finished": AT - 3.5 * HOUR}), json!({"words": "Last active 3h ago"}), json!({"kind": "unread", "words": "New reply"})),
            (json!({"working": 0, "asking": 0, "state": "idle", "finished": AT}), json!({"words": "Last active just now"}), Value::Null),
            // With no session of its own listed: its job, and no mark.
            (json!({"working": 0, "asking": 0, "state": "asleep"}), Value::Null, Value::Null),
        ];
        for (now, line, mark) in cases {
            assert_eq!(here(now.clone()), (line, mark), "{now}");
        }
    }

    #[test]
    fn a_wake_up_shows_while_its_ahead_and_what_it_started_only_while_its_fresh() {
        let wakes = |more: Value| {
            let mut row = json!({"now": {"working": 0, "asking": 0, "state": "idle"}, "wakesShort": "3h", "wakesWords": "in 3h"});
            row.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            said(row, false).1
        };
        assert_eq!(wakes(json!({})), json!({"kind": "wake", "words": "Wakes in 3h", "short": "3h"}));
        assert_eq!(wakes(json!({"paused": true})), Value::Null);
        assert_eq!(wakes(json!({"wakesShort": "now", "wakesWords": "due now"})), Value::Null);
        // The turn it started: said so, with what to say once the box isn't heard.
        let waking = here(json!({"working": 1, "asking": 0, "state": "working", "waking": true}));
        assert_eq!(waking.0, json!({"words": "Waking up…", "waking": true, "kept": "1 at work"}));
        assert_eq!(waking.1["kind"], "atWork");
        let asks = here(json!({"working": 0, "asking": 1, "state": "needsYou", "waking": true}));
        assert_eq!(asks.0["words"], "Waiting on you", "what waits on you is said first");
    }

    #[test]
    fn a_bot_elsewhere_names_its_computer_and_whats_held_or_refused() {
        let there = |more: Value| {
            let mut row = json!({"computer": "lab", "now": {"working": 1, "asking": 1, "state": "needsYou"}});
            row.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            let (line, mark) = said(row, true);
            (line["words"].as_str().unwrap().to_owned(), mark["kind"].as_str().unwrap_or_default().to_owned(), mark["words"].as_str().unwrap_or_default().to_owned())
        };
        let is = |line: &str, kind: &str, words: &str| (line.to_owned(), kind.to_owned(), words.to_owned());
        assert_eq!(there(json!({})), is("1 waiting on you · 1 at work · lab", "needsYou", "Waiting on you"));
        assert_eq!(there(json!({"away": true})), is("On lab", "offline", "Offline"), "what it last said isn't now");
        assert_eq!(there(json!({"refused": true})), is("lab didn’t take a change", "changeRefused", "Change declined on lab"));
        assert_eq!(there(json!({"waiting": true})), is("Waiting for lab", "needsYou", "Waiting on you"));
        assert_eq!(there(json!({"waiting": true, "now": null})), is("Waiting for lab", "changeWaiting", "Waiting for lab"));
        assert_eq!(there(json!({"unfinished": true, "now": null})), is("Unfinished", "", ""));
        // One no computer lists any more has no name for where it was.
        assert_eq!(there(json!({"computer": "", "now": null})), is("On another computer", "", ""));
        // A computer from before any of this tells only counts and a state.
        assert_eq!(there(json!({"now": {"working": 2, "asking": 0}})), is("2 at work · lab", "atWork", "At work"));
    }

    #[test]
    fn a_line_says_when_its_age_next_changes() {
        let mut row = json!({"now": {"working": 0, "asking": 0, "state": "idle", "finished": AT - 3.5 * HOUR}});
        assert_eq!(word(&mut row, false, AT), Some((AT + 0.5 * HOUR) as i64));
        let mut at_work = json!({"now": {"working": 1, "asking": 0, "state": "working"}});
        assert_eq!(word(&mut at_work, false, AT), None);
        // Worded again with nothing to say, the old words go.
        row["now"] = json!({"working": 0, "asking": 0, "state": "idle"});
        word(&mut row, false, AT);
        assert!(row.get("line").is_none() && row.get("mark").is_none(), "{row}");
    }

    #[test]
    fn deleting_a_moving_bot_is_refused_in_words_the_app_shows_whole() {
        let words = deleting_while_moving("Mini");
        assert_eq!(words, "This bot is moving to Mini. You can delete it once the move finishes.");
        assert!(explains(&words));
        assert!(!explains("This bot is moving to Mini."));
    }

    #[test]
    fn a_model_is_said_with_the_effort_it_runs_at() {
        assert_eq!(model("Opus 5.5", Some("xhigh"), true), "Opus 5.5 · Extra");
        assert_eq!(model("Opus 5.5", None, true), "Opus 5.5 · Default");
        assert_eq!(model("Haiku 5.5", None, false), "Haiku 5.5");
        assert_eq!(["low", "max", "none", "medium"].map(effort_title), ["Low", "Max", "Off", "Medium"]);
    }
}
