//! What a running turn is doing, as its computer says it (`activity`: PROTOCOL.md, "What a turn
//! is doing"). Its words, its mark and when each may change are decided there.

use std::time::{Duration, Instant};

use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// How far apart two reads of when the same thing began may be, for the way they took to come.
const SAME: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activity {
    /// "Running a command".
    pub title: String,
    /// Which mark stands for it: `think`, `look`, `make`, `other`, `you` or `none`.
    pub mark: String,
    /// What it's doing, for telling one from the next.
    pub phase: String,
    /// When it began (none where its words say how long already).
    pub since: Option<Instant>,
    /// The steps the turn has finished (none where they weren't all heard).
    pub steps: Option<usize>,
    /// Higher in what's newer.
    pub(super) order: u64,
}

impl<'de> Deserialize<'de> for Activity {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Activity, D::Error> {
        #[derive(Deserialize)]
        struct Said {
            title: String,
            #[serde(default)]
            mark: String,
            #[serde(default)]
            phase: String,
            #[serde(default)]
            elapsed: Option<u64>,
            #[serde(default)]
            steps: Option<usize>,
            #[serde(default)]
            order: u64,
        }
        let Said { title, mark, phase, elapsed, steps, order } = Said::deserialize(from)?;
        let since = elapsed.and_then(|elapsed| Instant::now().checked_sub(Duration::from_millis(elapsed)));
        Ok(Activity { title, mark, phase, since, steps, order })
    }
}

impl Activity {
    /// This one, said after `before`: what goes on began when it was first said to.
    pub(super) fn after(mut self, before: &Activity) -> Activity {
        if self.phase == before.phase
            && let (Some(now), Some(was)) = (self.since, before.since)
            && now.saturating_duration_since(was).max(was.saturating_duration_since(now)) < SAME
        {
            self.since = Some(was);
        }
        self
    }
}

/// None for one this app can't read, rather than no conversation.
pub(super) fn or_none<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Activity>, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(from)?).ok())
}
