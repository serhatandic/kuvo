// Remove Kuvo on Windows, which moves a folder only while nothing in it is open: in a scratch account
// of its own, with a file in Kuvo's folder held open as another program holds it. (The app and
// the registry are never reached from a scratch account, and of Credential Manager only a key named
// after its folder would be: `test-windows-setup.sh` removes the real thing.)

#![cfg(windows)]

use std::{
    fs,
    os::windows::fs::OpenOptionsExt as _,
    path::{Path, PathBuf},
    process::Command,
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

fn git(folder: &Path, args: &[&str]) -> String {
    let out = Command::new("git").arg("-C").arg(folder).args(args).env("GIT_CONFIG_GLOBAL", "NUL").env("GIT_CONFIG_NOSYSTEM", "1").output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A project, and its worktree in Kuvo's folder with a sign-in beside it.
fn with_a_worktree(root: &Path, home: &Path) -> (PathBuf, PathBuf) {
    let project = root.join("sam/projects/app");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("README.md"), "hi").unwrap();
    git(&project, &["init", "-q", "-b", "main"]);
    git(&project, &["add", "."]);
    git(&project, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "one"]);
    let tree = home.join("data/opencode/worktree/a51f30/gentle-otter-2");
    fs::create_dir_all(tree.parent().unwrap()).unwrap();
    git(&project, &["worktree", "add", "-q", "-b", "kuvo/gentle-otter-2", tree.to_str().unwrap()]);
    assert!(git(&project, &["worktree", "list"]).contains("gentle-otter-2"));
    fs::write(home.join("data/opencode/auth.json"), "a sign-in").unwrap();
    (project, tree)
}

fn read_only(path: &Path) {
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(path, permissions).unwrap();
}

/// Read-only files (a repository's own, or unpacked so) go like the rest, with Git's record of the
/// worktree. What a junction leads to stays as it is.
#[test]
fn all_data_takes_read_only_files_and_never_follows_a_junction() {
    let root = tempfile::tempdir().unwrap();
    let (home, places) = scratch(root.path());
    let (project, tree) = with_a_worktree(root.path(), &home);
    let outside = root.path().join("sam/projects/mine");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("mine.txt"), "mine").unwrap();
    read_only(&outside.join("mine.txt"));
    fs::create_dir_all(tree.join("vendor/pkg")).unwrap();
    fs::write(tree.join("vendor/pkg/lib.go"), "package lib").unwrap();
    read_only(&tree.join("vendor/pkg/lib.go"));
    read_only(&tree.join("vendor/pkg"));
    // (A `/` starts a switch there.)
    let plain = |path: &Path| path.to_str().unwrap().replace('/', r"\");
    let junction = Command::new("cmd").args(["/d", "/c", "mklink", "/J", &plain(&tree.join("vendor/out")), &plain(&outside)]).output().unwrap();
    assert!(junction.status.success() && tree.join("vendor/out/mine.txt").is_file(), "{junction:?}");

    let mut report = leaving::finish(&places, Choice::All, None, &mut || Ok(())).unwrap();
    // (Signed in over SSH, Windows opens no Credential Manager, and the removal says so.)
    report.problems.retain(|problem| !problem.contains("Credential Manager"));
    assert!(report.problems.is_empty(), "{report:?}");
    assert!(!home.exists() && !home.with_file_name(".kuvo-code-removal-receipts").exists());
    assert!(!git(&project, &["worktree", "list"]).contains("gentle-otter-2"));
    assert!(git(&project, &["branch", "--list", "kuvo/gentle-otter-2"]).contains("kuvo/gentle-otter-2"));
    assert_eq!(fs::read_to_string(outside.join("mine.txt")).unwrap(), "mine");
    assert!(fs::metadata(outside.join("mine.txt")).unwrap().permissions().readonly());
}

/// Once the folder is moved aside, a file another program opened there is named and keeps nothing
/// else: the sign-in goes, and Git's record. It goes too once it's closed.
#[test]
fn a_file_thats_open_is_named_and_everything_else_goes() {
    let root = tempfile::tempdir().unwrap();
    let (home, mut places) = scratch(root.path());
    places.held = Duration::from_secs(1);
    let (project, _) = with_a_worktree(root.path(), &home);
    let receipts = home.with_file_name(".kuvo-code-removal-receipts");
    fs::create_dir(&receipts).unwrap();
    let aside = receipts.join("erase-removal-1");
    fs::rename(&home, &aside).unwrap();
    let open = aside.join("data/opencode/worktree/a51f30/gentle-otter-2/README.md");
    let held = fs::OpenOptions::new().read(true).share_mode(1).open(&open).unwrap();

    let report = places.finish_left().unwrap();
    assert_eq!(report.problems.len(), 1, "{report:?}");
    assert!(report.problems[0].contains(r"gentle-otter-2\README.md stays: "), "{report:?}");
    assert!(open.is_file() && !aside.join("data/opencode/auth.json").exists());
    assert!(!aside.join("box").exists() && !aside.join("run").exists() && !aside.join("desktop").exists());
    assert!(!git(&project, &["worktree", "list"]).contains("gentle-otter-2"));
    assert!(places.unfinished().unwrap());

    drop(held);
    assert!(places.finish_left().unwrap().problems.is_empty());
    assert!(!receipts.exists());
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
    assert!(!receipts.exists());
}

/// A Kuvo set up here in the meantime isn't the app's to take away.
#[test]
fn removing_the_app_alone_never_erases_a_kuvo() {
    let root = tempfile::tempdir().unwrap();
    let (home, places) = scratch(root.path());
    assert!(leaving::remove_app_alone(&places).is_err());
    assert!(home.join("box/settings.json").is_file());
}
