//! Why a conversation failed or stopped, for an agent the person asks (`read_conversation` with
//! `stopped`): how its last turn ended in the words the app shows, on what it ran, who or what
//! stopped it, how it goes on and what helps, with the lines of Kuvo's log that name it.
//!
//! What isn't recorded is said as that, never guessed.

use jiff::{Timestamp, tz::TimeZone};
use kuvo_os::power::Sleep;
use serde_json::Value;

use crate::{Engine, conversation::turn_words, logs, models::{ModelRef, Names}, queue::{HeldBy, LastStop}, transcript::TranscriptError};

/// The rows read for it: the last turn, and those before it back to one that didn't finish.
const ROWS: u32 = 120;
const LOG_LINES: usize = 6;
/// How soon after a wake a turn's failure is put down to the sleep.
const AFTER_WAKE: u64 = 5 * 60_000;

/// Everything it's told from.
struct Facts<'a> {
    title: &'a str,
    /// Its rows as clients are shown them, oldest first, and whether earlier ones exist.
    rows: Vec<Value>,
    earlier: bool,
    /// A turn is under way (never the asker's own, which says nothing).
    running: bool,
    asks: usize,
    /// Its queue as the app shows it, and when and by whom it was last stopped.
    queue: Value,
    stopped: Option<LastStop>,
    sleeps: Vec<Sleep>,
    log: Vec<String>,
    now: u64,
    zone: TimeZone,
}

/// "at 06:10", "yesterday at 05:26", else "on Dec 21 at 05:26".
fn when(at: u64, now: u64, zone: &TimeZone) -> String {
    let zoned = |ms: u64| Timestamp::from_millisecond(i64::try_from(ms).unwrap_or(i64::MAX)).map(|at| at.to_zoned(zone.clone()));
    let (Ok(at), Ok(now)) = (zoned(at), zoned(now)) else { return "at a time that isn't known".into() };
    let clock = at.strftime("%H:%M");
    match (now.date() - at.date()).get_days() {
        ..=0 => format!("at {clock}"),
        1 => format!("yesterday at {clock}"),
        _ => format!("on {} at {clock}", at.strftime("%b %-d")),
    }
}

fn made(row: &Value) -> Option<u64> {
    row["time"]["created"].as_u64().or_else(|| row["time"]["created"].as_f64().map(|at| at as u64))
}

fn text(value: &Value) -> Option<&str> {
    value.as_str().map(str::trim).filter(|text| !text.is_empty())
}

/// How one turn ended, by its rows.
struct Turn<'a> {
    rows: &'a [Value],
    end: &'a Value,
    /// Nothing came after it.
    latest: bool,
}

impl Facts<'_> {
    fn turns(&self) -> Vec<Turn<'_>> {
        let mut turns = Vec::new();
        let mut from = 0;
        for (at, row) in self.rows.iter().enumerate() {
            if row["type"] != "idle" { continue; }
            turns.push(Turn { rows: &self.rows[from..at], end: row, latest: false });
            from = at + 1;
        }
        if !self.running && let Some(last) = turns.last_mut() { last.latest = true; }
        turns
    }

    fn told(&self, name: impl Fn(&ModelRef) -> String, account: impl Fn(&str) -> Option<String>) -> String {
        let turns = self.turns();
        let mut out = Vec::new();
        if self.running {
            out.push(if self.asks > 0 {
                format!("“{}” hasn't stopped: its turn waits for the user to answer what it asks.", self.title)
            } else {
                format!("“{}” is at work now, in a turn that hasn't ended.", self.title)
            });
        }
        let Some(last) = turns.last() else {
            if !self.running {
                out.push(if self.rows.is_empty() { format!("“{}” hasn't run yet.", self.title) } else { format!("No turn of “{}” has ended yet.", self.title) });
            }
            self.log_told(&mut out);
            return out.join("\n");
        };
        let ended = |turn: &Turn| made(turn.end).map_or_else(|| "at a time that isn't known".into(), |at| when(at, self.now, &self.zone));
        let turn = if last.end["outcome"] == "succeeded" {
            let whole = format!("The last turn of “{}” that ended did so {}, and finished normally: nothing stopped it.", self.title, ended(last));
            let Some(broken) = turns.iter().rev().find(|turn| turn.end["outcome"] != "succeeded") else {
                out.push(whole);
                if !self.earlier { out.push("None before it failed or was stopped either.".into()); }
                self.now_told(&mut out);
                return out.join("\n");
            };
            out.push(whole);
            out.push(format!("The last one that didn't finish ended {}:", ended(broken)));
            broken
        } else {
            out.push(format!("The last turn of “{}” that ended did so {}, before it was finished:", self.title, ended(last)));
            last
        };
        out.push(format!("- What ran: {}", self.ran(turn, name, account)));
        let (why, helps) = self.why(turn);
        out.push(format!("- What stopped it: {why}"));
        if let Some(sleep) = self.slept(turn) { out.push(format!("- {sleep}")); }
        if turn.latest { self.now_told(&mut out); }
        if turn.latest && let Some(helps) = helps { out.push(format!("- What helps: {helps}")); }
        self.log_told(&mut out);
        out.join("\n")
    }

    fn ran(&self, turn: &Turn, name: impl Fn(&ModelRef) -> String, account: impl Fn(&str) -> Option<String>) -> String {
        let model = |row: &Value| serde_json::from_value::<ModelRef>(row["model"].clone()).ok();
        let model = model(&turn.end["error"]).or_else(|| turn.rows.iter().rev().find_map(model));
        let mut told = match model {
            Some(model) => {
                let agent = turn_words::agent_title(&model.provider).map_or_else(|| model.provider.clone(), str::to_owned);
                let on = account(&model.provider).filter(|title| *title != agent).map(|title| format!(", on {title}")).unwrap_or_default();
                format!("{agent} with {}{on}", name(&model))
            }
            None => "which agent and model isn't recorded".into(),
        };
        let step = turn.rows.iter().rev().filter(|row| row["type"] == "assistant").find_map(|row| {
            row["content"].as_array()?.iter().rev().find(|part| part["type"] == "tool")
        });
        if let Some(step) = step.and_then(|step| text(&step["title"])) {
            told.push_str(&format!(". Its last step: {}", logs::clean(step)));
        }
        told
    }

    /// What stopped it, and what helps.
    fn why(&self, turn: &Turn) -> (String, Option<String>) {
        const AGAIN: &str = "a new message goes on where it stopped: the conversation is kept.";
        let end = turn.end;
        let kuvo = &end["metadata"]["kuvo"];
        if kuvo["limit"].is_object() {
            let said = &kuvo["limit"]["said"];
            let mut why = format!("a usage limit. The app says: “{}”", text(&said["title"]).unwrap_or("Usage limit reached"));
            if let Some(account) = text(&said["account"]) { why.push_str(&format!(" on {account}")); }
            if let Some(words) = text(&end["error"]["message"]) { why.push_str(&format!(". The provider said: “{}”", logs::clean(words))); }
            let goes_on = matches!(self.queue["limit"]["goesOn"].as_str(), Some("reset" | "check"));
            return (why, Some(if goes_on {
                "nothing has to be done: it goes on by itself then. To go on sooner, pick another model or account for it.".into()
            } else {
                "send it a message once the limit is over, or pick another model or account for it.".into()
            }));
        }
        if end["outcome"] == "interrupted" {
            let began: Vec<_> = turn.rows.iter().filter(|row| row["type"] == "user").filter_map(|row| row["id"].as_str()).collect();
            let by = self.stopped.as_ref().filter(|stop| if began.is_empty() {
                // (One its agent began by itself: the stop came after it began, and nothing after it.)
                turn.latest && turn.rows.first().and_then(made).is_some_and(|began| began <= stop.at)
            } else {
                stop.turns.iter().any(|turn| began.contains(&turn.as_str()))
            }).map(|stop| stop.by);
            return match end["reason"].as_str() {
                Some("restart") => ("Kuvo or this computer restarted while it ran. It didn't fail by itself.".into(), Some(AGAIN.into())),
                Some("superseded") => ("the user sent it another message with Send Now, which stops the turn for that one.".into(), None),
                Some("agent-exit") => ("its agent's program quit while it ran. Why isn't recorded.".into(), Some(format!("{AGAIN} If it quits again, look for an update of the agent in Settings › Updates."))),
                _ if by == Some(HeldBy::Lead) => ("the agent that started this session stopped it.".into(), Some(AGAIN.into())),
                _ if by == Some(HeldBy::Person) => ("the user stopped it.".into(), Some(AGAIN.into())),
                _ if by.is_some() => ("it was stopped on purpose, by the user or by the agent that started it.".into(), Some(AGAIN.into())),
                _ => ("it was stopped, not by an error. Who stopped it isn't recorded.".into(), Some(AGAIN.into())),
            };
        }
        let error = &end["error"];
        let line = text(&end["line"]).unwrap_or("The turn didn’t finish");
        let mut why = format!("an error. The app says: “{}”", logs::clean(line));
        let step = turn.rows.iter().rev().find_map(|row| text(&row["metadata"]["kuvo"]["stopped"]["line"]));
        for more in [text(&error["message"]), step].into_iter().flatten() {
            let more = logs::clean(more);
            if !why.contains(&more) { why.push_str(&format!(". The error: “{more}”")); }
        }
        let offers: Vec<&str> = kuvo["stop"]["actions"].as_array().into_iter().flatten().filter_map(|action| text(&action["label"])).collect();
        let offers = if offers.is_empty() { String::new() } else { format!(" The conversation offers: {}.", offers.join(", ")) };
        let helps = match error["type"].as_str() {
            Some("signin" | "provider.auth") => "the user signs in again in Settings › Accounts, then sends a message.",
            Some("provider.billing") => "another account or model, or the user settles the plan with the provider.",
            Some("removed" | "folder") => "what the error says; after that a new message goes on.",
            Some("engine") => "look at its setup in Settings › Accounts, then send a message.",
            _ => "a new message tries again. If it keeps failing, report_problem sends the Kuvo team a report once the user agrees.",
        };
        (why, Some(format!("{helps}{offers}")))
    }

    /// A sleep in the middle of a turn that failed soon after.
    fn slept(&self, turn: &Turn) -> Option<String> {
        let by_itself = turn.end["outcome"] == "failed" || turn.end["reason"] == "agent-exit";
        if !by_itself || turn.end["metadata"]["kuvo"]["limit"].is_object() { return None; }
        let (began, ended) = (made(turn.rows.first()?)?, made(turn.end)?);
        let sleep = self.sleeps.iter().rev().find(|sleep| sleep.to > began && sleep.from < ended && ended.saturating_sub(sleep.to) <= AFTER_WAKE)?;
        let say = |at| when(at, self.now, &self.zone);
        Some(format!("Its computer slept while it ran: asleep {}, awake again {}. That most likely cut it off.", say(sleep.from), say(sleep.to)))
    }

    /// How it stands now.
    fn now_told(&self, out: &mut Vec<String>) {
        if self.running { return; }
        let said = if self.queue["waitsForYou"].is_object() { &self.queue["waitsForYou"]["said"] } else { &self.queue["limit"]["said"] };
        let mut now: Vec<String> = [&said["status"], &said["note"]].into_iter().filter_map(text).map(str::to_owned).collect();
        let waiting = self.queue["waiting"].as_array().map_or(0, Vec::len);
        if waiting > 0 {
            let held = if self.queue["paused"] == true && now.is_empty() { ", held until the user lets them go" } else { "" };
            now.push(format!("{waiting} message{} for it wait{}{held}", if waiting == 1 { "" } else { "s" }, if waiting == 1 { "s" } else { "" }));
        }
        if !now.is_empty() { out.push(format!("- Now: {}", now.join(". "))); }
    }

    fn log_told(&self, out: &mut Vec<String>) {
        if self.log.is_empty() { return; }
        out.push("- Kuvo's log names it here (its lines carry no time, so they can be about an earlier turn; what looks like a secret is taken out):".into());
        out.extend(self.log.iter().map(|line| format!("  {line}")));
    }
}

impl Engine {
    /// How the last turn of `session`, called `title`, ended. `own`: the conversation itself
    /// asks, so the turn under way isn't told.
    pub async fn how_it_ended(&self, session: &str, title: &str, own: bool) -> Result<String, TranscriptError> {
        let away = |error: std::io::Error| TranscriptError::Unavailable(format!("Its coding agents couldn't return the messages: {error}"));
        let (source, header) = self.agent_session(session).await
            .map_err(|_| TranscriptError::Unavailable("Its coding agents are restarting or aren't running.".into()))?
            .ok_or(TranscriptError::Gone)?;
        let mut rows = source.recent(session, ROWS).await.map_err(away)?;
        let earlier = rows.len() >= ROWS as usize;
        // (What the person went back before isn't the conversation's any more.)
        if let Some(at) = header.get("revert").and_then(|revert| revert["messageID"].as_str())
            .and_then(|id| rows.iter().position(|row| row["id"] == id))
        {
            rows.drain(..=at);
        }
        let running = !own && source.current_turn(session).await.map_err(away)?.is_some();
        let asks = if running { source.asks(session).await.map_or(0, |(permissions, questions)| permissions.len() + questions.len()) } else { 0 };
        let mut rows = self.shown_rows(session, rows).await;
        let order = turn_words::oldest_first(&rows);
        let rows: Vec<Value> = order.into_iter().map(|at| rows[at].take()).collect();
        let queue = self.queues.get(session).await.map_err(away)?;
        let (run, id) = (self.home.join("run"), session.to_owned());
        let log = tokio::task::spawn_blocking(move || logs::about(&run, &id, LOG_LINES)).await.unwrap_or_default();
        let names = Names::kept(&self.home).await;
        let facts = Facts {
            title, rows, earlier, running, asks,
            queue: queue.shown(&self.home),
            stopped: queue.last_stop(),
            sleeps: kuvo_os::power::sleeps(),
            log,
            now: crate::disk::now(),
            zone: kuvo_store::time_labels::display_zone(&self.home),
        };
        Ok(facts.told(|model| names.shown(model), |provider| Some(self.agent_models.as_ref()?.plan_account(provider)?.title)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const AT: u64 = 1_766_556_600_000; // 2025-12-24 06:10 UTC
    const MINUTE: u64 = 60_000;

    fn turn(mut end: Value, began: u64) -> Vec<Value> {
        end["type"] = json!("idle");
        end["time"] = json!({ "created": AT });
        let mut page = json!({ "data": [
            { "type": "user", "id": "a", "text": "Run it", "time": { "created": began } },
            { "type": "assistant", "id": "b", "model": { "providerID": "opencode-agent", "id": "kimi-k3" }, "time": { "created": began + 1 },
              "content": [{ "type": "tool", "name": "bash", "title": "Ran curl -H 'Authorization: Bearer abc.def-secret'", "state": { "status": "completed" } }] },
            end,
        ] });
        turn_words::fill(&mut page);
        match page["data"].take() { Value::Array(rows) => rows, _ => unreachable!() }
    }

    fn facts(rows: Vec<Value>) -> Facts<'static> {
        Facts { title: "Fix login", rows, earlier: false, running: false, asks: 0, queue: json!({ "paused": false }), stopped: None,
            sleeps: vec![], log: vec![], now: AT + 5 * MINUTE, zone: TimeZone::UTC }
    }

    fn told(facts: &Facts) -> String {
        facts.told(|model| model.id.to_uppercase(), |_| None)
    }

    #[test]
    fn each_way_a_turn_ends_is_told_as_what_it_was() {
        let interrupted = |more: Value| { let mut end = json!({ "outcome": "interrupted" }); if let Some(more) = more.as_object() { end.as_object_mut().unwrap().extend(more.clone()); } end };
        let mut restart = facts(turn(interrupted(json!({ "reason": "restart" })), AT - MINUTE));
        let said = told(&restart);
        assert!(said.starts_with("The last turn of “Fix login” that ended did so at 06:10, before it was finished:\n- What ran: OpenCode with KIMI-K3. Its last step: Ran curl"), "{said}");
        assert!(said.contains("restarted while it ran") && !said.contains("abc.def-secret"), "{said}");
        // Its queue says whose stop it was, where that's known.
        restart.rows = turn(interrupted(json!({})), AT - MINUTE);
        assert!(told(&restart).contains("Who stopped it isn't recorded"));
        for (by, words) in [(HeldBy::Person, "the user stopped it"), (HeldBy::Lead, "the agent that started this session stopped it"), (HeldBy::Unknown, "by the user or by the agent that started it")] {
            restart.stopped = Some(LastStop { at: AT - 100, by, turns: vec!["a".into()], over: false });
            assert!(told(&restart).contains(words), "{}", told(&restart));
        }
        restart.stopped = Some(LastStop { at: AT + 100, by: HeldBy::Person, turns: Vec::new(), over: false });
        assert!(told(&restart).contains("Who stopped it isn't recorded"), "That one ended no turn.");
        // It says which turn it was for, however long that took to end.
        restart.stopped = Some(LastStop { at: AT - 10 * MINUTE, by: HeldBy::Person, turns: vec!["a".into()], over: false });
        assert!(told(&restart).contains("the user stopped it"), "{}", told(&restart));
        restart.stopped = Some(LastStop { at: AT - 100, by: HeldBy::Person, turns: vec!["another".into()], over: false });
        assert!(told(&restart).contains("Who stopped it isn't recorded"), "That was another turn's.");
        // An error in the app's words, with what it was and what helps.
        let signed_out = told(&facts(turn(json!({ "outcome": "failed", "error": { "type": "signin", "message": "Codex isn’t signed in on Studio." } }), AT - MINUTE)));
        assert!(signed_out.contains("The app says: “Codex isn’t signed in on Studio.”\n- What helps: the user signs in again in Settings › Accounts"), "{signed_out}");
        let failed = told(&facts(turn(json!({ "outcome": "failed", "error": { "type": "unknown", "message": "Connection reset, api_key=sk-proj-abc123def456ghi789jkl" } }), AT - MINUTE)));
        assert!(failed.contains("“The turn didn’t finish”. The error: “Connection reset, api_key=") && !failed.contains("abc123def456"), "{failed}");
    }

    #[test]
    fn a_limit_says_when_it_goes_on_and_a_sleep_is_named_only_where_it_cut_a_turn_off() {
        let mut limit = facts(turn(json!({ "outcome": "failed", "error": { "type": "limit", "message": "You've hit your usage limit.", "limit": { "resetsAt": AT + 60 * MINUTE } } }), AT - 30 * MINUTE));
        limit.sleeps = vec![Sleep { from: AT - 20 * MINUTE, to: AT - MINUTE }];
        limit.queue = json!({ "paused": true, "waiting": [{}, {}], "limit": { "goesOn": "reset", "said": { "status": "Goes on at 07:10" } } });
        let said = told(&limit);
        assert!(said.contains("a usage limit. The app says: “Usage limit reached”"), "{said}");
        assert!(said.contains("- Now: Goes on at 07:10. 2 messages for it wait\n- What helps: nothing has to be done"), "{said}");
        assert!(!said.contains("slept"), "{said}");

        let mut cut = facts(turn(json!({ "outcome": "failed", "error": { "type": "unknown", "message": "Socket closed." } }), AT - 30 * MINUTE));
        cut.sleeps = limit.sleeps.clone();
        assert!(told(&cut).contains("- Its computer slept while it ran: asleep at 05:50, awake again at 06:09."), "{}", told(&cut));
        cut.sleeps = vec![Sleep { from: AT - 28 * MINUTE, to: AT - 10 * MINUTE }];
        assert!(!told(&cut).contains("slept"), "It worked on for ten minutes after that one.");
    }

    #[test]
    fn a_turn_that_finished_is_never_told_as_stopped() {
        let done = facts(turn(json!({ "outcome": "succeeded" }), AT - MINUTE));
        assert!(told(&done).contains("finished normally: nothing stopped it.\nNone before it failed"), "{}", told(&done));
        let mut both = facts(turn(json!({ "outcome": "interrupted", "reason": "restart" }), AT - MINUTE));
        both.rows.push(json!({ "type": "idle", "outcome": "succeeded", "time": { "created": AT + MINUTE } }));
        let said = told(&both);
        assert!(said.contains("finished normally") && said.contains("The last one that didn't finish ended at 06:10:") && said.contains("restarted"), "{said}");
        assert!(!said.contains("What helps"), "It went on since: {said}");
        let mut busy = facts(vec![json!({ "type": "user", "time": { "created": AT } })]);
        busy.running = true;
        assert_eq!(told(&busy), "“Fix login” is at work now, in a turn that hasn't ended.");
        busy.asks = 1;
        assert!(told(&busy).contains("waits for the user to answer"));
    }
}
