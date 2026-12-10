//! Whether a box is the Mac app's, read in this one place. Two facts say so: the Mac app starts
//! its box with `KUVO_BOX=mac` (its home then in the app's own folder), and a home the Mac app
//! made says `mac` in its `box/kind`.

use crate::platform::Environment;
use std::{ffi::OsStr, fs, io, path::Path};

/// Where a home says what made it, under the home.
pub const KIND_FILE: &str = "box/kind";
/// What `box/kind` and `KUVO_BOX` say for the Mac app's.
pub const MAC: &str = "mac";
/// What the Mac app starts its box with.
const STARTED_BY: &str = "KUVO_BOX";

/// What `home`'s `box/kind` says, trimmed: none where it has none.
pub fn kind(home: &Path) -> io::Result<Option<String>> {
    match fs::read(home.join(KIND_FILE)) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).trim().to_owned())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Whether `home` is the Mac app's (its `box/kind` says so); one that can't be read is an error.
pub fn mac_home_checked(home: &Path) -> io::Result<bool> {
    Ok(kind(home)?.as_deref() == Some(MAC))
}

/// Whether `home` is the Mac app's (its `box/kind` says so); one that can't be read isn't.
pub fn mac_home(home: &Path) -> bool {
    mac_home_checked(home).unwrap_or(false)
}

/// Whether this process is the box the Mac app started (`KUVO_BOX=mac`).
pub fn started_by_mac_app() -> bool {
    std::env::var_os(STARTED_BY).as_deref() == Some(OsStr::new(MAC))
}

/// Whether a program started with `env` is the box the Mac app started.
pub fn started_by_mac_app_in(env: &Environment) -> bool {
    env.get(OsStr::new(STARTED_BY)).map(|kind| kind.as_os_str()) == Some(OsStr::new(MAC))
}

/// Whether `home`'s box is the Mac's: the Mac app started this one, or `home` is the Mac app's.
pub fn is_mac(home: &Path) -> bool {
    started_by_mac_app() || mac_home(home)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_home_is_the_mac_apps_when_its_kind_says_so() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(kind(home.path()).unwrap(), None);
        assert!(!mac_home(home.path()));
        fs::create_dir(home.path().join("box")).unwrap();
        fs::write(home.path().join(KIND_FILE), "machine\n").unwrap();
        assert!(!mac_home(home.path()));
        fs::write(home.path().join(KIND_FILE), "mac\n").unwrap();
        assert!(mac_home_checked(home.path()).unwrap());
    }

    #[test]
    fn a_program_is_the_mac_apps_box_when_started_so() {
        let mut env = Environment::new();
        assert!(!started_by_mac_app_in(&env));
        env.insert(STARTED_BY.into(), "mac".into());
        assert!(started_by_mac_app_in(&env));
    }
}
