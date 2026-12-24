//! Coordination between the independent keeper and a rented resident. File locks
//! disappear on process exit, including a cold start from a disk snapshot.
use crate::locks::{self, FileLock};
use std::{io, path::Path, time::Duration};

const TURNS: &str = "run/.rental-turns.lock";
const PREPARING: &str = "run/.rental-preparing.lock";

/// From admission through the end of the turn. On Unix the keeper starts the
/// switch asynchronously. After it drops its lock, previous still names the
/// outgoing resident's bin until the shell has stopped it and changed the link.
pub fn turn(home: &Path) -> io::Result<FileLock> {
    let guard = locks::try_shared_file_lock(&home.join(TURNS))?;
    if let Some(previous) = crate::files::text_of(&home.join("run/previous"))
        && std::fs::read_link(home.join("bin")).is_ok_and(|bin| bin == Path::new(previous.trim()))
    {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    Ok(guard)
}

pub fn switch(home: &Path) -> io::Result<FileLock> {
    locks::try_file_lock(&home.join(TURNS))
}

/// Only local staging needs protection. Network requests can stop with the VM.
pub fn prepare(home: &Path) -> io::Result<FileLock> {
    locks::try_file_lock(&home.join(PREPARING))
}

pub struct Standby {
    _turns: Option<FileLock>,
    _preparing: Option<FileLock>,
}

/// Once user idle time has elapsed, allow a two-minute trial and a minute
/// of slack. Never restart the idle clock for maintenance, even on retries.
pub fn standby(home: &Path, overdue: Duration) -> Option<Standby> {
    let turns = switch(home).ok();
    let preparing = prepare(home).ok();
    if overdue < Duration::from_secs(180)
        && (turns.is_none() || preparing.is_none() || home.join("run/previous").exists())
    {
        return None;
    }
    Some(Standby {
        _turns: turns,
        _preparing: preparing,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rental_prepares_during_turns_and_switches_only_between_them() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        std::fs::create_dir(home.join("run")).unwrap();
        let first = turn(home).unwrap();
        let second = turn(home).unwrap();
        drop(prepare(home).unwrap());
        drop(first);
        assert_eq!(switch(home).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        drop(second);
        let switching = switch(home).unwrap();
        assert_eq!(turn(home).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert!(standby(home, Duration::ZERO).is_none());
        drop(switching);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("versions/old/bin", home.join("bin")).unwrap();
            std::fs::write(home.join("run/previous"), "versions/old/bin").unwrap();
            assert_eq!(turn(home).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        }
    }

    #[test]
    fn a_rental_can_sleep_during_checks_and_downloads_but_gives_staging_and_trial_three_minutes() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        std::fs::create_dir(home.join("run")).unwrap();
        for marker in ["keeper-check-now", "keeper-checking", "keeper-update-step"] {
            std::fs::write(home.join("run").join(marker), "downloading").unwrap();
        }
        let asleep = standby(home, Duration::ZERO).unwrap();
        assert_eq!(prepare(home).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert_eq!(switch(home).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        drop(asleep);
        let staging = prepare(home).unwrap();
        assert!(standby(home, Duration::from_secs(179)).is_none());
        let asleep = standby(home, Duration::from_secs(180)).unwrap();
        drop(staging);
        assert!(switch(home).is_err());
        drop(asleep);
        std::fs::write(home.join("run/previous"), "versions/old/bin").unwrap();
        assert!(standby(home, Duration::from_secs(179)).is_none());
        assert!(standby(home, Duration::from_secs(180)).is_some());
    }
}
