//! The shared background-work inventory used by the session list and the work readers.

use std::{collections::{HashMap, HashSet}, path::Path};

use serde_json::Value;

/// How long unfinished background work still counts as work (milliseconds).
pub const AT_WORK_LIMIT: u64 = 6 * 3_600_000;

pub fn active_sessions(run: &Path, now: u64) -> HashSet<String> {
    active_sessions_until(run, now).0
}

/// Earliest loss of an active session, from the same file read.
pub fn active_sessions_until(run: &Path, now: u64) -> (HashSet<String>, Option<u64>) {
    let rows = at_work(run, now);
    let next = rows.values().map(|work| work.until).min();
    (rows.into_keys().collect(), next)
}

/// What a session left going on at work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtWork {
    /// When the last of it stops counting as work (ms).
    pub until: u64,
    /// Only subagents: no command or task of its own.
    pub only_subagents: bool,
    /// Subagents its agent keeps going in the background, still counting: at work (#5751), as
    /// a command it left isn't.
    pub subagents: bool,
}

/// Each session with background work still counting, from `run/work/background.json`.
pub fn at_work(run: &Path, now: u64) -> HashMap<String, AtWork> {
    Kept::read(run).at_work(now)
}

/// What `run/work/background.json` keeps, read once: each place's sessions and what each left
/// going (commands, tasks, and the subagents its agent keeps going in the background).
pub struct Kept(Value);

impl Kept {
    pub fn read(run: &Path) -> Self {
        Self(crate::files::text_of(&run.join("work/background.json"))
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default())
    }

    fn sessions(&self) -> impl Iterator<Item = (&String, &Value)> {
        self.0.as_object().into_iter().flat_map(|places| places.values())
            .flat_map(|place| place["sessions"].as_object().into_iter().flatten())
    }

    /// Each session with background work still counting at `now`.
    pub fn at_work(&self, now: u64) -> HashMap<String, AtWork> {
        let mut rows = HashMap::<String, AtWork>::new();
        for (id, work) in self.sessions() {
            let counting = |kind: &str, field: &'static str| work[kind].as_array().into_iter().flatten()
                .filter_map(move |row| row[field].as_f64())
                .filter(|at| (now as f64 - at) < AT_WORK_LIMIT as f64)
                .map(|at| (at + AT_WORK_LIMIT as f64).ceil() as u64)
                .max();
            let own = counting("commands", "started").max(counting("tasks", "since"));
            let subagents = counting("subagents", "since");
            let Some(until) = own.max(subagents) else { continue };
            let found = AtWork { until, only_subagents: own.is_none(), subagents: subagents.is_some() };
            rows.entry(id.clone())
                .and_modify(|was| *was = AtWork { until: was.until.max(until), only_subagents: was.only_subagents && found.only_subagents, subagents: was.subagents || found.subagents })
                .or_insert(found);
        }
        rows
    }

    /// The subagents an agent keeps going in the background that still count at `now`, by id.
    pub fn subagents(&self, now: u64) -> HashSet<String> {
        self.sessions()
            .flat_map(|(_, work)| work["subagents"].as_array().into_iter().flatten())
            .filter(|row| row["since"].as_f64().is_some_and(|at| (now as f64 - at) < AT_WORK_LIMIT as f64))
            .filter_map(|row| row["id"].as_str().map(str::to_owned))
            .collect()
    }
}

/// Whether a subagent is at work: the box's one rule (#5601, #5606), the same for every coding
/// agent, which the Activity card, the Subagents tab and the sidebar all draw.
///
/// - `kept`: its agent keeps it going in the background (and it still counts, [`AT_WORK_LIMIT`]);
/// - else it's at work while its own turn runs (`turn`: never a command it left running) and what
///   started it is at work (`starter`: the conversation's own turn, or a subagent at work above
///   it), and it's work here at all (`counts`: not a copy that moved away, not a review's part, and
///   with work of its own). So a foreground subagent whose end was missed stops counting when its
///   starter's turn ends.
pub fn subagent_at_work(kept: bool, turn: bool, starter: bool, counts: bool) -> bool {
    kept || (turn && starter && counts)
}
