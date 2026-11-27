//! When you last saw each bot here (PROTOCOL.md, "What a bot is doing now", Seen): a client says so
//! as it shows you a bot (`POST kuvo/bots/<id>/seen`), and from then on what its sessions did
//! before is no longer Done, nor a hard stop Blocked, on any client. Kept in
//! `run/bots-seen/seen.json` (`{"bots": {"<id>": <ms>}}`, written whole); a bot that no longer
//! lives here is let go as it's next written.

use std::time::Duration;

use serde_json::{Map, Value, json};

use super::{Bots, here::BotHere};

const GONE: &str = "That bot isn’t there any more.";

impl Bots {
    /// `id` seen at `at` (ms; a time before the one kept leaves that), kept.
    fn note_seen(&self, id: &str, at: i64) -> std::io::Result<()> {
        let _lock = kuvo_store::locks::OwnedLock::acquire(
            &self.inner.run.join(".bots-seen.lock"),
            Duration::from_secs(10),
        )?;
        let mut seen: Map<String, Value> = self
            .seen()
            .into_iter()
            .filter(|(each, _)| each == id || BotHere::read(&self.inner.bots, each).is_some())
            .map(|(each, at)| (each, json!(at)))
            .collect();
        let was = seen.get(id).and_then(Value::as_i64).unwrap_or(0);
        seen.insert(id.to_owned(), json!(was.max(at)));
        let text = serde_json::to_string(&json!({ "bots": seen })).expect("JSON");
        kuvo_store::files::write_secret(
            &self.inner.run.join("bots-seen/seen.json"),
            text.as_bytes(),
        )
    }

    /// `POST kuvo/bots/<id>/seen`.
    pub(super) async fn seen_now(&self, id: &str) -> Result<(), (u16, String)> {
        if BotHere::read(&self.inner.bots, id).is_none() {
            return Err((404, GONE.into()));
        }
        let bots = self.clone();
        let noted = {
            let id = id.to_owned();
            tokio::task::spawn_blocking(move || {
                bots.note_seen(&id, jiff::Timestamp::now().as_millisecond())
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
        Ok(())
    }
}
