//! Who starts a turn is known where its message is handed over (a wake-up, a bot's group, an
//! agent's letter), not where the turn runs: the hand-over marks the conversation, and the turn
//! that starts there next takes the mark. A mark not taken in ten minutes goes.

use std::{collections::BTreeMap, sync::Mutex, time::{Duration, Instant}};

use crate::catalog::StartedBy;

static MARKS: Mutex<BTreeMap<String, (StartedBy, Instant)>> = Mutex::new(BTreeMap::new());
const KEPT: Duration = Duration::from_secs(600);

/// The next turn in `session` was started by `by`.
pub fn mark(session: &str, by: StartedBy) {
    if let Ok(mut marks) = MARKS.lock() {
        marks.retain(|_, (_, at)| at.elapsed() < KEPT);
        if marks.len() < 1024 {
            marks.insert(session.to_owned(), (by, Instant::now()));
        }
    }
}

/// Who started the turn starting now in `session`, where a hand-over said.
pub fn take(session: &str) -> Option<StartedBy> {
    let (by, at) = MARKS.lock().ok()?.remove(session)?;
    (at.elapsed() < KEPT).then_some(by)
}
