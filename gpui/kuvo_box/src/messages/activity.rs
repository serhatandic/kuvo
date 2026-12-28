//! What a running turn is doing, as its computer says it (`activity`: PROTOCOL.md, "What a turn
//! is doing"). Its words, where its worker looks and when each may change are decided there.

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
    /// The line as its parts (none from a computer that says only its title).
    pub line: Option<Line>,
    /// A bot is at it by itself: you wait for nothing it says.
    pub unasked: bool,
    /// Why it is, in its computer's words ("Working for Neon"): none from one that doesn't say.
    pub why: Option<String>,
    /// Higher in what's newer.
    pub(super) order: u64,
}

/// What a turn's last step does or did, and what follows it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Line {
    /// Which step it's about: the same one's words only turn from doing to done.
    #[serde(default)]
    pub step: String,
    #[serde(default)]
    pub verb: String,
    #[serde(default)]
    pub object: String,
    #[serde(default)]
    pub running: bool,
    /// Where its worker looks: `start`, `work`, `think`, `you` or `shut`.
    #[serde(default)]
    pub look: String,
    /// How often the turn has nodded: once more for each step that finished.
    #[serde(default)]
    pub nods: u32,
    /// Said after its words at once ("failed").
    #[serde(default)]
    pub note: Option<String>,
    /// Said in the note's place from `from` milliseconds on, its time where the braces are.
    #[serde(default)]
    pub timed: Option<String>,
    #[serde(default)]
    pub from: u64,
    #[serde(default, rename = "elapsed", deserialize_with = "since")]
    pub since: Option<Instant>,
}

fn since<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Instant>, D::Error> {
    Ok(ago(Option::deserialize(from)?))
}

fn ago(elapsed: Option<u64>) -> Option<Instant> {
    Instant::now().checked_sub(Duration::from_millis(elapsed?))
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
            line: Option<Line>,
            #[serde(default)]
            unasked: bool,
            #[serde(default)]
            why: Option<String>,
            #[serde(default)]
            order: u64,
        }
        let Said { title, mark, phase, elapsed, steps, line, unasked, why, order } = Said::deserialize(from)?;
        Ok(Activity { title, mark, phase, since: ago(elapsed), steps, line, unasked, why, order })
    }
}

impl Activity {
    /// This one, said after `before`: what goes on began when it was first said to.
    pub(super) fn after(mut self, before: &Activity) -> Activity {
        if self.phase == before.phase {
            self.since = first(self.since, before.since);
        }
        if let (Some(now), Some(was)) = (&mut self.line, &before.line)
            && (&now.step, &now.timed) == (&was.step, &was.timed)
        {
            now.since = first(now.since, was.since);
        }
        self
    }
}

/// When something began, as it was first heard, where both say the same moment.
fn first(now: Option<Instant>, was: Option<Instant>) -> Option<Instant> {
    match (now, was) {
        (Some(now), Some(was)) if now.saturating_duration_since(was).max(was.saturating_duration_since(now)) < SAME => Some(was),
        _ => now,
    }
}

/// None for one this app can't read, rather than no conversation.
pub(super) fn or_none<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Activity>, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(from)?).ok())
}
