//! While this process brings kept data over to a newer form it says so in `run/serve.moving`: what keeps
//! it gives it far longer, and nobody restarts it in the middle.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

use crate::files;

const MOVING: &str = "serve.moving";

/// How many pieces of work move data in each home right now.
static UNDER_WAY: Mutex<Option<HashMap<PathBuf, usize>>> = Mutex::new(None);

fn under_way() -> MutexGuard<'static, Option<HashMap<PathBuf, usize>>> {
    UNDER_WAY.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Said for as long as this is held.
#[must_use]
pub struct Moving(PathBuf);

impl Moving {
    pub fn begins(run: &Path) -> Self {
        let mut homes = under_way();
        let count = homes.get_or_insert_default().entry(run.to_owned()).or_default();
        *count += 1;
        if *count == 1
            && let Err(error) = files::write_atomic_unflushed(&run.join(MOVING), format!("{} {}\n", std::process::id(), crate::now_ms()).as_bytes())
        {
            eprintln!("Noting that data is brought over: {error}");
        }
        Self(run.to_owned())
    }
}

impl Drop for Moving {
    fn drop(&mut self) {
        let mut homes = under_way();
        let Some(count) = homes.as_mut().and_then(|homes| homes.get_mut(&self.0)) else { return };
        *count -= 1;
        if *count == 0 {
            homes.as_mut().map(|homes| homes.remove(&self.0));
            let _ = std::fs::remove_file(self.0.join(MOVING));
        }
    }
}

/// Since when the process `pid` says it's bringing data over. (One that was cut off leaves its note, which
/// says nothing of the next.)
pub fn since(run: &Path, pid: u32) -> Option<i64> {
    let note = files::text_of(&run.join(MOVING))?;
    let (by, at) = note.trim().split_once(' ')?;
    (by.parse() == Ok(pid)).then(|| at.parse().ok()).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_said_until_the_last_of_them_is_done() {
        let run = tempfile::tempdir().unwrap();
        let this = std::process::id();
        assert_eq!(since(run.path(), this), None);
        let first = Moving::begins(run.path());
        let second = Moving::begins(run.path());
        drop(first);
        assert!(since(run.path(), this).is_some() && since(run.path(), this + 1).is_none());
        drop(second);
        assert!(!run.path().join(MOVING).exists());
    }
}
