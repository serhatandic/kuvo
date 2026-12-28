//! When the words under a bot's name may change while it works by itself. They say why it's at work
//! in its last message's place (`with_now`): only once that has lasted a moment, and then for long
//! enough to be read, so that a short turn changes nothing in the list. Each computer waits for
//! itself: what another says of its bots comes at once, with what's sent as a turn starts anyway.

use std::collections::HashMap;

use serde_json::Value;

/// How long new words have to stand while the bot works, and why it did stays once shown (ms).
const LASTS: i64 = 2_000;
const STAYS: i64 = 1_000;

#[derive(Default)]
pub(super) struct Still(HashMap<String, Words>);

struct Words {
    shown: Option<String>,
    since: i64,
    /// What they took the place of while it worked: its message, which comes back.
    before: Option<Option<String>>,
    /// Others, and since when they've been said.
    next: Option<(Option<String>, i64)>,
}

impl Still {
    /// Leaves in `row` (of `kuvo/bots`) the words it shows at `at`. When they may change with
    /// nothing else changing (ms).
    pub(super) fn settle(&mut self, row: &mut Value, at: i64) -> Option<i64> {
        let id = row["id"].as_str()?.to_owned();
        let said = row["lastReply"].as_str().map(str::to_owned);
        let works = matches!(row["now"]["state"].as_str(), Some("working" | "thinking"));
        let words = self.0.entry(id).or_insert_with(|| Words { shown: said.clone(), since: at, before: None, next: None });
        if words.shown == said {
            words.next = None;
            return None;
        }
        let back = words.before.as_ref() == Some(&said);
        let (from, lasts) = if back {
            (words.since, STAYS)
        } else if works {
            let from = words.next.take().filter(|(next, _)| *next == said).map_or(at, |(_, from)| from);
            words.next = Some((said.clone(), from));
            (from, LASTS)
        } else {
            (at, 0)
        };
        // (A clock put back waits for nothing.)
        if at >= from && at < from + lasts {
            match &words.shown {
                Some(shown) => row["lastReply"] = Value::String(shown.clone()),
                None => _ = row.as_object_mut()?.remove("lastReply"),
            }
            return Some(from + lasts);
        }
        let was = std::mem::replace(&mut words.shown, said);
        *words = Words { shown: words.shown.take(), since: at, before: (works && !back).then_some(was), next: None };
        None
    }

    /// Only of the bots in `rows`.
    pub(super) fn keep_only<'a>(&mut self, rows: impl Iterator<Item = &'a Value>) {
        let ids: std::collections::HashSet<&str> = rows.filter_map(|row| row["id"].as_str()).collect();
        self.0.retain(|id, _| ids.contains(id.as_str()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const MESSAGE: &str = "The backup finished.";
    const WHY: &str = "Working for Neon";

    /// What a list shows of each (words said, at work, at which ms), and when it looks again.
    fn shows(said: &[(Option<&str>, bool, i64)]) -> Vec<(Option<String>, Option<i64>)> {
        let mut still = Still::default();
        said.iter().map(|(words, works, at)| {
            let mut row = json!({ "id": "bot_ada", "now": { "state": if *works { "working" } else { "idle" } } });
            if let Some(words) = words { row["lastReply"] = json!(words); }
            let next = still.settle(&mut row, *at);
            (row["lastReply"].as_str().map(str::to_owned), next)
        }).collect()
    }

    fn is(words: &str, next: Option<i64>) -> (Option<String>, Option<i64>) {
        (Some(words.to_owned()), next)
    }

    #[test]
    fn why_a_bot_works_shows_once_it_lasts_and_long_enough_to_be_read() {
        let (message, why) = (Some(MESSAGE), Some(WHY));
        // A short turn changes nothing, and what it says at its end shows at once.
        assert_eq!(shows(&[(message, false, 0), (why, true, 100), (why, true, 1_900), (message, false, 1_950), (Some("New."), false, 2_000)]),
            [is(MESSAGE, None), is(MESSAGE, Some(2_100)), is(MESSAGE, Some(2_100)), is(MESSAGE, None), is("New.", None)]);
        // A longer one says why, for a second at least, then its message is back. The next one waits too.
        assert_eq!(shows(&[(message, false, 0), (why, true, 100), (why, true, 2_100), (message, false, 2_300), (message, false, 3_100), (why, true, 3_200), (why, true, 5_200)]),
            [is(MESSAGE, None), is(MESSAGE, Some(2_100)), is(WHY, None), is(WHY, Some(3_100)), is(MESSAGE, None), is(MESSAGE, Some(5_200)), is(WHY, None)]);
        // A new message never waits for it.
        assert_eq!(shows(&[(message, false, 0), (why, true, 100), (why, true, 2_100), (Some("New."), false, 2_200)])[3], is("New.", None));
        // At work as the list is first read: said at once. One that never said anything has no words before.
        assert_eq!(shows(&[(why, true, 0)]), [is(WHY, None)]);
        assert_eq!(shows(&[(None, false, 0), (why, true, 100), (why, true, 2_100), (None, false, 9_000)]),
            [(None, None), (None, Some(2_100)), is(WHY, None), (None, None)]);
        // A clock put back never holds words.
        assert_eq!(shows(&[(message, false, 9_000), (why, true, 9_100), (why, true, 5)])[2], is(WHY, None));
    }
}
