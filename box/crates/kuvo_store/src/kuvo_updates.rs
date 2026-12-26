//! Which versions of Kuvo this computer gets (`box/kuvo-updates.json`): betas too, or only full
//! releases. It's chosen in the settings' database, and written out for its updater, which reads that
//! file by itself (`kuvo_keeper`), so it holds whatever else of Kuvo runs.

use std::{io, path::{Path, PathBuf}, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::settings_store::{self, UPDATES};

pub const FILE: &str = "box/kuvo-updates.json";

#[derive(Default, Deserialize, Serialize)]
struct Kept {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    betas: Option<bool>,
    /// COMPAT(2027-03-25): (since 2026-12-25) written from the settings' database. A beta that kept the
    /// choice here leaves that out: then it was made there. Goes with `earlier_files`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    chosen_elsewhere: bool,
}

/// What a beta kept, as the settings' database does.
pub(crate) fn earlier(bytes: &[u8]) -> io::Result<Map<String, Value>> {
    Ok(serde_json::from_slice::<Kept>(bytes)?.betas.map(|betas| ("betas".to_owned(), betas.into())).into_iter().collect())
}

/// Whether the file says what the database said, not what an earlier version was told.
pub(crate) fn is_written_out(home: &Path) -> bool {
    kept(home).is_ok_and(|kept| kept.chosen_elsewhere)
}

fn kept(home: &Path) -> io::Result<Kept> {
    match crate::files::read(&home.join(FILE))? {
        Some(bytes) => Ok(serde_json::from_slice(&bytes)?),
        None => Ok(Kept::default()),
    }
}

/// Whether it gets betas, as a person chose; none: nobody did, and it goes on with the kind it has.
/// (Unreadable is none too: a computer never stops updating for it.) As the updater reads it.
pub fn betas(home: &Path) -> Option<bool> {
    kept(home).unwrap_or_default().betas
}

/// The same as it's kept with the other settings; an unreadable choice is an error: it isn't told as nobody's.
pub fn chosen_betas(home: &Path) -> io::Result<Option<bool>> {
    match settings_store::read(home, UPDATES)?.get("betas") {
        None => Ok(None),
        Some(Value::Bool(betas)) => Ok(Some(*betas)),
        Some(_) => Err(io::Error::new(io::ErrorKind::InvalidData, "which versions this computer gets isn't true or false")),
    }
}

/// Its updater has it once `follow` wrote it out: only that writes there, so the file never says what
/// wasn't saved after all.
pub fn choose_betas(home: &Path, betas: Option<bool>) -> io::Result<()> {
    settings_store::change(home, UPDATES, |kept| {
        match betas {
            Some(betas) => kept.insert("betas".into(), betas.into()),
            None => kept.shift_remove("betas"),
        };
        Ok(())
    })
}

/// Writes what's chosen for the updater, from now on: also what was chosen just before this computer
/// stopped, and again where it couldn't be written.
pub async fn follow(home: PathBuf) {
    let mut chosen = settings_store::changes(&home, &[UPDATES]);
    let mut said = None;
    loop {
        let at = home.clone();
        let failed = tokio::task::spawn_blocking(move || write_out(&at)).await.map_err(io::Error::other).flatten().err().map(|error| error.to_string());
        if let Some(error) = failed.as_ref().filter(|_| failed != said) {
            eprintln!("Kuvo could not write for its updater which versions this computer gets: {error}");
        }
        tokio::select! {
            () = chosen.changed() => {}
            () = tokio::time::sleep(Duration::from_secs(30)), if failed.is_some() => {}
        }
        said = failed;
    }
}

pub(crate) fn write_out(home: &Path) -> io::Result<()> {
    let betas = chosen_betas(home)?;
    if kept(home).is_ok_and(|kept| kept.betas == betas) {
        return Ok(());
    }
    let file = home.join(FILE);
    match betas {
        None => crate::files::remove_file_synced(&file)?,
        Some(_) => crate::files::write_atomic(&file, &serde_json::to_vec(&Kept { betas, chosen_elsewhere: true })?)?,
    }
    settings_store::written_out(home)
}

/// Whether a computer running `version` gets betas: as chosen, else as the version it runs is one.
pub fn gets_betas(chosen: Option<bool>, version: &str) -> bool {
    chosen.unwrap_or_else(|| version.contains(BETA))
}

/// The mark of a beta in its version.
pub const BETA: &str = "-beta.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_is_kept_and_nobodys_leaves_no_file() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(betas(home.path()), None);
        for chosen in [Some(true), Some(false), None] {
            let before = betas(home.path());
            choose_betas(home.path(), chosen).unwrap();
            assert_eq!((betas(home.path()), chosen_betas(home.path()).unwrap()), (before, chosen), "only what's saved is written out");
            write_out(home.path()).unwrap();
            assert_eq!(betas(home.path()), chosen);
        }
        assert!(!home.path().join(FILE).exists());
        // Stopped before it was written out, or damaged: it's written again.
        choose_betas(home.path(), Some(true)).unwrap();
        write_out(home.path()).unwrap();
        for file in [None, Some("{")] {
            std::fs::remove_file(home.path().join(FILE)).unwrap();
            if let Some(text) = file { std::fs::write(home.path().join(FILE), text).unwrap(); }
            assert_eq!(betas(home.path()), None);
            write_out(home.path()).unwrap();
            assert_eq!(betas(home.path()), Some(true));
        }
        // What's no choice is said to be, and changes nothing for the updater.
        settings_store::change(home.path(), UPDATES, |kept| { kept.insert("betas".into(), "yes".into()); Ok(()) }).unwrap();
        assert!(chosen_betas(home.path()).is_err() && write_out(home.path()).is_err());
        assert_eq!(betas(home.path()), Some(true));
    }

    #[tokio::test]
    async fn the_updater_has_what_was_chosen_as_soon_as_its_file_can_be_written() {
        let home = tempfile::tempdir().unwrap();
        settings_store::Settings::of(home.path()).start().unwrap();
        // (A folder is in its place.)
        std::fs::create_dir_all(home.path().join(FILE).join("in-the-way")).unwrap();
        let following = tokio::spawn(follow(home.path().to_owned()));
        choose_betas(home.path(), Some(true)).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!((betas(home.path()), chosen_betas(home.path()).unwrap()), (None, Some(true)));
        std::fs::remove_dir_all(home.path().join(FILE)).unwrap();
        for chosen in [false, true] {
            choose_betas(home.path(), Some(chosen)).unwrap();
            while betas(home.path()) != Some(chosen) { tokio::time::sleep(Duration::from_millis(5)).await; }
        }
        following.abort();
    }

    #[test]
    fn whoever_chose_nothing_goes_on_with_the_kind_they_have() {
        assert!(gets_betas(None, "0.8.0-beta.3"));
        assert!(!gets_betas(None, "0.8.0"));
        assert!(gets_betas(Some(true), "0.8.0"));
        assert!(!gets_betas(Some(false), "0.8.0-beta.3"));
    }
}

/// Which trial it is that's under way in a home's `run`: another each time an update is tried, the
/// same when Kuvo starts again within it.
pub fn trial(run: &Path) -> io::Result<Option<String>> {
    let stamp = crate::files::file_stamp(&run.join("previous"))?;
    #[cfg(debug_assertions)]
    let stamp = match stamp {
        Some(stamp) => Some(stamp),
        None => crate::files::file_stamp(&run.join("test-storage-trial"))?,
    };
    Ok(stamp.map(|stamp| format!("{:x}-{:x}", stamp.file, stamp.modified_ns)))
}

/// Whether this version can still be gone back from: the keeper keeps the release it would go back
/// to (`run/previous`), or is going back (`run/keeper-rollback`).
pub fn switching(home: &Path) -> bool {
    ["run/previous", "run/keeper-rollback"].iter().any(|mark| home.join(mark).try_exists().unwrap_or(true))
}

// COMPAT(2027-03-11): Until the last beta dual writers go, exercise their
// existing crash tests in isolation. A storage fixture can only request
// extra compatibility writes. It cannot open a real release trial.
pub fn on_trial(home: &Path) -> bool {
    switching(home) || (cfg!(debug_assertions) && home.join("run/test-storage-trial").exists())
}
