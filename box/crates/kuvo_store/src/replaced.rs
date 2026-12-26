//! COMPAT(0.8.1): files 0.7.2 and the betas of 0.8.0 kept, and what keeps the same today. Until an
//! update from one of them is confirmed, that version finds each as it left it. Then they go. This
//! goes with what still reads them (`session_seed/old.rs`).

use crate::{files, kuvo_updates::on_trial};
use kuvo_os::timer_fires::{self, Timer};
use std::{io, path::{Path, PathBuf}, time::Duration};

/// Each, and what's to be there before it goes.
const REPLACED: &[(&str, &str)] = &[
    ("run/lists/sessions.json", "run/lists/sessions-v2.sqlite"),
    ("run/lists/sessions-v1.sqlite", "run/lists/sessions-v2.sqlite"),
];

/// Every start reads what it needs of them well before.
const FIRST: Duration = Duration::from_secs(10 * 60);

pub async fn follow(home: PathBuf) {
    loop {
        timer_fires::sleep(Timer::ReplacedFiles, FIRST).await;
        if !on_trial(&home) { break; }
    }
    let removed = tokio::task::spawn_blocking(move || remove(&home)).await;
    if let Err(error) = removed.map_err(io::Error::other).and_then(|removed| removed) {
        eprintln!("Kuvo could not remove what an earlier version kept: {error}");
    }
}

/// Removes those whose replacement is there. The others stay for the next start.
pub fn remove(home: &Path) -> io::Result<()> {
    for (old, new) in REPLACED {
        if on_trial(home) || !home.join(new).try_exists()? { continue; }
        for beside in ["", "-wal", "-shm"] {
            let file = home.join(format!("{old}{beside}"));
            if file.try_exists()? {
                files::remove_file_synced(&file)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn what_an_earlier_version_kept_stays_until_its_update_is_confirmed() {
        let home = tempfile::tempdir().unwrap();
        let at = |file: &str| home.path().join(file);
        let write = |file: &str| {
            fs::create_dir_all(at(file).parent().unwrap()).unwrap();
            fs::write(at(file), "{}").unwrap();
        };
        for (old, _) in REPLACED { write(old); }
        write("run/lists/sessions-v1.sqlite-wal");
        remove(home.path()).unwrap();
        assert!(REPLACED.iter().all(|(old, _)| at(old).exists()), "nothing took its place yet");
        for (_, new) in REPLACED { write(new); }
        write("run/previous");
        remove(home.path()).unwrap();
        assert!(REPLACED.iter().all(|(old, _)| at(old).exists()), "the update can still go back");
        fs::remove_file(at("run/previous")).unwrap();
        remove(home.path()).unwrap();
        assert!(!REPLACED.iter().any(|(old, _)| at(old).exists()) && !at("run/lists/sessions-v1.sqlite-wal").exists());
        assert!(REPLACED.iter().all(|(_, new)| at(new).exists()));
    }
}
