//! What each bot here is doing now (PROTOCOL.md, "What a bot is doing now"): what its sessions
//! come to, the one state it's in, and since when, as this resident saw it change. The state is
//! the bot's own work, which its face acts out; its sessions' work is only counted.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;
use serde_json::Value;

/// How far off a bot's next wake-up is for it to be asleep (ms).
pub const ASLEEP_AFTER: i64 = 12 * 3_600_000;
/// How long a bot worked for its finish to be told as long work's (ms).
pub const LONG_WORK: i64 = 5 * 60_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Idle,
    Working,
    Thinking,
    NeedsYou,
    Blocked,
    Done,
    Asleep,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BlockedBy {
    Error,
    Limit,
}

/// What a bot's own turn is doing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Own {
    Working,
    Thinking,
}

/// What a bot's sessions come to: `now` but its state.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Counts {
    pub working: u64,
    pub asking: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waking: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked: Option<u64>,
    #[serde(rename = "blockedBy", skip_serializing_if = "Option::is_none")]
    pub blocked_by: Option<BlockedBy>,
    /// All that needs you is an OK, not an answer.
    #[serde(rename = "asksOk", skip_serializing_if = "Option::is_none")]
    pub asks_ok: Option<bool>,
    /// Its own conversation's steps fail one after the other, or its model doesn't answer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failing: Option<bool>,
    #[serde(skip)]
    pub unseen: Option<i64>,
    /// Its own conversation's turn, while it runs.
    #[serde(skip)]
    pub own: Option<Own>,
    /// Whether what you haven't read is its own conversation's too, not only a session's.
    #[serde(skip)]
    pub own_unseen: bool,
}

/// What the box knows of a bot beside its sessions: whether its wake-ups are paused, and its
/// next one (seconds since 1970).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rest {
    pub paused: bool,
    pub wakes: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Now {
    #[serde(flatten)]
    pub counts: Counts,
    pub state: State,
    pub since: i64,
    /// Done, after work that took a while: what a client makes more of.
    #[serde(rename = "longWork", skip_serializing_if = "Option::is_none")]
    pub long_work: Option<bool>,
}

fn number(value: &Value) -> Option<i64> {
    value.as_f64().map(|value| value as i64)
}

/// A session's facts as `counts` reads them: a row of the session list, or its facts as JSON.
pub trait Facts {
    fn fact(&self, name: &str) -> Option<&Value>;
    fn kind(&self) -> &str;
    fn updated(&self) -> Option<i64>;
    /// Whether its last turn failed.
    fn failed(&self) -> bool;
}

impl Facts for kuvo_engine::ListedRow<'_> {
    fn fact(&self, name: &str) -> Option<&Value> {
        kuvo_engine::ListedRow::fact(self, name)
    }
    fn kind(&self) -> &str {
        kuvo_engine::ListedRow::kind(self)
    }
    fn updated(&self) -> Option<i64> {
        Some(kuvo_engine::ListedRow::updated(self) as i64)
    }
    fn failed(&self) -> bool {
        kuvo_engine::ListedRow::failed(self)
    }
}

impl Facts for &Value {
    fn fact(&self, name: &str) -> Option<&Value> {
        self.get(name)
    }
    fn kind(&self) -> &str {
        self["kind"].as_str().unwrap_or_default()
    }
    fn updated(&self) -> Option<i64> {
        number(&self["updated"])
    }
    fn failed(&self) -> bool {
        self["failed"] == true
    }
}

/// What each bot's sessions come to, by bot, from the session list's facts: how many are at work
/// and wait on you, and with neither when the newest last changed; how many at work think, whether
/// the bot's own conversation is blocked and by what, and when the newest turn you haven't read
/// ended (`seen`: when you last saw each bot). Archived sessions and copies not this box's own
/// aren't counted.
///
/// The bot itself works (`Counts::own`) only while its own conversation's turn runs: not while just
/// a subagent of it does (`childOnly`), nor a session it started.
///
/// Only the bot's own conversation (`own`: each bot's, by its id) blocks it, where its last turn
/// stopped on an error or a limit you haven't seen and it hasn't run since: a session it started
/// that failed is its to deal with (it's woken for it) and shows on that session's row, not as the
/// bot's news, and one retrying is still at work. At work is the box's one rule (`atWork`, #5751):
/// a turn, never only a command left running.
pub fn counts<'a, F: Facts>(
    sessions: impl IntoIterator<Item = (&'a str, F)>,
    seen: &HashMap<String, i64>,
    own: &HashMap<String, String>,
) -> BTreeMap<String, Counts> {
    let mut bots: BTreeMap<String, Counts> = BTreeMap::new();
    let mut newest_blocked: HashMap<String, i64> = HashMap::new();
    for (id, facts) in sessions {
        let flag = |name: &str| facts.fact(name) == Some(&Value::Bool(true));
        let is_own = |bot: &str| own.get(bot).is_some_and(|own| own == id);
        let Some(bot) = facts.fact("bot").and_then(Value::as_str) else {
            continue;
        };
        if flag("archived") || flag("away") {
            continue;
        }
        let now = bots.entry(bot.to_owned()).or_default();
        let updated = facts.updated().unwrap_or_default();
        let asking = facts.fact("asked").is_some();
        // (A row from a list before `atWork` goes by `running`.)
        let running = match facts.fact("atWork") {
            Some(at_work) => at_work == &Value::Bool(true),
            None => flag("running"),
        };
        let stands = if asking {
            Some(true)
        } else if running {
            Some(false)
        } else {
            None
        };
        match stands {
            Some(true) => now.asking += 1,
            Some(false) => now.working += 1,
            None if updated != 0 => now.finished = Some(now.finished.unwrap_or(0).max(updated)),
            None => {}
        }
        if asking {
            now.asks_ok = (flag("asksOk") && (now.asking == 1 || now.asks_ok == Some(true))).then_some(true);
        }
        if running && is_own(bot) && (flag("failing") || flag("retrying")) {
            now.failing = Some(true);
        }
        if running && !flag("childOnly") && is_own(bot) {
            now.own = Some(if flag("thinking") { Own::Thinking } else { Own::Working });
        }
        if facts.kind() == "bot" && running && flag("wakeTurn") {
            now.waking = Some(true);
        }
        if stands == Some(false) && flag("thinking") {
            now.thinking = Some(now.thinking.unwrap_or(0) + 1);
        }
        let seen_at = seen.get(bot).copied();
        let unread = facts.fact("unread").and_then(number);
        let news = unread.is_some_and(|unread| seen_at.is_none_or(|seen| unread > seen));
        let blocked = match facts.fact("blocked").and_then(Value::as_str) {
            Some("error") => Some(BlockedBy::Error),
            Some("limit") => Some(BlockedBy::Limit),
            _ => None,
        };
        if let Some(by) = blocked
            && is_own(bot)
            && !running
            && news
        {
            now.blocked = Some(now.blocked.unwrap_or(0) + 1);
            if newest_blocked
                .get(bot)
                .is_none_or(|newest| updated >= *newest)
            {
                newest_blocked.insert(bot.to_owned(), updated);
                now.blocked_by = Some(by);
            }
        } else if stands.is_none() && news && blocked.is_none() && !facts.failed() {
            // (A turn that stopped on an error or a limit finished nothing: it isn't news for its
            // bot, however often it fails again, #5749, also between a limit let go and its next turn.
            // It shows on its own row.)
            now.unseen = Some(now.unseen.unwrap_or(0).max(unread.unwrap_or_default()));
            now.own_unseen |= is_own(bot);
        }
    }
    for now in bots.values_mut() {
        if now.working > 0 || now.asking > 0 {
            now.finished = None;
        }
    }
    bots
}

impl Counts {
    /// The bot's own turn, as long as it's counted at work.
    fn own_work(&self) -> Option<Own> {
        self.own.filter(|_| self.working > 0)
    }
}

/// The one state a bot is in at `at` (ms), the first that holds. A session of its that waits on you
/// counts as the bot's, as it needs you; one that only works leaves the bot as it is, but that a
/// bot with anything at work never shows stopped.
pub fn state(counts: &Counts, rest: Rest, at: i64) -> State {
    if counts.asking > 0 {
        State::NeedsYou
    } else if let Some(own) = counts.own_work() {
        match own {
            Own::Working => State::Working,
            Own::Thinking => State::Thinking,
        }
    } else if counts.working == 0 && counts.blocked.unwrap_or(0) > 0 {
        State::Blocked
    } else if counts.unseen.is_some() {
        State::Done
    } else if rest.paused
        || rest
            .wakes
            .is_some_and(|wakes| (wakes * 1000.0) as i64 - at > ASLEEP_AFTER)
    {
        State::Asleep
    } else {
        State::Idle
    }
}

/// A bot's `now` as another computer told it: where a box from before at work beat stopped (Kuvo
/// Code beta.61 and earlier) says one at work is blocked, it's at work. (Whose work it is, the bot's
/// or a session's, such a box doesn't say.)
pub fn at_work_first(now: &mut Value) {
    let count = |name: &str| now[name].as_u64().unwrap_or(0);
    let (working, thinking) = (count("working"), count("thinking"));
    if now["state"] == "blocked" && count("asking") == 0 && working > 0 {
        now["state"] = Value::from(if thinking >= working { "thinking" } else { "working" });
    }
}

/// When a bot's state may change with nothing else changing, after `at`: as its next wake-up comes
/// within 12 hours.
pub fn turns(rest: Rest, at: i64) -> Option<i64> {
    if rest.paused {
        return None;
    }
    let turns = (rest.wakes? * 1000.0) as i64 - ASLEEP_AFTER;
    (turns > at).then_some(turns)
}

/// Each bot's state as last said here, and since when.
#[derive(Default)]
pub struct Told {
    states: HashMap<String, (State, i64)>,
    work: HashMap<String, Work>,
}

/// A bot's last stretch of its own work, as this resident saw it (asking you something is still in it).
#[derive(Clone, Copy)]
struct Work {
    began: i64,
    ended: Option<i64>,
}

impl Told {
    /// `id`'s `now` at `at`, noted.
    pub fn now_of(&mut self, id: &str, counts: Counts, rest: Rest, at: i64) -> Now {
        let state = state(&counts, rest, at);
        let before = self.states.get(id);
        let since = match (state, before) {
            (State::Done, _) => counts.unseen.unwrap_or(at),
            (_, Some((was, since))) if *was == state => *since,
            // (Seen first as Kuvo starts, at rest since its last work: a start is no news of a bot.)
            (State::Idle | State::Asleep, None) => counts.finished.unwrap_or(at),
            _ => at,
        };
        self.states.insert(id.to_owned(), (state, since));
        let long_work = self.works(id, &counts, state, at).then_some(true);
        Now {
            counts,
            state,
            since,
            long_work,
        }
    }

    /// Whether `id`, in `state` at `at`, is done after long work of its own.
    fn works(&mut self, id: &str, counts: &Counts, state: State, at: i64) -> bool {
        let work = self.work.get_mut(id);
        if counts.own.is_some() && counts.working + counts.asking > 0 {
            if work.as_ref().is_none_or(|work| work.ended.is_some()) {
                self.work.insert(id.to_owned(), Work { began: at, ended: None });
            }
            return false;
        }
        work.is_some_and(|work| {
            let ended = *work.ended.get_or_insert(at);
            state == State::Done && counts.own_unseen && ended - work.began >= LONG_WORK
        })
    }

    /// Only these kept (a bot deleted is let go).
    pub fn keep_only(&mut self, ids: &[String]) {
        self.states.retain(|id, _| ids.contains(id));
        self.work.retain(|id, _| ids.contains(id));
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn state_named(name: &str) -> State {
        match name {
            "idle" => State::Idle,
            "working" => State::Working,
            "thinking" => State::Thinking,
            "needsYou" => State::NeedsYou,
            "blocked" => State::Blocked,
            "done" => State::Done,
            "asleep" => State::Asleep,
            other => panic!("no state {other}"),
        }
    }

    /// Every case of `box/test/fixtures/bot-states.json` (PROTOCOL.md's vectors).
    #[test]
    fn a_bots_state_is_as_its_vectors_say() {
        let vectors: Value =
            serde_json::from_str(include_str!("../../../../test/fixtures/bot-states.json")).unwrap();
        for case in vectors["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let counts = match case.get("counts") {
                Some(given) => {
                    let count = |field: &str| given[field].as_u64();
                    Counts {
                        working: count("working").unwrap(),
                        asking: count("asking").unwrap(),
                        finished: given["finished"].as_i64(),
                        waking: given["waking"].as_bool(),
                        thinking: count("thinking"),
                        blocked: count("blocked"),
                        blocked_by: given["blockedBy"].as_str().map(|by| match by {
                            "limit" => BlockedBy::Limit,
                            _ => BlockedBy::Error,
                        }),
                        asks_ok: given["asksOk"].as_bool(),
                        failing: given["failing"].as_bool(),
                        unseen: given["unseen"].as_i64(),
                        own: given["own"].as_str().map(|own| match own {
                            "thinking" => Own::Thinking,
                            _ => Own::Working,
                        }),
                        own_unseen: false,
                    }
                }
                None => {
                    let seen: HashMap<String, i64> =
                        serde_json::from_value(case["seen"].clone()).unwrap();
                    let rows = case["sessions"].as_object().unwrap();
                    // (Its own conversation: the one in its folder, `kind` bot, as its bot.json names it.)
                    let own: HashMap<String, String> = rows
                        .iter()
                        .filter(|(_, row)| row["kind"] == "bot")
                        .map(|(id, row)| (row["bot"].as_str().unwrap().to_owned(), id.clone()))
                        .collect();
                    counts(rows.iter().map(|(id, row)| (id.as_str(), row)), &seen, &own)
                        .remove(case["bot"].as_str().unwrap())
                        .unwrap_or_default()
                }
            };
            let rest = Rest {
                paused: case["rest"]["paused"] == true,
                wakes: case["rest"]["wakes"].as_f64(),
            };
            let at = case["at"].as_i64().unwrap();
            let mut told = Told::default();
            if let Some(before) = case.get("before") {
                told.states.insert(
                    "bot".into(),
                    (state_named(before["state"].as_str().unwrap()), before["since"].as_i64().unwrap()),
                );
            }
            let now = told.now_of("bot", counts, rest, at);
            assert_eq!(serde_json::to_value(&now).unwrap(), case["expect"]["now"], "{name}");
            assert_eq!(json!(turns(rest, at)), case["expect"]["turns"], "{name}: turns");
        }
    }

    #[test]
    fn a_bot_at_work_another_computer_told_blocked_is_at_work() {
        // (As a box from beta.61 and earlier says it: blocked first.)
        let mut told = json!({"working": 2, "asking": 0, "thinking": 1, "blocked": 1, "blockedBy": "error", "state": "blocked", "since": 5});
        at_work_first(&mut told);
        assert_eq!(told["state"], "working");
        let mut thinking = json!({"working": 1, "asking": 0, "thinking": 1, "blocked": 1, "state": "blocked", "since": 5});
        at_work_first(&mut thinking);
        assert_eq!(thinking["state"], "thinking");
        let mut stopped = json!({"working": 0, "asking": 0, "blocked": 1, "blockedBy": "limit", "state": "blocked", "since": 5});
        at_work_first(&mut stopped);
        assert_eq!(stopped["state"], "blocked");
    }

    #[test]
    fn a_finish_says_when_the_work_was_long() {
        let working = || Counts { working: 1, own: Some(Own::Working), ..Counts::default() };
        let asking = || Counts { asking: 1, own: Some(Own::Working), ..Counts::default() };
        let done = |at| Counts { unseen: Some(at), own_unseen: true, ..Counts::default() };
        let mut told = Told::default();
        let mut now = |counts, at| told.now_of("bot", counts, Rest::default(), at).long_work;
        // (What it asks you midway is part of it.)
        assert_eq!(now(working(), 1_000), None);
        assert_eq!(now(asking(), 200_000), None);
        assert_eq!(now(working(), 250_000), None);
        assert_eq!(now(done(301_000), 301_000), Some(true));
        assert_eq!(now(done(301_000), 9_000_000), Some(true), "for as long as it's news");
        assert_eq!(now(Counts::default(), 9_100_000), None);
        assert_eq!(now(Counts { unseen: Some(9_150_000), ..Counts::default() }, 9_150_000), None, "a session's finish isn't that work's");
        // A short one after it is short.
        assert_eq!(now(working(), 9_200_000), None);
        assert_eq!(now(done(9_260_000), 9_260_000), None);
        // A session's long work isn't the bot's: with only that at work, its own finish is short.
        assert_eq!(now(Counts { working: 1, ..Counts::default() }, 9_300_000), None);
        assert_eq!(now(done(19_300_000), 19_300_000), None);
        // One whose work this resident never saw says nothing of it.
        assert_eq!(told.now_of("other", done(5), Rest::default(), 900_000).long_work, None);
    }

    /// A session's limit was let go and its next turn hasn't begun: nothing blocks it, and it has
    /// finished nothing.
    #[test]
    fn a_failed_turn_is_never_a_bots_news_whatever_blocks_it_still() {
        let of = |failed: bool| {
            let row = json!({"kind": "project", "bot": "bot_ada", "updated": 9, "unread": 9, "atWork": false, "failed": failed});
            state(&counts([("ses_a", &row)], &HashMap::new(), &HashMap::new())["bot_ada"], Rest::default(), 0)
        };
        assert_eq!((of(true), of(false)), (State::Idle, State::Done));
    }

    #[test]
    fn a_bots_state_is_the_first_that_holds() {
        let sessions = json!({
            "ses_a": {"facts": {"kind": "bot", "bot": "bot_ada", "updated": 5, "running": true, "thinking": true}},
            "ses_b": {"facts": {"kind": "project", "bot": "bot_ada", "updated": 9, "unread": 9}},
            "ses_c": {"facts": {"kind": "project", "bot": "bot_ben", "updated": 7, "unread": 7}},
            "ses_d": {"facts": {"kind": "project", "bot": "bot_ben", "updated": 8, "unread": 8, "blocked": "limit"}},
            "ses_e": {"facts": {"kind": "project", "bot": "bot_cy", "updated": 3, "archived": true}},
        });
        let seen = HashMap::from([("bot_ben".to_owned(), 8)]);
        let counts = counts(
            sessions.as_object().unwrap().iter().map(|(id, row)| (id.as_str(), &row["facts"])),
            &seen,
            &HashMap::from([("bot_ada".to_owned(), "ses_a".to_owned())]),
        );
        let ada = &counts["bot_ada"];
        assert_eq!(
            (ada.working, ada.thinking, ada.unseen),
            (1, Some(1), Some(9))
        );
        assert_eq!(state(ada, Rest::default(), 0), State::Thinking);
        let ben = &counts["bot_ben"];
        assert_eq!(
            (ben.blocked, ben.unseen, ben.finished),
            (None, None, Some(8))
        );
        assert_eq!(state(ben, Rest::default(), 0), State::Idle);
        assert!(!counts.contains_key("bot_cy"));
        let far = Rest {
            paused: false,
            wakes: Some(100_000.0),
        };
        assert_eq!(state(&Counts::default(), far, 0), State::Asleep);
        assert_eq!(turns(far, 0), Some(100_000_000 - ASLEEP_AFTER));
        let mut told = Told::default();
        assert_eq!(
            told.now_of("bot_x", Counts::default(), Rest::default(), 10)
                .since,
            10
        );
        assert_eq!(
            told.now_of("bot_x", Counts::default(), Rest::default(), 20)
                .since,
            10
        );
        // Kuvo starting is no news of a bot at rest: every start says the same time.
        let rested = Counts { finished: Some(7), ..Counts::default() };
        for at in [10, 90] {
            assert_eq!(Told::default().now_of("bot_x", rested.clone(), Rest::default(), at).since, 7);
        }
        assert_eq!(Told::default().now_of("bot_x", Counts { asking: 1, ..Counts::default() }, Rest::default(), 90).since, 90);
    }
}
