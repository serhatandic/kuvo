//! Which versions of Kuvo this computer gets (`box/kuvo-updates.json`): betas too, or only full
//! releases. Its updater reads it by itself (`kuvo_keeper`), so it holds whatever else of Kuvo runs.

use std::{io, path::Path};

use serde::{Deserialize, Serialize};

pub const FILE: &str = "box/kuvo-updates.json";

#[derive(Default, Deserialize, Serialize)]
struct Kept {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    betas: Option<bool>,
}

/// Whether it gets betas, as a person chose; none: nobody did, and it goes on with the kind it has.
/// (Unreadable is none too: a computer never stops updating for it.)
pub fn betas(home: &Path) -> Option<bool> {
    betas_for_change(home).unwrap_or_default()
}

/// As [`betas`], but an unreadable choice is an error: it isn't told as nobody's.
pub fn betas_for_change(home: &Path) -> io::Result<Option<bool>> {
    match crate::files::read(&home.join(FILE))? {
        Some(bytes) => Ok(serde_json::from_slice::<Kept>(&bytes).map_err(io::Error::other)?.betas),
        None => Ok(None),
    }
}

pub fn choose_betas(home: &Path, betas: Option<bool>) -> io::Result<()> {
    let file = home.join(FILE);
    if betas.is_none() {
        return crate::files::remove_file_synced(&file);
    }
    crate::files::create_private_dirs(&home.join("box"))?;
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
            assert_eq!(betas(home.path()), chosen);
        }
        assert!(!home.path().join(FILE).exists());
        std::fs::write(home.path().join(FILE), "{").unwrap();
        assert_eq!(betas(home.path()), None);
        assert!(betas_for_change(home.path()).is_err());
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
