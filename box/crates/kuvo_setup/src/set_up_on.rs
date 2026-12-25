//! Which machine Kuvo was set up on, noted once in its folder: so that a later version can tell a folder
//! that was copied to another machine, a restored or cloned disk say, and ask what it's for. Nothing
//! reads the note yet, so nothing depends on it: a machine that doesn't say its number has none.
//!
//! The note is this computer's alone. Nothing sends, logs or copies it, and it goes with a removal
//! (`cleanup::clear_stores`, `uninstall`). It holds the machine's number only hashed with a salt of its own, so it can't be matched
//! with the same machine's number elsewhere, only checked against a number already known.

use std::path::Path;

use hmac::{Hmac, Mac as _};
use serde::Serialize;
use sha2::Sha256;

use crate::{Error, storage::Files};

pub(crate) const NOTE: &str = "run/set-up-on.json";

#[derive(Serialize)]
struct Note {
    version: u32,
    /// In hex: 16 random bytes.
    salt: String,
    /// In hex: HMAC-SHA-256 of `kuvo_os::machine::number`, keyed with the salt's bytes.
    machine: String,
}

/// Notes the machine at the resident's start, if it isn't noted. Asking a Mac for its number starts a
/// program, so it's on a thread of its own and holds nothing up.
pub fn note(home: &Path) {
    let files = Files::new(home.to_owned());
    let _ = std::thread::Builder::new()
        .name("set-up-on".into())
        .spawn(move || write(&files, kuvo_os::machine::number));
}

/// A note that's there stays as it is, whatever it says.
fn write(files: &Files, number: impl FnOnce() -> Option<String>) -> Result<(), Error> {
    if std::fs::symlink_metadata(files.path(NOTE)).is_ok() {
        return Ok(());
    }
    let Some(number) = number() else { return Ok(()) };
    let salt = crate::random::<16>()?;
    let mut machine = Hmac::<Sha256>::new_from_slice(&salt).map_err(|_| Error::Invalid("machine note"))?;
    machine.update(number.as_bytes());
    files.write(NOTE, &Note { version: 1, salt: hex::encode(salt), machine: hex::encode(machine.finalize().into_bytes()) })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NUMBER: &str = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";

    fn number() -> Option<String> {
        Some(NUMBER.into())
    }

    fn says(files: &Files) -> String {
        std::fs::read_to_string(files.path(NOTE)).unwrap()
    }

    #[test]
    fn the_machine_is_noted_once_and_never_by_its_number() {
        let home = tempfile::tempdir().unwrap();
        let files = Files::new(home.path().into());
        write(&files, number).unwrap();
        let first = says(&files);
        assert!(!first.contains(NUMBER) && !first.contains(&NUMBER.replace('-', "")));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(std::fs::metadata(files.path(NOTE)).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // What a later version needs to know the machine again.
        let note: serde_json::Value = serde_json::from_str(&first).unwrap();
        assert_eq!(note["version"], 1);
        let mut machine = Hmac::<Sha256>::new_from_slice(&hex::decode(note["salt"].as_str().unwrap()).unwrap()).unwrap();
        machine.update(NUMBER.as_bytes());
        assert_eq!(note["machine"], hex::encode(machine.finalize().into_bytes()));

        // On another machine it stays what it was; so does one this version can't read.
        write(&files, || Some("another-machine".into())).unwrap();
        assert_eq!(says(&files), first);
        files.write_bytes(NOTE, b"a later version's").unwrap();
        write(&files, number).unwrap();
        assert_eq!(says(&files), "a later version's");
        // Another folder on the same machine says nothing in common with it.
        let other = tempfile::tempdir().unwrap();
        let other = Files::new(other.path().into());
        write(&other, number).unwrap();
        assert_ne!(says(&other), first);
    }

    #[test]
    fn a_machine_that_says_no_number_has_no_note() {
        let home = tempfile::tempdir().unwrap();
        let files = Files::new(home.path().into());
        write(&files, || None).unwrap();
        assert!(!files.path(NOTE).exists());
        write(&files, number).unwrap();
        assert!(files.path(NOTE).exists(), "it's noted once the machine says it");
    }

    #[test]
    fn the_note_goes_with_a_removal() {
        let home = tempfile::tempdir().unwrap();
        let files = Files::new(home.path().into());
        write(&files, number).unwrap();
        crate::cleanup::clear_stores(&files).unwrap();
        assert!(!files.path(NOTE).exists());
    }
}
