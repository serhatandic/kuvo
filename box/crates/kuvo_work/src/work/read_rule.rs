//! READ_RULE: a conversation's turns that hold nothing for you are read for you as they end, so no
//! client marks them new. This covers a bot's own conversation (its wake-ups, its letters, its
//! work coming back). Work another agent started is quiet as the session list publishes it, so
//! it needs no reading here. A turn that is a message to you, as its page and its notification have
//! it (`kuvo_store::bot_turns`), leaves it unread, and so does what it still asks you.

use serde_json::Value;

use kuvo_engine::BotEngine;
use kuvo_store::bot_turns::{self, Says};

use crate::notices::news::{hidden_run, is_bot};
use crate::work::watch::turns;

/// Whether the session is one whose turns are read for you when they hold nothing for you.
pub(crate) fn read_for_you(session: &Value) -> bool {
    let top = session["parentID"].as_str().is_none_or(str::is_empty);
    top && !hidden_run(session) && is_bot(session)
}

fn created(row: &Value) -> Option<f64> {
    row["time"]["created"].as_f64()
}

/// Whether the turns that ended after `viewed` in `rows` (newest first, `whole`: back to before
/// it) can be read for you: at least one ended, and none is a message to you.
pub(crate) fn nothing_for_you(rows: &[Value], whole: bool, viewed: f64) -> bool {
    let mut ended = 0;
    for (index, row) in rows.iter().enumerate() {
        if row["type"] != "idle" || created(row).is_none_or(|at| at <= viewed) {
            continue;
        }
        ended += 1;
        let rest = &rows[index..];
        // (A summary that failed ends as one that succeeded: its own row says so.)
        let summary = turns::summary_row_at_end(rest).and_then(|row| row["status"].as_str());
        if summary == Some("failed") {
            return false;
        }
        // (One you stopped is no news to you, and a summary alone says nothing. What you asked for
        // and a restart cut short is.)
        let cut = matches!(row["reason"].as_str(), Some("restart" | "agent-exit")) && bot_turns::asked_for(rows, index);
        let stopped = row["outcome"] == "interrupted" && !cut;
        let end = rest[1..].iter().position(|each| each["type"] == "idle").map(|at| at + 1);
        let worked = rest[1..end.unwrap_or(rest.len())].iter().any(turns::of_turn);
        if worked && !stopped && bot_turns::says(rows, index, whole) == Says::Message {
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
    // (Every conversation is a coding agent's: one they can't read is left as it is.)
    let rows = engine.agent_recent(id, 400).await?;
    let whole = rows.len() < 400 || before(&rows);
    Some((rows, whole))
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
        if !nothing_for_you(&rows, whole, viewed) {
            return;
        }
        // (Looked at last, just before it's read: what was asked meanwhile stays new.)
        if self.sessions.catalog().row(id).is_some_and(|row| row.fact("asked").is_some()) {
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

    fn reply(text: &str) -> Value {
        let mut rows = [json!({ "type": "assistant", "time": { "completed": 1 }, "content": [{ "type": "text", "text": text }] })];
        kuvo_store::bot_note::read(&mut rows);
        rows.into_iter().next().unwrap()
    }

    fn bot() -> Value {
        json!({ "id": "ses_bot", "location": { "directory": "/home/me/.kuvo-code/bots/bot_ada/" }, "metadata": { "kuvo": { "bot": true } } })
    }

    #[test]
    fn a_bots_quiet_work_is_read_for_you_and_its_messages_stay_new() {
        let quiet = [
            idle(30, "succeeded"),
            reply("Told Mira."),
            user("[Message from Mira · ses_1] all set"),
            idle(20, "succeeded"),
            reply("The build is green."),
            user("[Session finished] \"Build\" in app (address ses_2):\nGreen."),
            idle(10, "succeeded"),
            user("old, already read"),
        ];
        assert!(read_for_you(&bot()));
        assert!(nothing_for_you(&quiet, true, 10.0));
        // (One for you among them.)
        let mut message = quiet.clone();
        message[4] = reply("[for you] The build is red.");
        assert!(!nothing_for_you(&message, true, 10.0));
        assert!(nothing_for_you(&message, true, 20.0));
    }

    #[test]
    fn a_turn_you_wrote_in_or_one_that_failed_stays_new() {
        let note = || reply("Done.");
        let yours = [idle(30, "succeeded"), note(), user("[Wake-up] again"), idle(20, "succeeded"), note(), user("Fix it"), idle(10, "succeeded")];
        assert!(!nothing_for_you(&yours, true, 10.0));
        let failed = [idle(20, "failed"), note(), user("[Wake-up] check"), idle(10, "succeeded")];
        assert!(!nothing_for_you(&failed, true, 10.0));
        // (Nothing ended since it was read: nothing to read.)
        assert!(!nothing_for_you(&failed, true, 20.0));
        let stopped = [idle(20, "interrupted"), reply("Looking"), user("[Wake-up] check"), idle(10, "succeeded")];
        assert!(nothing_for_you(&stopped, true, 10.0));
        // Cut short by a restart, one you wrote in stays new, whatever quiet work follows it.
        for (asked, new) in [("Fix it", true), ("[Wake-up] check", false)] {
            let mut cut = idle(20, "interrupted");
            cut["reason"] = json!("restart");
            let rows = [idle(30, "succeeded"), note(), user("[Wake-up] again"), cut, reply("Looking"), user(asked), idle(10, "succeeded")];
            assert_eq!(!nothing_for_you(&rows, true, 10.0), new, "{asked}");
        }
    }

    #[test]
    fn only_a_bots_own_conversation_is_read_automatically() {
        let yours = json!({ "id": "ses_mine", "location": { "directory": "/home/me/project" } });
        assert!(!read_for_you(&yours));
        let work = json!({ "id": "ses_work", "metadata": { "kuvo": { "startedBy": "ses_bot", "by": { "bot": "bot_ada", "name": "Ada" } } } });
        assert!(!read_for_you(&work));
        let subagent = json!({ "id": "ses_sub", "parentID": "ses_bot", "metadata": { "kuvo": { "bot": true } } });
        assert!(!read_for_you(&subagent));
    }
}
