//! How far a box is with its start, as it says itself in `run/serve.step`. What keeps it goes by that, and
//! so do the holders of its coding agents, which wait for it.
use std::{io, path::Path};

use crate::files;

/// How long a start may stay at one step.
pub const STEP_MS: i64 = 180_000;
/// How long where it says that it brings data over (`moving`).
pub const MOVING_MS: i64 = 30 * 60 * 1000;

const STEP: &str = "serve.step";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub pid: u32,
    pub reached: i64,
    pub name: String,
}

/// This process is at the step `name` of its start.
pub fn note(run: &Path, name: &str) -> io::Result<()> {
    let step = format!("{}\n{}\n{name}\n", std::process::id(), crate::now_ms());
    files::write_atomic_unflushed(&run.join(STEP), step.as_bytes())
}

/// The start is over.
pub fn over(run: &Path) -> io::Result<()> {
    match std::fs::remove_file(run.join(STEP)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The step that was noted last. One whose start was cut off leaves its own.
pub fn step(run: &Path) -> Option<Step> {
    let entry = files::text_of(&run.join(STEP))?;
    let mut lines = entry.lines();
    Some(Step { pid: lines.next()?.parse().ok()?, reached: lines.next()?.parse().ok()?, name: lines.next()?.to_owned() })
}
