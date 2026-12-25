//! News of a session that reaches who it's for late: it says when that was, and after a week it
//! isn't sent any more. As its own computer keeps it until it can be sent (`run/work/wakes.json`),
//! and in a letter on its way to another one (`run/outbox/sending`).

use serde::{Deserialize, Serialize};

const HOUR: u64 = 3_600_000;
const DAY: u64 = 24 * HOUR;
/// How long after its session ended a report is still sent.
const KEPT: u64 = 7 * DAY;

/// One session's news, and when the session ended; none for what isn't about its end (a question).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<u64>,
}

/// Whether news of a session that ended at `ended` is too old to be sent.
pub fn too_old(ended: Option<u64>, now: u64) -> bool {
    ended.is_some_and(|ended| now.saturating_sub(ended) > KEPT)
}

/// `line` as it's sent at `now`: with when its session ended, where that's over an hour ago.
pub fn dated(line: &str, ended: Option<u64>, now: u64) -> String {
    let Some(age) = ended.map(|ended| now.saturating_sub(ended)).filter(|age| *age > HOUR) else {
        return line.to_owned();
    };
    let ago = match (age / HOUR, age / DAY) {
        (1, _) => "an hour ago".to_owned(),
        (hours, 0) => format!("{hours} hours ago"),
        (_, 1) => "a day ago".to_owned(),
        (_, days) => format!("{days} days ago"),
    };
    let when = format!("(This was {ago}. It couldn't reach you until now.)");
    match line.split_once('\n') {
        Some((first, rest)) => format!("{first}\n{when}\n{rest}"),
        None => format!("{line}\n{when}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_news_says_when_it_was_and_goes_after_a_week() {
        let now = 100 * DAY;
        let line = "[Session finished] \"A\" in app (address ses_a), after 5 min:\nDone.";
        let at = |age: u64| dated(line, Some(now - age), now);
        assert_eq!(dated(line, None, now), line);
        assert_eq!(at(HOUR), line);
        for (age, ago) in [(HOUR + 1, "an hour"), (5 * HOUR, "5 hours"), (30 * HOUR, "a day"), (3 * DAY, "3 days")] {
            assert_eq!(at(age), format!(
                "[Session finished] \"A\" in app (address ses_a), after 5 min:\n(This was {ago} ago. It couldn't reach you until now.)\nDone."));
        }
        assert!(!too_old(Some(now - KEPT), now) && too_old(Some(now - KEPT - 1), now) && !too_old(None, now));
    }
}
