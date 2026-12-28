// The app installed on Linux, in a scratch home folder: real files, with a stand-in for the program.
// The launcher that's run is the one that ships.

#![cfg(unix)]

#[path = "../../../test/program.rs"]
mod test_program;

use std::{
    fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    process::Command as Run,
    sync::{Mutex, MutexGuard, atomic::AtomicBool},
};

use kuvo_installed_app::{
    App,
    linux::{Command, Entries, Failure, Installed, put},
};

/// No one stops it.
static GO_ON: AtomicBool = AtomicBool::new(false);

/// One test at a time: a program one test starts has open, until it runs, whatever another is writing
/// then, and Linux runs no file that's open for writing.
static TURN: Mutex<()> = Mutex::new(());

struct Account {
    _turn: MutexGuard<'static, ()>,
    _root: tempfile::TempDir,
    home: PathBuf,
}

impl Account {
    fn new() -> Self {
        let turn = TURN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let root = tempfile::tempdir().unwrap();
        // (A name a menu entry has to quote.)
        let home = root.path().canonicalize().unwrap().join("sam li");
        fs::create_dir(&home).unwrap();
        Self { _turn: turn, _root: root, home }
    }

    fn app(&self) -> App {
        App::in_home(&self.home)
    }

    fn entries(&self) -> Entries {
        Entries::new(&self.home, None)
    }

    /// An unpacked release whose program says its version and what it was given.
    fn release(&self, version: &str) -> PathBuf {
        let release = self.home.join(format!("unpacked-{version}"));
        let _ = fs::remove_dir_all(&release);
        fs::create_dir_all(release.join("box-release")).unwrap();
        for (file, text, mode) in [
            ("kuvo", format!("#!/bin/sh\necho {version} \"$@\"\n").as_str(), 0o755),
            ("launcher", include_str!("../src/linux/launcher.sh"), 0o755),
            ("kuvo.png", "picture", 0o644),
            ("install.sh", "never installed", 0o755),
            ("box-release/boxes.json", "{}", 0o644),
        ] {
            fs::write(release.join(file), text).unwrap();
            fs::set_permissions(release.join(file), fs::Permissions::from_mode(mode)).unwrap();
        }
        release
    }

    fn put(&self, version: &str) -> Result<Installed, Failure> {
        put(&self.app(), &self.entries(), &self.release(version), version, None, false, &GO_ON)
    }

    /// What opens as a person opens it, by the `kuvo` command.
    fn opens(&self) -> String {
        let said = Run::new(self.home.join(".local/bin/kuvo")).arg("kuvo-code://x y").output().unwrap();
        String::from_utf8(said.stdout).unwrap().trim().to_owned()
    }

    fn versions(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.app().versions()).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    /// Everything in the account's folders, by path.
    fn all(&self) -> Vec<PathBuf> {
        fn walk(folder: &Path, found: &mut Vec<PathBuf>) {
            for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
                found.push(entry.path());
                if entry.file_type().unwrap().is_dir() {
                    walk(&entry.path(), found);
                }
            }
        }
        let mut found = Vec::new();
        walk(&self.home.join(".local"), &mut found);
        found.sort();
        found
    }
}

#[test]
fn a_version_is_installed_updated_and_repaired_and_the_one_before_goes() {
    let account = Account::new();
    let first = account.put("0.8.0-beta.9").unwrap();
    assert_eq!(first.before, None);
    assert_eq!(first.command, Command::Ours(account.home.join(".local/bin/kuvo")));
    assert_eq!(account.opens(), "0.8.0-beta.9 kuvo-code://x y");
    let menu = fs::read_to_string(account.entries().menu()).unwrap();
    assert!(menu.contains(&format!("Exec=\"{}\" %u\n", account.app().launcher().display())), "{menu}");
    assert!(menu.contains("MimeType=x-scheme-handler/kuvo-code;\n"));
    assert!(!account.app().version_folder("0.8.0-beta.9").join("install.sh").exists());

    // (Newer, though its name comes first in a list.)
    assert_eq!(account.put("0.8.0-beta.10").unwrap().before.as_deref(), Some("0.8.0-beta.9"));
    assert_eq!(account.opens(), "0.8.0-beta.10 kuvo-code://x y");
    account.app().tidy();
    assert_eq!(account.versions(), ["v_0.8.0-beta.10"]);
    assert_eq!(fs::read_to_string(account.entries().menu()).unwrap(), menu, "nothing the desktop knows names a version");

    // A damaged one is put right by the same version again.
    fs::remove_file(account.app().version_folder("0.8.0-beta.10").join("kuvo")).unwrap();
    assert_eq!(account.opens(), "");
    account.put("0.8.0-beta.10").unwrap();
    assert_eq!(account.opens(), "0.8.0-beta.10 kuvo-code://x y");
    account.app().tidy();
    assert_eq!(account.versions(), ["v_0.8.0-beta.10"]);

    assert!(account.app().remove(&account.entries()).is_empty());
    let left: Vec<_> = account.all().into_iter().filter(|path| !path.is_dir()).collect();
    assert!(left.is_empty() && !account.app().folder().exists(), "{left:?}");
}

#[test]
fn an_older_version_is_refused_and_put_there_only_where_its_asked_for() {
    let account = Account::new();
    account.put("0.8.1").unwrap();
    assert!(matches!(account.put("0.8.0"), Err(Failure::Newer(there)) if there == "0.8.1"));
    assert_eq!(account.opens(), "0.8.1 kuvo-code://x y");
    put(&account.app(), &account.entries(), &account.release("0.8.0"), "0.8.0", None, true, &GO_ON).unwrap();
    assert_eq!(account.opens(), "0.8.0 kuvo-code://x y");
}

/// An app installed before there were versions: its program is where the launcher goes.
#[test]
fn an_app_from_before_versions_is_taken_over_and_opens_at_every_step() {
    let account = Account::new();
    let app = account.app();
    let before = |account: &Account| {
        fs::create_dir_all(app.folder()).unwrap();
        fs::create_dir_all(account.home.join(".local/bin")).unwrap();
        for entry in fs::read_dir(account.release("0.8.0")).unwrap() {
            let entry = entry.unwrap();
            if entry.file_name() != "launcher" {
                fs::rename(entry.path(), app.folder().join(entry.file_name())).unwrap();
            }
        }
        fs::write(app.folder().join(".kuvo-desktop-install"), "").unwrap();
        let _ = std::os::unix::fs::symlink(app.launcher(), account.home.join(".local/bin/kuvo"));
    };
    before(&account);
    assert_eq!(account.opens(), "0.8.0 kuvo-code://x y");
    // (An update that can't finish leaves it as it was.)
    let broken = account.release("0.8.1");
    fs::remove_file(broken.join("kuvo.png")).unwrap();
    assert!(matches!(put(&app, &account.entries(), &broken, "0.8.1", Some("0.8.0"), false, &GO_ON), Err(Failure::Broke(..))));
    assert_eq!(account.opens(), "0.8.0 kuvo-code://x y");
    // (Nor does an older one go over it.)
    assert!(matches!(put(&app, &account.entries(), &account.release("0.7.9"), "0.7.9", Some("0.8.0"), false, &GO_ON), Err(Failure::Newer(_))));

    let done = put(&app, &account.entries(), &account.release("0.8.1"), "0.8.1", Some("0.8.0"), false, &GO_ON).unwrap();
    assert_eq!(done.before.as_deref(), Some("0.8.0"));
    app.tidy();
    assert_eq!(account.opens(), "0.8.1 kuvo-code://x y");
    for old in ["box-release", "kuvo.png", "install.sh"] {
        assert!(!app.folder().join(old).exists(), "{old}");
    }
}

#[test]
fn what_isnt_kuvos_is_left_alone() {
    let account = Account::new();
    let command = account.home.join(".local/bin/kuvo");
    fs::create_dir_all(command.parent().unwrap()).unwrap();
    fs::write(&command, "another program").unwrap();
    assert_eq!(account.put("0.8.0").unwrap().command, Command::Another(command.clone()));
    assert!(account.app().remove(&account.entries()).is_empty());
    assert_eq!(fs::read_to_string(&command).unwrap(), "another program");

    // Another program's folder where the app's goes: nothing is installed, nor removed.
    fs::create_dir_all(account.app().folder()).unwrap();
    fs::write(account.app().folder().join("notes"), "theirs").unwrap();
    assert!(matches!(account.put("0.8.0"), Err(Failure::NotOurs(_))));
    assert!(account.app().remove(&account.entries()).is_empty());
    assert_eq!(fs::read_to_string(account.app().folder().join("notes")).unwrap(), "theirs");
}

/// What an install cut short at any step leaves: what was there opens, and the next one goes on.
#[test]
fn an_install_that_was_cut_short_is_finished_by_the_next_one() {
    let account = Account::new();
    let app = account.app();
    account.put("0.8.0").unwrap();
    let versions = app.versions();
    // Half copied; and this very version between its two renames.
    fs::create_dir_all(versions.join("v_0.8.1.new")).unwrap();
    fs::write(app.folder().join("current.new"), "v_0.8").unwrap();
    assert_eq!(account.opens(), "0.8.0 kuvo-code://x y");
    fs::rename(versions.join("v_0.8.0"), versions.join("v_0.8.0.old")).unwrap();
    assert_eq!(account.opens(), "0.8.0 kuvo-code://x y", "the one set aside opens");
    account.put("0.8.1").unwrap();
    app.tidy();
    assert_eq!(account.opens(), "0.8.1 kuvo-code://x y");
    assert_eq!(account.versions(), ["v_0.8.1"]);
    assert!(!app.folder().join("current.new").exists());

    // (Its turn, which each account below takes.)
    drop(account);
    // The first install, at each step of making its folder.
    for left in [&[][..], &[".kuvo-desktop-install.new"], &[".kuvo-desktop-install"], &[".kuvo-desktop-install", "versions/v_0.8.0.new/kuvo"]] {
        let fresh = Account::new();
        fs::create_dir_all(fresh.app().folder()).unwrap();
        for file in left {
            let file = fresh.app().folder().join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "").unwrap();
        }
        fresh.put("0.8.0").unwrap();
        assert_eq!(fresh.opens(), "0.8.0 kuvo-code://x y", "{left:?}");
        assert_eq!(fresh.versions(), ["v_0.8.0"]);
    }
}

/// Ctrl-C, or its terminal closed.
#[test]
fn an_install_that_is_stopped_puts_back_what_was_there() {
    let account = Account::new();
    let stopped = AtomicBool::new(true);
    let stop = |version: &str| put(&account.app(), &account.entries(), &account.release(version), version, None, false, &stopped);
    assert!(matches!(stop("0.8.0"), Err(Failure::Broke(_, error)) if error.kind() == std::io::ErrorKind::Interrupted));
    assert!(!account.app().folder().exists() && account.all().iter().all(|path| path.is_dir()), "{:?}", account.all());
    account.put("0.8.0").unwrap();
    assert!(stop("0.8.1").is_err());
    assert_eq!(account.opens(), "0.8.0 kuvo-code://x y");
    assert_eq!(account.versions(), ["v_0.8.0"]);
}

/// An update that fails as it's switched to (the launcher can't be replaced) leaves the version that was
/// there, and its menu entry where that was.
#[test]
fn an_update_that_fails_as_its_switched_to_leaves_the_one_before() {
    let account = Account::new();
    let app = account.app();
    account.put("0.8.0").unwrap();
    fs::remove_file(app.launcher()).unwrap();
    fs::create_dir_all(app.launcher().join("in-the-way")).unwrap();
    let elsewhere = Entries::new(&account.home, Some(&account.home.join("data")));
    assert!(matches!(put(&app, &elsewhere, &account.release("0.8.1"), "0.8.1", None, false, &GO_ON), Err(Failure::Broke(..))));
    assert_eq!(app.current().as_deref(), Some("0.8.0"));
    assert!(app.opens().is_some());
    assert_eq!(account.versions(), ["v_0.8.0"]);
    assert!(account.entries().menu().is_file() && !elsewhere.menu().exists());
    assert!(app.remove(&elsewhere).is_empty());
    assert!(!account.entries().menu().exists(), "it’s still known where its menu entry is");
}

/// A home folder reached through a link: an older install's `kuvo` command is spelled that way.
#[test]
fn the_command_is_kuvos_own_however_its_home_is_written() {
    let account = Account::new();
    account.put("0.8.0").unwrap();
    let linked = account.home.with_file_name("linked");
    std::os::unix::fs::symlink(&account.home, &linked).unwrap();
    let command = account.home.join(".local/bin/kuvo");
    fs::remove_file(&command).unwrap();
    std::os::unix::fs::symlink(linked.join(".local/share/kuvo/kuvo"), &command).unwrap();
    assert_eq!(account.put("0.8.1").unwrap().command, Command::Ours(command.clone()));
    assert!(account.app().remove(&account.entries()).is_empty());
    assert!(fs::symlink_metadata(&command).is_err(), "it goes with the app");
}

/// The app that's open as it's removed goes on, and is known until it's closed; one installed meanwhile
/// is another.
#[cfg(target_os = "linux")]
#[test]
fn an_app_that_is_open_as_its_removed_is_still_known() {
    use std::time::Duration;
    let account = Account::new();
    let app = account.app();
    account.put("0.8.0").unwrap();
    let program = app.version_folder("0.8.0").join("kuvo");
    fs::remove_file(&program).unwrap();
    // (A whole program, which waits for its input: this test's own.)
    test_program::copy(std::env::current_exe().unwrap(), &program).unwrap();
    let mut open = Run::new(&program).args(["--ignored", "--exact", "waits"]).spawn().unwrap();
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while !app.is_open() && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(app.is_open() && !app.removed().is_open());
    assert!(app.remove(&account.entries()).is_empty());
    assert!(!app.is_open() && app.removed().is_open(), "it’s open still, though its files are gone");
    let reaped = std::thread::spawn(move || open.wait().unwrap());
    assert!(app.removed().close(Duration::from_secs(10)).unwrap());
    assert!(!reaped.join().unwrap().success());
}

/// What the test above runs as the app.
#[test]
#[ignore = "run by another test"]
fn waits() {
    std::thread::sleep(std::time::Duration::from_secs(60));
}

#[test]
fn a_first_install_that_fails_leaves_nothing() {
    let account = Account::new();
    let broken = account.release("0.8.0");
    fs::remove_file(broken.join("launcher")).unwrap();
    assert!(matches!(put(&account.app(), &account.entries(), &broken, "0.8.0", None, false, &GO_ON), Err(Failure::Broke(..))));
    assert!(account.all().iter().all(|path| path.is_dir()) && !account.app().folder().exists(), "{:?}", account.all());
    // (After the version is in its place too: a menu entry that can't be written.)
    fs::create_dir_all(account.entries().menu()).unwrap();
    assert!(matches!(account.put("0.8.0"), Err(Failure::Broke(..))));
    assert!(!account.app().folder().exists());
}

/// The launcher opens only a version in its own folder, and the one before where there's none.
#[test]
fn the_launcher_opens_the_version_before_where_the_current_one_isnt_there() {
    let account = Account::new();
    let app = account.app();
    account.put("0.8.0").unwrap();
    account.put("0.8.1").unwrap();
    app.select("0.8.1", Some("0.8.0")).unwrap();
    fs::remove_file(app.version_folder("0.8.1").join("kuvo")).unwrap();
    assert_eq!(account.opens(), "0.8.0 kuvo-code://x y");
    app.tidy();
    assert_eq!(account.versions().len(), 2, "the one to go back to stays");
    let outside = account.home.join(".local/share/evil");
    fs::create_dir_all(&outside).unwrap();
    fs::copy(app.version_folder("0.8.0").join("kuvo"), outside.join("kuvo")).unwrap();
    fs::remove_file(app.folder().join("previous")).unwrap();
    for text in ["", "v_", "v_..", "v_../../evil", "../../evil", "v_0.8.0/../../../evil"] {
        fs::write(app.folder().join("current"), text).unwrap();
        assert_eq!(account.opens(), "", "{text}");
    }
}

/// Nothing else of Kuvo's has to run for a new version that crashes to be gone back from.
#[test]
fn the_launcher_opens_the_version_before_where_the_current_one_crashes() {
    let account = Account::new();
    let app = account.app();
    account.put("0.8.0").unwrap();
    account.put("0.8.1").unwrap();
    app.select("0.8.1", Some("0.8.0")).unwrap();
    let gone = || {
        let mut ended = Run::new("true").spawn().unwrap();
        ended.wait().unwrap();
        ended.id()
    };
    let (first, second) = (gone(), gone());
    for (notes, opens) in [
        (format!("began 0.8.1 {first} 5\nbegan 0.8.0 {second} 5\nbegan 0.8.1 {} 5\n", std::process::id()), "0.8.1"),
        (format!("began 0.8.1 {first} 5\nbegan 0.8.1 {second} 5\nended {second}\n"), "0.8.1"),
        (format!("began 0.8.1 {first} 5\nbegan 0.8.1 {second} 5\n"), "0.8.0"),
    ] {
        fs::write(app.openings_file(), &notes).unwrap();
        assert_eq!(account.opens(), format!("{opens} kuvo-code://x y"), "{notes}");
        assert_eq!(app.opens(), app.program(opens), "{notes}");
    }
    app.note_open("0.8.1", second).unwrap();
    assert_eq!(account.opens(), "0.8.1 kuvo-code://x y", "it did open");
}

/// Entries written under another data folder move with the account's setting.
#[test]
fn the_menu_entry_is_found_again_where_it_was_written() {
    let account = Account::new();
    let elsewhere = Entries::new(&account.home, Some(&account.home.join("data")));
    put(&account.app(), &elsewhere, &account.release("0.8.0"), "0.8.0", None, false, &GO_ON).unwrap();
    assert!(elsewhere.menu().is_file() && !account.entries().menu().exists());
    account.put("0.8.1").unwrap();
    assert!(account.entries().menu().is_file() && !elsewhere.menu().exists() && !elsewhere.picture().exists());
    // (Removed by something that has no such setting, like the box.)
    put(&account.app(), &elsewhere, &account.release("0.8.2"), "0.8.2", None, false, &GO_ON).unwrap();
    assert!(account.app().remove(&account.entries()).is_empty());
    assert!(!elsewhere.menu().exists() && !elsewhere.picture().exists());
}
