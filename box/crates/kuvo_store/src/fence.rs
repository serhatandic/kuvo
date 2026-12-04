//! One writer per home across a release switch.
//!
//! A resident claims the home's epoch as it starts, while it holds the resident lock (which a
//! resident keeps until its stop is written). The lock alone can be lost: removed, or reclaimed
//! for a process taken for gone. An older resident still running when another has claimed the
//! home finds another epoch there: its next store write is refused, and it stops. The keeper and
//! other processes never claim an epoch, so their writes are never fenced.

use std::{
    io,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// The file in `run` that names the resident owning the home.
pub const EPOCH: &str = "resident-epoch";

static CLAIMED: Mutex<Option<(PathBuf, String)>> = Mutex::new(None);

/// Take the home for this process: from now on another resident's claim fences it.
pub fn claim(run: &Path, epoch: &str) -> io::Result<()> {
    let path = run.join(EPOCH);
    // (Written before this process is fenced by it, so the claim itself always lands.)
    *CLAIMED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    crate::files::write_secret(&path, epoch.as_bytes())?;
    *CLAIMED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
        Some((path, epoch.to_owned()));
    Ok(())
}

/// Whether another resident has claimed this process's home since it did.
/// A missing epoch (a home being erased) fences nothing.
pub fn superseded() -> bool {
    let claimed = CLAIMED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    claimed.is_some_and(|(path, epoch)| match std::fs::read(&path) {
        Ok(current) => current != epoch.as_bytes(),
        Err(_) => false,
    })
}

/// Refuse a write from a resident that another has replaced.
pub fn check() -> io::Result<()> {
    if superseded() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "A newer box took over this computer's files; this one no longer writes.",
        ));
    }
    Ok(())
}

/// The file this process claimed, to watch for a successor.
pub fn claimed_path() -> Option<PathBuf> {
    CLAIMED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .map(|(path, _)| path.clone())
}
