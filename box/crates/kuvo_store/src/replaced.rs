//! COMPAT(0.8.1): files 0.7.2 and the betas of 0.8.0 kept, and what keeps the same today. Until an
//! update from one of them is confirmed, that version finds each as it left it. Then they go. This
//! goes with what still reads them (`session_seed/old.rs`).

use crate::{files, kuvo_updates::on_trial};
use kuvo_os::timer_fires::{self, Timer};
use std::{fs, io, path::{Path, PathBuf}, time::Duration};

/// Each, and what's to be there before it goes.
const REPLACED: &[(&str, &str)] = &[
    ("run/lists/sessions.json", "run/lists/sessions-v2.sqlite"),
    ("run/lists/sessions-v1.sqlite", "run/lists/sessions-v2.sqlite"),
    ("run/work/background.json", "run/work/background"),
    ("agents/usage/insights-kept-rust.json", "agents/usage/answers"),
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

/// Removes those whose replacement is there. The others stay for the next start: one that can't be
/// read or removed leaves the rest to go, and the first error is told.
pub fn remove(home: &Path) -> io::Result<()> {
    let mut failed = None;
    let mut each = |done: io::Result<()>| if let Err(error) = done { failed.get_or_insert(error); };
    for (old, new) in REPLACED {
        for beside in ["", "-wal", "-shm"] {
            let file = home.join(format!("{old}{beside}"));
            if !on_trial(home) && home.join(new).exists() && file.exists() { each(files::remove_file_synced(&file)); }
        }
    }
    for kept in crate::work::ALL {
        if on_trial(home) { break; }
        each(kept.taken_in(&home.join("run")).map_err(io::Error::other).and_then(|old| old.map_or(Ok(()), |old| files::remove_file_synced(&old))));
    }
    for peer in fs::read_dir(home.join("run/peers")).into_iter().flatten().flatten() {
        if on_trial(home) { break; }
        each(crate::peer_copies::take_in_all(&peer.path()));
    }
    failed.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;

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

        for file in ["library-v1.json", "conversations/ses_a.json", "lists-v1.json"] { write(&format!("run/peers/key/{file}")); }
        remove(home.path()).unwrap();
        assert_eq!(["library-v1.json", "conversations", "lists-v1.json"].map(|file| at("run/peers/key").join(file).exists()), [false, false, true]);

        // One that can't be read stays, and the rest goes all the same.
        write("run/work/told.json");
        write("box/worktrees.json");
        fs::write(at("box/worktrees.json"), "{").unwrap();
        write("run/peers/key/library-v1.json");
        assert!(remove(home.path()).is_err());
        assert!(!at("run/work/told.json").exists() && at("run/work/work.db").exists());
        assert!(at("box/worktrees.json").exists() && !at("run/peers/key/library-v1.json").exists());
    }
}
