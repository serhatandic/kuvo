//! Which versions of Kuvo this computer gets (`box/kuvo-updates.json`): betas too, or only full
//! releases. It's chosen in the settings' database, and written out for its updater, which reads that
//! file by itself (`kuvo_keeper`), so it holds whatever else of Kuvo runs.

use std::{io, path::Path};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::settings_store::{self, UPDATES};

pub const FILE: &str = "box/kuvo-updates.json";

#[derive(Default, Deserialize, Serialize)]
struct Kept {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    betas: Option<bool>,
}

fn written(home: &Path) -> io::Result<Option<bool>> {
    match crate::files::read(&home.join(FILE))? {
        Some(bytes) => Ok(serde_json::from_slice::<Kept>(&bytes).map_err(io::Error::other)?.betas),
        None => Ok(None),
    }
}

/// Whether it gets betas, as a person chose; none: nobody did, and it goes on with the kind it has.
/// (Unreadable is none too: a computer never stops updating for it.) As the updater reads it.
pub fn betas(home: &Path) -> Option<bool> {
    written(home).unwrap_or_default()
}

/// The same as it's kept with the other settings; an unreadable choice is an error: it isn't told as nobody's.
pub fn chosen_betas(home: &Path) -> io::Result<Option<bool>> {
    Ok(settings_store::read(home, UPDATES)?.get("betas").and_then(Value::as_bool))
}

pub fn choose_betas(home: &Path, betas: Option<bool>) -> io::Result<()> {
    settings_store::change(home, UPDATES, |kept| {
        match betas {
            Some(betas) => kept.insert("betas".into(), betas.into()),
            None => kept.shift_remove("betas"),
        };
        Ok(())
    })?;
    write_out(home)
}

/// Writes what was chosen for the updater, also where this computer stopped before it could.
pub fn write_out(home: &Path) -> io::Result<()> {
    let betas = chosen_betas(home)?;
    if written(home).is_ok_and(|written| written == betas) {
        return Ok(());
    }
    let file = home.join(FILE);
    if betas.is_none() {
        return crate::files::remove_file_synced(&file);
    }
    crate::files::write_atomic(&file, &serde_json::to_vec(&Kept { betas }).map_err(io::Error::other)?)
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
            choose_betas(home.path(), chosen).unwrap();
            assert_eq!((betas(home.path()), chosen_betas(home.path()).unwrap()), (chosen, chosen));
        }
        assert!(!home.path().join(FILE).exists());
        // Stopped before it was written out, or damaged: it's written again.
        choose_betas(home.path(), Some(true)).unwrap();
        for file in [None, Some("{")] {
            std::fs::remove_file(home.path().join(FILE)).unwrap();
            if let Some(text) = file { std::fs::write(home.path().join(FILE), text).unwrap(); }
            assert_eq!(betas(home.path()), None);
            write_out(home.path()).unwrap();
            assert_eq!(betas(home.path()), Some(true));
        }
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
    Ok(stamp.map(|stamp| format!("{:x}-{:x}", stamp.file, stamp.modified_ns)))
}

/// Whether this version can still be gone back from: the keeper keeps the release it would go back
/// to (`run/previous`), or is going back (`run/keeper-rollback`).
pub fn on_trial(home: &Path) -> bool {
    ["run/previous", "run/keeper-rollback"].iter().any(|mark| home.join(mark).try_exists().unwrap_or(true))
}
