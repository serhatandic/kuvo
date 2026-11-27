//! What each session wrote to another with send_message lately (`run/work/sent.json`, the
//! TypeScript box's file, which reads it so a lead isn't told the same again, #768). Here a
//! session's message to its starter isn't delivered at all (its turn's end is its report), so
//! nothing here needs reading it.

use std::time::Duration;

use kuvo_store::locks::{OnBusy, StaleLock};
use serde::{Deserialize, Serialize};

use super::Work;

/// How much of each is kept, how many to each it wrote to, of how many sessions, for how long.
const KEPT_TEXT: usize = 8000;
const EACH: usize = 4;
const MOST_KEPT: usize = 16;
const SESSIONS: usize = 100;
const KEPT_FOR: i64 = 86_400_000;

#[derive(Clone, Deserialize, Serialize)]
struct Sent {
    to: String,
    text: String,
    at: i64,
}

/// Words as they're compared: whitespace aside.
fn plain(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cut(text: &str) -> String {
    text.chars().take(KEPT_TEXT).collect()
}

impl Work {
    fn read_sent(&self) -> Vec<(String, Vec<Sent>)> {
        let file = self.records.folder().join("sent.json");
        let kept: serde_json::Map<String, serde_json::Value> = std::fs::read(file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        kept.into_iter()
            .map(|(session, list)| (session, serde_json::from_value(list).unwrap_or_default()))
            .collect()
    }

    /// `session` wrote `text` to `to` (send_message), now.
    pub fn note_sent(&self, session: &str, to: &str, text: &str) {
        let words = cut(&plain(text));
        if words.is_empty() {
            return;
        }
        let folder = self.records.folder();
        let _ = std::fs::create_dir_all(folder);
        let _lock = StaleLock::acquire(
            &folder.join(".sent.lock"),
            Duration::from_secs(10),
            Duration::from_secs(3),
            OnBusy::Proceed,
        );
        let now = jiff::Timestamp::now().as_millisecond();
        let mut all = self.read_sent();
        let mut kept: Vec<Sent> = all
            .iter()
            .find(|(id, _)| id == session)
            .map(|(_, list)| list.clone())
            .unwrap_or_default();
        kept.retain(|each| now - each.at < KEPT_FOR);
        kept.push(Sent {
            to: to.into(),
            text: words,
            at: now,
        });
        // (Its latest few to each: writing to others doesn't push out what it sent its starter.)
        let its: Vec<Sent> = kept
            .iter()
            .enumerate()
            .filter(|(index, each)| {
                kept[index + 1..]
                    .iter()
                    .filter(|later| later.to == each.to)
                    .count()
                    < EACH
            })
            .map(|(_, each)| each.clone())
            .collect();
        let its = its[its.len().saturating_sub(MOST_KEPT)..].to_vec();
        // Last, as the latest: the oldest are let go first.
        all.retain(|(id, _)| id != session);
        all.push((session.into(), its));
        let all = &all[all.len().saturating_sub(SESSIONS)..];
        let map: serde_json::Map<String, serde_json::Value> = all
            .iter()
            .map(|(id, list)| (id.clone(), serde_json::json!(list)))
            .collect();
        if let Ok(bytes) = serde_json::to_vec(&map) {
            let _ = kuvo_store::files::write_secret(&folder.join("sent.json"), &bytes);
        }
    }
}
