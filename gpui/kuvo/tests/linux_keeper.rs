//! A real Secret Service in the disposable desktop test session. Run with
//! KUVO_TEST_SECRET_SERVICE=1 and a separate D-Bus session/keyring; no real identity is used.
#![cfg(target_os = "linux")]

use kuvo::keeper::LinuxKeeper;
use kuvo_box::link::{Kept, Keeper};

#[test]
fn keeps_the_device_key_in_the_desktop_keyring() {
    if std::env::var_os("KUVO_TEST_SECRET_SERVICE").is_none() { return; }
    let scratch = tempfile::tempdir().unwrap();
    let service = format!("kuvo.test:{}", scratch.path().display());
    let keeper = LinuxKeeper::new(service.clone(), scratch.path());
    assert_eq!(keeper.read(), Kept::Nothing);
    assert!(keeper.write("fixture identity"));
    assert!(!scratch.path().join("identity").exists(), "identity was written to a private file instead of the keyring");
    let reopened = LinuxKeeper::new(service, scratch.path());
    assert_eq!(reopened.read(), Kept::Found("fixture identity".into()));
    reopened.forget();
    assert_eq!(keeper.read(), Kept::Nothing);
}

/// Run this in a separate process with an unavailable D-Bus address, never against the user's
/// keyring. A previously keyring-backed identity must not be silently replaced by a file.
#[test]
fn keeps_a_private_key_when_there_is_no_keyring_but_does_not_replace_a_missing_keyring_key() {
    if std::env::var_os("KUVO_TEST_NO_KEYRING").is_none() { return; }
    use std::os::unix::fs::PermissionsExt;
    let scratch = tempfile::tempdir().unwrap();
    let keeper = LinuxKeeper::new("kuvo.test.no-keyring".into(), scratch.path());
    assert_eq!(keeper.read(), Kept::Nothing);
    assert!(keeper.write("fixture identity"));
    let file = scratch.path().join("identity");
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(keeper.read(), Kept::Found("fixture identity".into()));
    keeper.forget();
    assert!(!file.exists());
    std::fs::write(scratch.path().join("identity-keyring"), "secret-service").unwrap();
    assert_eq!(keeper.read(), Kept::Unreadable);
    assert!(!keeper.write("replacement"));
    assert!(!file.exists());
}
