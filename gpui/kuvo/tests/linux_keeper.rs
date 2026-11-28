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
