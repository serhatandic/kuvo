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
}

/// Each session with background work still counting, from `run/work/background.json`.
pub fn at_work(run: &Path, now: u64) -> HashMap<String, AtWork> {
    let kept: Value = crate::files::text_of(&run.join("work/background.json"))
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let mut rows = HashMap::<String, AtWork>::new();
    for (id, work) in kept.as_object().into_iter().flat_map(|places| places.values())
        .flat_map(|place| place["sessions"].as_object().into_iter().flatten()) {
        let counting = |kind: &str, field: &'static str| work[kind].as_array().into_iter().flatten()
            .filter_map(move |row| row[field].as_f64())
            .filter(|at| (now as f64 - at) < AT_WORK_LIMIT as f64)
            .map(|at| (at + AT_WORK_LIMIT as f64).ceil() as u64)
            .max();
        let own = counting("commands", "started").max(counting("tasks", "since"));
        let Some(until) = own.max(counting("subagents", "since")) else { continue };
        let found = AtWork { until, only_subagents: own.is_none() };
        rows.entry(id.clone())
            .and_modify(|was| *was = AtWork { until: was.until.max(until), only_subagents: was.only_subagents && found.only_subagents })
            .or_insert(found);
    }
    rows
}
