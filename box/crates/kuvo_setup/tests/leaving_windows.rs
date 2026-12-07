// Remove Kuvo on Windows, which moves a folder only while nothing in it is open: in a scratch account
// of its own, with a file in Kuvo's folder held open as another program holds it. (The app, the
// registry and Credential Manager are never reached from a scratch account: `test-windows-setup.sh`
// removes the real thing.)

#![cfg(windows)]

use std::{
    fs,
    os::windows::fs::OpenOptionsExt as _,
    path::{Path, PathBuf},
    time::Duration,
};

use kuvo_os::platform::Platform;
use kuvo_setup::leaving::{self, Choice, Places};

fn scratch(root: &Path) -> (PathBuf, Places) {
    let account = root.join("sam");
    let home = account.join(".kuvo-code");
    for (file, text) in [("run/serve.needed", ""), ("box/settings.json", "{}"), ("desktop/link.log", "x")] {
        let file = home.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
    let places = Places::scratch(&account, Platform::Windows).unwrap();
    (home, places)
}

#[test]
fn all_data_waits_for_what_is_just_letting_go_of_the_folder() {
    let root = tempfile::tempdir().unwrap();
    let (home, places) = scratch(root.path());
    let held = fs::File::open(home.join("desktop/link.log")).unwrap();
    // (Let go later than one attempt to move it lasts.)
    let letting_go = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(2));
        drop(held);
    });
    leaving::finish(&places, Choice::All, None, &mut || Ok(())).unwrap();
    letting_go.join().unwrap();
    assert!(!home.exists());
    places.wait_ended(Choice::All, Duration::from_secs(5)).unwrap();
}

#[test]
fn all_data_removes_nothing_while_another_program_holds_the_folder() {
    let root = tempfile::tempdir().unwrap();
    let (home, mut places) = scratch(root.path());
    places.held = Duration::from_secs(2);
    let _held = fs::File::open(home.join("desktop/link.log")).unwrap();
    let mut asked = false;
    let error = leaving::finish(&places, Choice::All, None, &mut || {
        asked = true;
        Ok(())
    })
    .unwrap_err();
    assert!(error.to_string().contains("Another program has something in Kuvo’s folder open"), "{error}");
    assert!(!asked, "its startup entries stay");
    assert!(home.join("box/settings.json").is_file() && !home.join("run/off").exists());
    // (And that's what its uninstall says, once it's noted.)
    let job = leaving::Job { choice: Choice::All, after: 0, backup: None, left_setup: false, format_version: 1 };
    assert!(leaving::give_up(&home, &job, &error.to_string()));
    let said = places.wait_ended(Choice::All, Duration::from_secs(5)).unwrap_err();
    assert_eq!(said.to_string(), error.to_string());
}

/// Keep Data is done once its worker noted so, never because nothing says otherwise.
#[test]
fn keep_data_isnt_called_done_before_its_worker_finished() {
    let root = tempfile::tempdir().unwrap();
    let (home, places) = scratch(root.path());
    assert!(places.wait_ended(Choice::Keep, Duration::ZERO).is_err(), "nothing was asked");
    leaving::note_asked(&home, Some(Choice::Keep)).unwrap();
    assert!(places.wait_ended(Choice::Keep, Duration::ZERO).is_err(), "it was only asked");
    leaving::finish(&places, Choice::Keep, None, &mut || Ok(())).unwrap();
    places.wait_ended(Choice::Keep, Duration::ZERO).unwrap();
    assert!(home.join("box/settings.json").is_file());
}

/// A removal whose worker was killed with the folder moved aside isn't done; removing the app then
/// finishes it.
#[test]
fn a_removal_cut_short_is_finished_by_the_next() {
    let root = tempfile::tempdir().unwrap();
    let (home, places) = scratch(root.path());
    let receipts = home.with_file_name(".kuvo-code-removal-receipts");
    fs::create_dir(&receipts).unwrap();
    fs::rename(&home, receipts.join("erase-removal-1")).unwrap();
    assert!(places.wait_ended(Choice::All, Duration::ZERO).is_err());
    assert!(places.only_the_app().unwrap() && places.unfinished().unwrap());
    // (What can't be deleted yet isn't called done, and the app would stay.)
    let held = fs::OpenOptions::new().read(true).share_mode(1).open(receipts.join("erase-removal-1/box/settings.json")).unwrap();
    let error = leaving::remove_app_alone(&places).unwrap_err();
    assert!(error.to_string().contains("Uninstall Kuvo again to finish"), "{error}");
    drop(held);
    leaving::remove_app_alone(&places).unwrap();
    places.wait_ended(Choice::All, Duration::ZERO).unwrap();
    assert_eq!(fs::read_dir(&receipts).unwrap().count(), 0);
}

/// A Kuvo set up here in the meantime isn't the app's to take away.
#[test]
fn removing_the_app_alone_never_erases_a_kuvo() {
    let root = tempfile::tempdir().unwrap();
    let (home, places) = scratch(root.path());
    assert!(leaving::remove_app_alone(&places).is_err());
    assert!(home.join("box/settings.json").is_file());
}
