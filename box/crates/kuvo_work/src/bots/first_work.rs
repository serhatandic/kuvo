//! How the first work of a bot goes that an agent proposed and the person created: what the card it
//! was created on says from then on, wherever they read it. `bot.json` marks such a bot
//! (`firstWork`), and keeps the start of what it said first (`firstWork.result`), so that stays
//! what the card shows once the bot has said other things.

use serde_json::{Map, Value, json};

use super::{Bots, here::{BotHere, change_description}, now::{BlockedBy, Now, State}};

/// How long after it was made one with nothing to show yet is still said to be starting.
const STARTING: i64 = 2 * 60_000;

/// The `first` of a bot's row: its words, what they're about, and the start of its result.
/// `ended`: the start of the last thing it said, its turn over. None: no card asks for it.
pub(super) fn said(described: &Map<String, Value>, now: &Now, ended: Option<&str>, at: i64) -> Option<Value> {
    let kept = described.get("firstWork")?;
    let done = |result: &str| json!({ "state": "done", "words": "Its first work is done.", "result": result });
    if let Some(result) = kept["result"].as_str() {
        return Some(done(result));
    }
    let stopped = |words: &str| Some(json!({ "state": "stopped", "words": words }));
    match (now.state, now.counts.blocked_by) {
        (State::NeedsYou, _) => stopped("Created. It needs something from you: its chat says what."),
        // (A session it started on it counts: what it has said so far isn't the result yet.)
        _ if now.counts.working > 0 => Some(json!({ "state": "working", "words": "Created. It’s on its first work." })),
        (State::Blocked, Some(BlockedBy::Limit)) => stopped("Created, but its model is at a usage limit. Its chat says when it goes on."),
        (State::Blocked, _) => stopped("Created, but its first work stopped. Its chat says why."),
        _ => ended.map(done).or_else(|| {
            let made = described.get("created")?.as_str()?.parse::<jiff::Timestamp>().ok()?.as_millisecond();
            (at - made < STARTING).then(|| json!({ "state": "working", "words": "Created. It’s starting on its job." }))
        }),
    }
}

/// The result to keep, where `first` has one that isn't kept yet.
pub(super) fn to_keep(described: &Map<String, Value>, first: &Value) -> Option<String> {
    described.get("firstWork")?["result"].is_null().then(|| first["result"].as_str().map(str::to_owned))?
}

impl Bots {
    pub(super) fn keep_first_result(&self, here: &BotHere, result: String) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        let (bots, folder, session) = (self.clone(), here.folder.clone(), here.session.clone());
        runtime.spawn(async move {
            let _one = bots.one_at_a_time(&session).await;
            let kept = change_description(&folder, |now| Ok(now.and_then(|mut now| {
                let first = now.get_mut("firstWork")?;
                if !first["result"].is_null() { return None; }
                first["result"] = json!(result);
                Some(now)
            })), false);
            if let Err(error) = kept {
                eprintln!("The start of a bot's first result couldn't be kept: {error}");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bots::now::Counts;

    #[test]
    fn a_new_bots_card_says_how_its_first_work_goes_and_keeps_what_came_of_it() {
        let made = json!({ "created": "2026-10-21T09:00:00Z", "firstWork": {} });
        let at = "2026-10-21T09:01:00Z".parse::<jiff::Timestamp>().unwrap().as_millisecond();
        let now = |state, blocked_by| Now { counts: Counts { working: u64::from(state == State::Working), blocked_by, ..Counts::default() }, state, since: at, long_work: None };
        let says = |described: &Value, state, by, ended: Option<&str>, at| said(described.as_object().unwrap(), &now(state, by), ended, at)
            .map(|first| (first["state"].as_str().unwrap().to_owned(), first["words"].as_str().unwrap().to_owned(), first["result"].as_str().map(str::to_owned)));
        let state = |described: &Value, state, by, ended, at| says(described, state, by, ended, at).map(|(state, ..)| state);

        assert_eq!(state(&made, State::Idle, None, None, at).as_deref(), Some("working"), "just made");
        assert_eq!(says(&made, State::Idle, None, None, at + STARTING), None, "nothing's known of it: the card says only that it's created");
        assert_eq!(state(&made, State::Working, None, None, at).as_deref(), Some("working"));
        let handed_on = Now { counts: Counts { working: 1, ..Counts::default() }, ..now(State::Done, None) };
        assert_eq!(said(made.as_object().unwrap(), &handed_on, Some("I started a session for it."), at).unwrap()["state"], "working", "a session it started is on it");
        assert_eq!(state(&made, State::NeedsYou, None, None, at).as_deref(), Some("stopped"));
        let limit = says(&made, State::Blocked, Some(BlockedBy::Limit), Some("Half a"), at).unwrap();
        assert!(limit.1.contains("usage limit") && limit.2.is_none(), "{limit:?}");
        assert!(says(&made, State::Blocked, Some(BlockedBy::Error), None, at).unwrap().1.contains("stopped"));
        assert_eq!(says(&made, State::Done, None, Some("Two fixes."), at).unwrap().2.as_deref(), Some("Two fixes."));

        // Later it says other things, and works: its first result stays.
        let kept = json!({ "created": "2026-10-21T09:00:00Z", "firstWork": { "result": "Two fixes." } });
        assert_eq!(says(&kept, State::Working, None, Some("Something else"), at).unwrap().2.as_deref(), Some("Two fixes."));
        let first = said(made.as_object().unwrap(), &now(State::Done, None), Some("Two fixes."), at).unwrap();
        assert_eq!(to_keep(made.as_object().unwrap(), &first).as_deref(), Some("Two fixes."));
        assert_eq!(to_keep(kept.as_object().unwrap(), &first), None);
        // One made in New Bot has no card.
        assert_eq!(says(&json!({ "created": "2026-10-21T09:00:00Z" }), State::Done, None, Some("Hi"), at), None);
    }
}
