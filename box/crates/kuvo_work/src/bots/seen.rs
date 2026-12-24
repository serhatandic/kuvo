//! When you last saw each bot here (PROTOCOL.md, "What a bot is doing now", Seen): a client says so
//! as it shows you a bot (`POST kuvo/bots/<id>/seen`), and from then on what its sessions did
//! before is no longer Done, nor a hard stop Blocked, on any client. Kept in
//! `run/bots-seen/seen.json` (`{"bots": {"<id>": <ms>}, "before": {"<id>": <ms>}}`, written whole;
//! `before`: when you last looked before the visit you're on, which its Activity's list goes by); a bot that no longer
//! lives here is let go as it's next written. Its own conversation is read up to where its last
//! turn ended, as a client reads the conversation it shows, on the coding agents.

use std::time::Duration;

use serde_json::{Map, Value, json};

use super::{BOT_GONE, Bots, here::BotHere};

/// How a look at a bot is told.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Look {
    /// It's still looked at, or read from elsewhere.
    Still,
    /// You came to it `ago` (ms). `left`: how long ago you left it on the computer you're at, where
    /// that wasn't told.
    Came { ago: i64, left: Option<i64> },
}

impl Look {
    /// As `seen`'s query says it: `visit=<ms ago>&left=<ms ago>`.
    pub(crate) fn of(path: &str) -> Self {
        let query = path.split_once('?').map_or("", |(_, query)| query);
        let get = |name: &str| query.split('&').filter_map(|pair| pair.split_once('=')).find(|(key, _)| *key == name).map(|(_, value)| value);
        let ago = |name| get(name).and_then(|ago| ago.parse().ok()).filter(|ago: &i64| *ago >= 0);
        ago("visit").map_or(Self::Still, |came| Self::Came { ago: came, left: ago("left") })
    }

    /// When you last looked before the visit this look (at `at`, ms) begins, the look before it kept
    /// at `was`; none where it begins none. One seen since you came was told of already, and its
    /// answer didn't arrive.
    fn last_before(self, was: Option<i64>, at: i64) -> Option<i64> {
        let Self::Came { ago, left } = self else { return None };
        was.is_none_or(|was| was < at.saturating_sub(ago))
            .then(|| was.max(left.map(|left| at.saturating_sub(left))).unwrap_or(at))
    }
}

/// When you last looked at bot `id` before the visit you're on (ms), of a box's `run` folder; none
/// where you never came to it.
pub fn before_visit(run: &std::path::Path, id: &str) -> Option<i64> {
    let kept: Value = serde_json::from_str(&kuvo_store::files::text_of(&run.join("bots-seen/seen.json"))?).ok()?;
    kept["before"][id].as_i64().or(kept["bots"][id].as_i64())
}

impl Bots {
    /// `id` seen at `at` (ms; a time before the one kept leaves that), kept.
    pub(crate) fn note_seen(&self, id: &str, at: i64, look: Look) -> std::io::Result<()> {
        let _lock = kuvo_store::locks::OwnedLock::acquire(
            &self.inner.run.join(".bots-seen.lock"),
            Duration::from_secs(10),
        )?;
        let here = |seen: std::collections::HashMap<String, i64>| -> Map<String, Value> {
            seen.into_iter()
                .filter(|(each, _)| each == id || BotHere::read(&self.inner.bots, each).is_some())
                .map(|(each, at)| (each, json!(at)))
                .collect()
        };
        let (mut seen, mut before) = (here(self.seen()), here(self.kept_times("before")));
        let was = seen.get(id).and_then(Value::as_i64);
        if let Some(last) = look.last_before(was, at) {
            before.insert(id.to_owned(), json!(last));
        }
        seen.insert(id.to_owned(), json!(was.unwrap_or(0).max(at)));
        let text = serde_json::to_string(&json!({ "bots": seen, "before": before })).expect("JSON");
        kuvo_store::files::write_secret(
            &self.inner.run.join("bots-seen/seen.json"),
            text.as_bytes(),
        )
    }

    /// `POST kuvo/bots/<id>/seen`.
    pub(super) async fn seen_now(&self, id: &str, look: Look) -> Result<(), (u16, String)> {
        let Some(bot) = BotHere::read(&self.inner.bots, id) else {
            return Err((404, BOT_GONE.into()));
        };
        let bots = self.clone();
        let noted = {
            let id = id.to_owned();
            tokio::task::spawn_blocking(move || {
                bots.note_seen(&id, kuvo_store::now_ms(), look)
            })
            .await
        };
        if !matches!(noted, Ok(Ok(()))) {
            return Err((
                500,
                "It couldn’t be marked as seen just now. Try again in a moment.".into(),
            ));
        }
        self.changed();
        // The list may still show the previous turn's unread point. Read the conversation
        // itself, whether or not the newly ended turn has made it into the list yet.
        self.inner
            .engine
            .mark_read(&bot.session, None)
            .await
            .map_err(|_| {
                (
                    502,
                    "Its conversation couldn’t be marked as read just now. Try again in a moment."
                        .into(),
                )
            })?;
        self.inner.sessions.request_read_refresh();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_visit_says_when_you_left_where_you_do() {
        assert_eq!(Look::of("kuvo/bots/bot_a/seen"), Look::Still);
        assert_eq!(Look::of("kuvo/bots/bot_a/seen?visit=0"), Look::Came { ago: 0, left: None });
        assert_eq!(Look::of("kuvo/bots/bot_a/seen?visit=20&left=5000"), Look::Came { ago: 20, left: Some(5000) });
        assert_eq!(Look::of("kuvo/bots/bot_a/seen?visit=20&left=-5"), Look::Came { ago: 20, left: None });
    }

    #[test]
    fn a_visit_counts_from_when_you_last_looked_and_only_once() {
        let came = Look::Came { ago: 10, left: Some(400) };
        // Looked at 500, away since 600 with it open, back at 990.
        assert_eq!(came.last_before(Some(500), 1000), Some(600));
        assert_eq!(Look::Came { ago: 10, left: None }.last_before(Some(500), 1000), Some(500));
        // Told again: its answer didn't arrive. And a look while you stay begins no visit.
        assert_eq!(came.last_before(Some(995), 1000), None);
        assert_eq!(Look::Still.last_before(Some(500), 1000), None);
        // Never looked at before: nothing is new since.
        assert_eq!(Look::Came { ago: 10, left: None }.last_before(None, 1000), Some(1000));
    }
}
