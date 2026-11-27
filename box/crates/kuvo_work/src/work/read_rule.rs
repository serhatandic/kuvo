//! READ_RULE: a conversation's turns that hold nothing for you are read for you as they end, so no
//! client marks them new. It's a bot's own conversation (its wake-ups, its letters, its work coming
//! back), and work another conversation started and leads (a bot's, or one whose starter hears as
//! it finishes), which that conversation hears of itself. News for you, as its notification is,
//! leaves it unread: a turn that answers you (NOTIFY_RULE), a turn that failed, what its agent sent
//! you with notify_user since, and what it still asks you.

use serde_json::Value;

use kuvo_engine::BotEngine;

use crate::notices::news::{answers_you, hidden_run, is_bot, turn_for};
use crate::work::watch::{started_by, turns, wakes_of, works_for};

/// How far back a conversation's messages are read for the turns that ended since you read it.
const PAGES: usize = 20;

/// Whether the session is one whose turns are read for you when they hold nothing for you.
pub(crate) fn read_for_you(session: &Value) -> bool {
    let top = session["parentID"].as_str().is_none_or(str::is_empty);
    let work = started_by(session).is_some()
        && (works_for(session).is_some() || wakes_of(session).contains(&"finished"));
    top && !hidden_run(session) && (is_bot(session) || work)
}

fn created(row: &Value) -> Option<f64> {
    row["time"]["created"].as_f64()
}

/// Whether the turns that ended after `viewed` in `rows` (newest first, `whole`: back to before
/// it) can be read for you: at least one ended, and none failed or answers you.
pub(crate) fn nothing_for_you(rows: &[Value], whole: bool, session: &Value, viewed: f64) -> bool {
    let mut ended = 0;
    for (index, row) in rows.iter().enumerate() {
        if row["type"] != "idle" || created(row).is_none_or(|at| at <= viewed) {
            continue;
        }
        ended += 1;
        let rest = &rows[index..];
        // (A summary that failed ends as one that succeeded: its own row says so.)
        let summary = turns::summary_row_at_end(rest).and_then(|row| row["status"].as_str());
        if row["outcome"] == "failed" || summary == Some("failed") {
            return false;
        }
        // (A turn nothing began, a summary, say, answers no one.)
        let end = rest[1..].iter().position(|each| each["type"] == "idle").map(|at| at + 1);
        let turn = &rest[1..end.unwrap_or(rest.len())];
        let began = turn.iter().any(|each| each["type"] == "user" || each["type"] == "synthetic");
        if began && answers_you(turn_for(rest, whole), session) {
            return false;
        }
    }
    ended > 0
}

/// A conversation's messages, newest first, back to the end of a turn from before `viewed` (or its
/// start), and whether they reach that far; none where they can't be read.
async fn since(engine: &BotEngine, id: &str, viewed: f64) -> Option<(Vec<Value>, bool)> {
    let before = |rows: &[Value]| {
        rows.iter().any(|row| row["type"] == "idle" && created(row).is_some_and(|at| at <= viewed))
    };
    if let Some(rows) = engine.agent_recent(id, 400).await {
        let whole = rows.len() < 400 || before(&rows);
        return Some((rows, whole));
    }
    let mut rows: Vec<Value> = Vec::new();
    let mut query = "limit=50&order=desc".to_owned();
    for _ in 0..PAGES {
        let read = turns::page(engine, id, &query).await?;
        let page = read["data"].as_array().or(read.as_array()).cloned()?;
        let page: Vec<Value> = page.into_iter().filter(|row| row["type"].is_string()).collect();
        let empty = page.is_empty();
        rows.extend(page);
        let next = read["cursor"]["next"].as_str().or(read["cursor"]["previous"].as_str());
        let (Some(next), false) = (next, empty) else {
            return Some((rows, true));
        };
        if before(&rows) {
            return Some((rows, true));
        }
        let next = percent_encoding::utf8_percent_encode(next, percent_encoding::NON_ALPHANUMERIC);
        query = format!("limit=100&cursor={next}");
    }
    Some((rows, false))
}

impl super::Work {
    /// READ_RULE for `id`, whose turn just ended: read for you up to where it ended, unless it has
    /// news for you.
    pub(crate) async fn read_if_nothing_for_you(&self, engine: &BotEngine, id: &str) {
        let Ok(session) = engine.session_data(id).await else {
            return;
        };
        if !read_for_you(&session) {
            return;
        }
        let time = &session["time"];
        let viewed = time["viewed"].as_f64().unwrap_or(0.0);
        let Some(idle) = time["idle"].as_f64().filter(|idle| *idle > viewed) else {
            return;
        };
        let Some((rows, whole)) = since(engine, id, viewed).await else {
            return;
        };
        if !nothing_for_you(&rows, whole, &session, viewed) {
            return;
        }
        // (Looked at last, just before it's read: what was sent or asked meanwhile stays new.)
        let sent = self.notices.read().into_iter().any(|told| {
            told.by.as_deref() == Some("agent")
                && told.notice.data.get("session").and_then(Value::as_str) == Some(id)
                && told.at as f64 > viewed
        });
        let record = self.sessions.latest_record().unwrap_or_default();
        let asks = record["sessions"][id]["facts"].get("asked").is_some();
        if sent || asks {
            return;
        }
        let _ = self.list.engine().mark_read(id, Some(idle as u64)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn idle(at: u64, outcome: &str) -> Value {
        json!({ "type": "idle", "outcome": outcome, "time": { "created": at } })
    }

    fn user(text: &str) -> Value {
        json!({ "type": "user", "text": text })
    }

    fn reply() -> Value {
        json!({ "type": "assistant", "content": [{ "type": "text", "text": "Done." }] })
    }

    fn bot() -> Value {
        json!({ "id": "ses_bot", "location": { "directory": "/home/me/.kuvo-code/bots/bot_ada/" }, "metadata": { "kuvo": { "bot": true } } })
    }

    #[test]
    fn a_bots_own_wake_up_and_letters_are_read_for_you() {
        let rows = [
            idle(30, "succeeded"),
            reply(),
            user("[Message from Mira · ses_1] all set"),
            idle(20, "succeeded"),
            reply(),
            user("[Wake-up] check the build"),
            idle(10, "succeeded"),
            user("old, already read"),
        ];
        assert!(read_for_you(&bot()));
        assert!(nothing_for_you(&rows, true, &bot(), 10.0));
    }

    #[test]
    fn a_turn_you_began_or_one_that_failed_stays_new() {
        let yours = [idle(30, "succeeded"), reply(), user("[Wake-up] again"), idle(20, "succeeded"), reply(), user("Fix it"), idle(10, "succeeded")];
        assert!(!nothing_for_you(&yours, true, &bot(), 10.0));
        let failed = [idle(20, "failed"), reply(), user("[Wake-up] check"), idle(10, "succeeded")];
        assert!(!nothing_for_you(&failed, true, &bot(), 10.0));
        // (Nothing ended since it was read: nothing to read.)
        assert!(!nothing_for_you(&failed, true, &bot(), 20.0));
    }

    #[test]
    fn only_a_bots_own_conversation_and_work_another_leads_are_read_for_you() {
        let yours = json!({ "id": "ses_mine", "location": { "directory": "/home/me/project" } });
        assert!(!read_for_you(&yours));
        let work = json!({ "id": "ses_work", "metadata": { "kuvo": { "startedBy": "ses_bot", "by": { "bot": "bot_ada", "name": "Ada" } } } });
        assert!(read_for_you(&work));
        let subagent = json!({ "id": "ses_sub", "parentID": "ses_bot", "metadata": { "kuvo": { "bot": true } } });
        assert!(!read_for_you(&subagent));
    }
}
