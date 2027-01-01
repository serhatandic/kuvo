//! Real Git repositories and plain folders. The other disk's settings stand in for Windows.
use super::{Disk, capture, receive};
use std::process::Command;
use std::{
    fs,
    path::{Path, PathBuf},
};
use tempfile::tempdir;

pub(super) fn git(at: &Path, args: &[&str]) -> String {
    let out = Command::new(kuvo_os::git::program())
        .current_dir(at)
        .env("HOME", at.parent().unwrap())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
}

pub(super) fn repo(root: &Path) -> PathBuf {
    let folder = root.join("website");
    fs::create_dir(&folder).unwrap();
    git(&folder, &["init", "-q", "-b", "main"]);
    fs::write(folder.join("page"), "one\ntwo\nthree\n").unwrap();
    fs::write(folder.join("delete"), "bye").unwrap();
    git(&folder, &["add", "."]);
    git(&folder, &["commit", "-qm", "first"]);
    folder
}

#[test]
fn staged_and_unstaged_changes_in_a_worktree_travel_separately() {
    for detached in [true, false] {
        let root = tempdir().unwrap();
        let main = repo(root.path());
        git(&main, &["branch", "private"]);
        let home = root.path().join("work");
        if detached {
            git(&main, &["worktree", "add", "--detach", "../work"]);
        } else {
            git(&main, &["worktree", "add", "-b", "test", "../work"]);
        }
        fs::write(home.join("page"), "staged\n").unwrap();
        fs::remove_file(home.join("delete")).unwrap();
        git(&home, &["add", "-A"]);
        fs::write(home.join("page"), "working\n").unwrap();
        fs::write(home.join("extra"), "new").unwrap();
        fs::write(home.join(".env"), "never-send-this").unwrap();
        let index = PathBuf::from(git(&home, &["rev-parse", "--absolute-git-dir"])).join("index");
        let before = fs::read(&index).unwrap();
        let cache = root.path().join("base");
        let shot = capture(&home, &cache, &Disk::default()).unwrap();
        let archive = root.path().join("copy");
        shot.pack(&home, &cache, None, &archive).unwrap();
        let away = root.path().join("away");
        receive(&archive, &away, None).unwrap();
        assert_eq!(before, fs::read(index).unwrap());
        assert_eq!(git(&away, &["show", ":page"]), "staged");
        assert_eq!(fs::read(away.join("page")).unwrap(), b"working\n");
        assert_eq!(
            git(&away, &["status", "--porcelain"]),
            "D  delete\nMM page\n?? extra"
        );
        assert_eq!(
            git(&away, &["branch", "--show-current"]),
            if detached { "" } else { "test" }
        );
        assert!(!git(&away, &["branch", "-a"]).contains("private"));
        assert!(!away.join(".env").exists());
        assert!(!git(&away, &["rev-list", "--objects", "--all"]).contains(".env"));
        assert_eq!(git(&away, &["config", "core.autocrlf"]), "input");
    }
}

pub(super) fn long_history(root: &Path) -> PathBuf {
    use std::io::Write;
    use std::process::Stdio;
    let home = repo(root);
    let mut history = Command::new(kuvo_os::git::program())
        .args(["fast-import", "--quiet"])
        .current_dir(&home)
        .env("HOME", root)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = history.stdin.take().unwrap();
    for n in 0..1000 {
        writeln!(
            input,
            "commit refs/heads/main\ncommitter Test <test@example.invalid> {} +0000\ndata 1\nx",
            1700000000 + n
        )
        .unwrap();
        if n == 0 {
            writeln!(input, "from refs/heads/main^0").unwrap();
        }
        writeln!(input, "M 100644 inline history\ndata 4\n{n:04}\n").unwrap();
    }
    drop(input);
    assert!(history.wait().unwrap().success());
    git(&home, &["checkout", "--quiet", "HEAD", "--", "history"]);
    assert_eq!(git(&home, &["rev-list", "--count", "HEAD"]), "1001");
    for n in 0..2500 {
        fs::write(home.join(format!("file-{n}")), format!("data {n}\n")).unwrap();
    }
    home
}

#[test]
fn a_second_pack_contains_only_the_difference() {
    let root = tempdir().unwrap();
    let home = long_history(root.path());
    let cache = root.path().join("cache");
    let first = capture(&home, &cache, &Disk::default()).unwrap();
    let archive = root.path().join("pack");
    first.pack(&home, &cache, None, &archive).unwrap();
    let away = root.path().join("away");
    receive(&archive, &away, None).unwrap();
    let same = capture(&home, &cache, &Disk::default()).unwrap();
    let diff = root.path().join("diff");
    let size = same.pack(&home, &cache, Some(&first), &diff).unwrap().size;
    assert!(size < 1024, "{size}");
    fs::write(home.join("page"), "edited").unwrap();
    let second = capture(&home, &cache, &Disk::default()).unwrap();
    let changed = root.path().join("changed");
    let next = root.path().join("next");
    let bytes = second
        .pack(&home, &cache, Some(&first), &changed)
        .unwrap()
        .size;
    eprintln!("2500 files and 1001 commits: unchanged {size}, one edit {bytes}");
    assert!(bytes < 2048, "{bytes}");
    receive(&changed, &next, Some((&away, &first))).unwrap();
    assert_eq!(fs::read(next.join("page")).unwrap(), b"edited");
    assert_eq!(fs::read(away.join("page")).unwrap(), b"one\ntwo\nthree\n");
    assert_eq!(fs::read(next.join("file-2499")).unwrap(), b"data 2499\n");
    fs::write(home.join(".gitignore"), "file-2499\n").unwrap();
    let changed = capture(&home, &cache, &Disk::default()).unwrap();
    let size = changed
        .pack(&home, &cache, Some(&second), &diff)
        .unwrap()
        .size;
    let onward = changed
        .pack_from(
            &home,
            &cache,
            Some(&second),
            &root.path().join("onward"),
            Some(&first),
        )
        .unwrap();
    eprintln!(
        "2500 files and 1001 commits: onward with original changes {} B",
        onward.size
    );
    assert!(onward.size < 2048);
    let returned = super::landing::import(&home, &cache, &second, &diff).unwrap();
    let saved = super::Git::scratch(&home, &cache).unwrap();
    assert_eq!(
        saved.tree(&returned.git.unwrap().work).unwrap()["file-2499"],
        saved.tree(&second.git.unwrap().work).unwrap()["file-2499"]
    );
    eprintln!("2500 files and 1001 commits: new ignore and one exclusion {size}");
    assert!(size < 2048);
}

#[test]
fn tracked_settings_go_with_the_branch() {
    let root = tempdir().unwrap();
    let home = repo(root.path());
    for path in [".env.old", ".env"] {
        fs::write(home.join(path), "template").unwrap();
    }
    git(&home, &["add", "-A"]);
    git(&home, &["commit", "-qm", "templates"]);
    git(&home, &["rm", ".env.old"]);
    git(&home, &["commit", "-qm", "now"]);
    fs::write(home.join(".env"), "staged").unwrap();
    git(&home, &["add", ".env"]);
    let away = copied(&home);
    assert_eq!(git(&away, &["show", "HEAD^:.env.old"]), "template");
    assert_eq!(git(&away, &["show", ":.env"]), "staged");
    assert_eq!(fs::read(away.join(".env")).unwrap(), b"staged");
}

fn copied(home: &Path) -> PathBuf {
    let root = home.parent().unwrap();
    let cache = root.join("base");
    let shot = capture(home, &cache, &Disk::default()).unwrap();
    let pack = root.join("pack");
    shot.pack(home, &cache, None, &pack).unwrap();
    let away = root.join("away");
    receive(&pack, &away, None).unwrap();
    away
}

#[test]
fn hidden_edits_never_enter_the_git_pack() {
    let root = tempdir().unwrap();
    let home = repo(root.path());
    fs::write(home.join(".env"), "template").unwrap();
    git(&home, &["add", ".env"]);
    git(&home, &["commit", "-qm", "settings"]);
    git(&home, &["update-index", "--skip-worktree", ".env"]);
    git(&home, &["update-index", "--assume-unchanged", "page"]);
    for path in [".env", "page"] {
        fs::write(home.join(path), "private edit").unwrap();
    }
    let away = copied(&home);
    let shot = capture(&home, &root.path().join("base"), &Disk::default()).unwrap();
    assert!(shot.left.contains(".env") && shot.left.contains("page"));
    assert!(super::overlay(&home, ".env", false).unwrap().is_none());
    assert!(super::overlay(&home, "page", true).unwrap().is_none());
    let approved = super::overlay(&home, ".env", true).unwrap().unwrap();
    assert_eq!(std::io::read_to_string(approved).unwrap(), "private edit");
    assert_eq!(fs::read(away.join(".env")).unwrap(), b"template");
    assert_eq!(fs::read(away.join("page")).unwrap(), b"one\ntwo\nthree\n");
}

#[cfg(unix)]
#[test]
fn links_and_pipes_stay_in_a_plain_folder_both_ways() {
    let root = tempdir().unwrap();
    let home = root.path().join("plain");
    fs::create_dir(&home).unwrap();
    fs::write(home.join("ordinary"), "normal").unwrap();
    std::os::unix::fs::symlink("ordinary", home.join("link")).unwrap();
    assert!(
        Command::new("mkfifo")
            .arg(home.join("pipe"))
            .status()
            .unwrap()
            .success()
    );
    let away = copied(&home);
    assert_eq!(fs::read_dir(&away).unwrap().count(), 1);
    let shot = capture(&away, &root.path().join("return"), &Disk::default()).unwrap();
    let base = capture(&home, &root.path().join("base"), &Disk::default()).unwrap();
    assert_eq!(shot.files, base.files);
    assert!(base.left.contains("link") && base.left.contains("pipe"));
    assert_eq!(
        fs::read_link(home.join("link")).unwrap(),
        Path::new("ordinary")
    );
    assert!(home.join("pipe").exists());
}

#[test]
fn nested_repositories_stay_behind() {
    let root = tempdir().unwrap();
    let home = repo(root.path());
    git(&home, &["init", "-q", "nested"]);
    fs::write(home.join("nested/notes"), "other").unwrap();
    let away = copied(&home);
    assert!(!away.join("nested").exists());
    assert!(
        capture(&home, &root.path().join("base"), &Disk::default())
            .unwrap()
            .left
            .contains("nested")
    );
}

#[test]
fn origin_and_upstream_go_without_credentials() {
    let root = tempdir().unwrap();
    let home = repo(root.path());
    git(
        &home,
        &[
            "remote",
            "add",
            "origin",
            "https://test:private@example.invalid/a.git?token=hidden",
        ],
    );
    git(&home, &["config", "branch.main.remote", "origin"]);
    git(&home, &["config", "branch.main.merge", "refs/heads/topic"]);
    let away = copied(&home);
    assert_eq!(
        git(&away, &["config", "remote.origin.url"]),
        "https://example.invalid/a.git"
    );
    assert_eq!(
        git(&away, &["config", "branch.main.merge"]),
        "refs/heads/topic"
    );
    assert_eq!(git(&away, &["config", "branch.main.remote"]), "origin");
}

#[test]
fn an_agent_can_commit_away_without_a_global_identity() {
    let root = tempdir().unwrap();
    let home = repo(root.path());
    git(&home, &["config", "user.name", "Test Name"]);
    git(&home, &["config", "user.email", "test@example.invalid"]);
    let away = copied(&home);
    let out = Command::new(kuvo_os::git::program())
        .current_dir(&away)
        .env("HOME", root.path())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "-c",
            "user.useConfigOnly=true",
            "commit",
            "--allow-empty",
            "-qm",
            "away",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        git(&away, &["log", "-1", "--format=%an <%ae>"]),
        "Test Name <test@example.invalid>"
    );
    assert!(!root.path().join(".gitconfig").exists());
}

#[test]
fn names_and_features_are_checked_before_packing() {
    let disk = Disk {
        windows: true,
        case_sensitive: false,
        ..Default::default()
    };
    for name in [
        "a:b.txt",
        "aux.c",
        "dir/con",
        "end.",
        "end ",
        "bad?",
        "COM1",
        "../go",
        ".GiT/config",
    ] {
        assert!(disk.check([name]).is_err(), "{name}");
    }
    for paths in [["README", "Readme"], ["Code/a", "code/b"]] {
        assert!(disk.check(paths).is_err());
    }
    let root = tempdir().unwrap();
    let home = repo(root.path());
    for filter in ["lfs", "other"] {
        fs::write(
            home.join(".gitattributes"),
            format!("page filter={filter}\n"),
        )
        .unwrap();
        assert!(capture(&home, &root.path().join("base"), &disk).is_err());
    }
    fs::remove_file(home.join(".gitattributes")).unwrap();
    git(
        &home,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            "160000",
            &git(&home, &["rev-parse", "HEAD"]),
            "nested",
        ],
    );
    assert!(capture(&home, &root.path().join("base"), &disk).is_err());
}

#[test]
fn a_plain_folder_sends_no_build_or_private_files_and_checks_git() {
    let root = tempdir().unwrap();
    let home = root.path().join("plain");
    fs::create_dir_all(home.join("target")).unwrap();
    assert!(
        capture(
            &home,
            &root.path().join("no-git"),
            &Disk {
                git: false,
                ..Default::default()
            }
        )
        .is_err()
    );
    fs::write(home.join("target/output"), "compiled").unwrap();
    fs::write(home.join("build"), "a file, not a directory").unwrap();
    fs::write(home.join(".env"), "secret").unwrap();
    fs::write(home.join("page"), "working").unwrap();
    let cache = root.path().join("cache");
    let base = capture(&home, &cache, &Disk::default()).unwrap();
    let archive = root.path().join("copy");
    base.pack(&home, &cache, None, &archive).unwrap();
    let away = root.path().join("away");
    receive(&archive, &away, None).unwrap();
    assert_eq!(fs::read(away.join("page")).unwrap(), b"working");
    assert_eq!(
        fs::read(away.join("build")).unwrap(),
        b"a file, not a directory"
    );
    assert_eq!(fs::read_dir(&away).unwrap().count(), 2);
}

#[test]
fn the_new_pack_refuses_a_merge_and_a_computer_without_git() {
    let root = tempdir().unwrap();
    let home = repo(root.path());
    let cache = root.path().join("cache");
    assert!(
        capture(
            &home,
            &cache,
            &Disk {
                git: false,
                ..Default::default()
            }
        )
        .is_err()
    );
    for name in ["MERGE_HEAD", "rebase-merge", "rebase-apply"] {
        let path = home.join(".git").join(name);
        fs::write(&path, "stopped").unwrap();
        assert!(capture(&home, &cache, &Disk::default()).is_err());
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn a_delta_never_consumes_or_replaces_a_previous_plain_copy() {
    let root = tempdir().unwrap();
    let home = root.path().join("plain");
    fs::create_dir(&home).unwrap();
    fs::write(home.join("stay"), "same").unwrap();
    fs::write(home.join("go"), "lost?").unwrap();
    let cache = root.path().join("cache");
    let base = capture(&home, &cache, &Disk::default()).unwrap();
    let pack = root.path().join("pack");
    base.pack(&home, &cache, None, &pack).unwrap();
    let old = root.path().join("old");
    receive(&pack, &old, None).unwrap();
    fs::remove_file(home.join("go")).unwrap();
    fs::write(home.join("new"), "new").unwrap();
    let changed = capture(&home, &cache, &Disk::default()).unwrap();
    changed.pack(&home, &cache, Some(&base), &pack).unwrap();
    let new = root.path().join("new");
    receive(&pack, &new, Some((&old, &base))).unwrap();
    assert_eq!(fs::read(old.join("stay")).unwrap(), b"same");
    assert_eq!(fs::read(old.join("go")).unwrap(), b"lost?");
    assert!(!new.join("go").exists());
    assert_eq!(fs::read(new.join("new")).unwrap(), b"new");
    assert_eq!(fs::read(new.join("stay")).unwrap(), b"same");
}

#[test]
fn a_new_commit_and_staged_deletion_travel_as_a_difference() {
    let root = tempdir().unwrap();
    let home = repo(root.path());
    let cache = root.path().join("cache");
    let first = capture(&home, &cache, &Disk::default()).unwrap();
    let pack = root.path().join("pack");
    first.pack(&home, &cache, None, &pack).unwrap();
    let old = root.path().join("old");
    receive(&pack, &old, None).unwrap();
    fs::write(home.join("page"), "commit this").unwrap();
    git(&home, &["commit", "-qam", "next"]);
    git(&home, &["rm", "delete"]);
    fs::write(home.join("page"), "keep working").unwrap();
    let next = capture(&home, &cache, &Disk::default()).unwrap();
    next.pack(&home, &cache, Some(&first), &pack).unwrap();
    let new = root.path().join("new");
    receive(&pack, &new, Some((&old, &first))).unwrap();
    assert_eq!(
        git(&new, &["status", "--porcelain"]),
        git(&home, &["status", "--porcelain"])
    );
    assert_eq!(
        git(&new, &["rev-parse", "HEAD"]),
        git(&home, &["rev-parse", "HEAD"])
    );
}

#[cfg(unix)]
#[test]
fn a_windows_checkout_retains_links_modes_and_committed_crlf() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = tempdir().unwrap();
    let home = repo(root.path());
    git(&home, &["config", "core.autocrlf", "false"]);
    fs::write(home.join("mixed"), b"a\r\nb\nc\r\n").unwrap();
    fs::write(home.join("crlf"), b"a\r\nb\r\n").unwrap();
    fs::set_permissions(home.join("page"), fs::Permissions::from_mode(0o755)).unwrap();
    symlink("page", home.join("link")).unwrap();
    git(&home, &["add", "-A"]);
    git(&home, &["commit", "-qm", "endings"]);
    let cache = root.path().join("cache");
    let before = capture(&home, &cache, &Disk::default()).unwrap();
    let win = root.path().join("pc");
    git(
        &home,
        &["clone", "--no-checkout", "--no-hardlinks", ".", "../pc"],
    );
    for (key, value) in [
        ("core.autocrlf", "true"),
        ("core.symlinks", "false"),
        ("core.filemode", "false"),
    ] {
        git(&win, &["config", key, value]);
    }
    git(&win, &["checkout", "-q", "main"]);
    assert_eq!(fs::read(win.join("link")).unwrap(), b"page");
    assert!(!fs::symlink_metadata(win.join("link")).unwrap().is_symlink());
    let win_cache = root.path().join("windows-base");
    let other = capture(&win, &win_cache, &Disk::default()).unwrap();
    assert_eq!(before, other);
    let pack = root.path().join("copy");
    other.pack(&win, &win_cache, None, &pack).unwrap();
    let away = root.path().join("away");
    receive(&pack, &away, None).unwrap();
    assert_eq!(git(&away, &["status", "--porcelain"]), "");
    assert!(
        fs::symlink_metadata(away.join("link"))
            .unwrap()
            .is_symlink()
    );
    assert_ne!(
        fs::metadata(away.join("page"))
            .unwrap()
            .permissions()
            .mode()
            & 0o111,
        0
    );
}

#[test]
fn a_staged_deletion_does_not_readd_an_untracked_private_replacement() {
    let root = tempdir().unwrap();
    let home = repo(root.path());
    fs::write(home.join(".env"), "template").unwrap();
    git(&home, &["add", ".env"]);
    git(&home, &["commit", "-qm", "template"]);
    git(&home, &["rm", "--cached", ".env"]);
    fs::write(home.join(".env"), "private").unwrap();
    let away = copied(&home);
    assert!(!away.join(".env").exists());
}
#[test]
fn replacing_a_file_with_a_directory_never_expands_the_private_inventory() {
    let root = tempdir().unwrap();
    let home = repo(root.path());
    fs::remove_file(home.join("page")).unwrap();
    fs::create_dir(home.join("page")).unwrap();
    fs::write(home.join("page/public"), "take").unwrap();
    fs::write(home.join("page/.env"), "private").unwrap();
    let cache = root.path().join("objects");
    let shot = capture(&home, &cache, &Disk::default()).unwrap();
    let pack = root.path().join("pack");
    shot.pack(&home, &cache, None, &pack).unwrap();
    let away = root.path().join("away");
    receive(&pack, &away, None).unwrap();
    assert!(!away.join("page/.env").exists());
    assert_eq!(fs::read(away.join("page/public")).unwrap(), b"take");
}

#[test]
fn sparse_names_are_protected_locally_but_only_present_edits_are_named() {
    let root = tempdir().unwrap();
    let folder = repo(root.path());
    for i in 0..2500 {
        fs::write(folder.join(format!("entry-{i}")), "unchanged").unwrap();
    }
    git(&folder, &["add", "."]);
    git(&folder, &["commit", "-qm", "many"]);
    for i in 0..2500 {
        if i < 30 {
            fs::write(folder.join(format!("entry-{i}")), "edited").unwrap();
        } else if i >= 32 {
            fs::remove_file(folder.join(format!("entry-{i}"))).unwrap();
        }
    }
    let mut child = Command::new(kuvo_os::git::program())
        .current_dir(&folder)
        .args(["update-index", "--skip-worktree", "--stdin"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write;
        let mut input = child.stdin.take().unwrap();
        for i in 0..2500 {
            writeln!(&mut input, "entry-{i}").unwrap();
        }
    }
    assert!(child.wait().unwrap().success());
    let cache = root.path().join("cache");
    let shot = capture(&folder, &cache, &Disk::default()).unwrap();
    assert_eq!(shot.left.len(), 2500);
    let (names, count) = shot.left_behind(&folder, &cache).unwrap();
    assert_eq!((names.len(), count), (20, 30));
    assert!(
        names
            .iter()
            .all(|name| fs::read(folder.join(name)).unwrap() == b"edited")
    );
    let n = serde_json::to_vec(&serde_json::json!({"left":names,"leftCount":count}))
        .unwrap()
        .len();
    eprintln!("2500 protected names, 30 edits: {n} B");
    assert!(n < 700);
}

#[test]
fn a_computer_with_git_reports_it_in_the_disk_probe() {
    let scratch = tempdir().unwrap();
    assert!(Disk::here(scratch.path()).unwrap().git);
}

#[test]
fn a_revision_inside_the_scan_cannot_lend_a_file_digest() -> std::io::Result<()> {
    use std::time::{Duration, SystemTime};
    for tracked in [false, true] {
        let temp = tempdir()?;
        let folder = if tracked {
            repo(temp.path())
        } else {
            let folder = temp.path().join("site");
            fs::create_dir(&folder)?;
            folder
        };
        let page = folder.join("page");
        fs::write(&page, "one")?;
        // A clock tick that hasn't ended yet can also stamp a later write.
        fs::File::options().write(true).open(&page)?
            .set_modified(SystemTime::now() + Duration::from_secs(60))?;
        let mut revisions = super::Revisions::new();
        let cache = temp.path().join("cache");
        let first = super::capture_pass(&folder, &cache, &Disk::default(), None, &mut revisions)?;
        assert!(!revisions.contains_key("page"));
        fs::write(&page, "two")?;
        let next = super::capture_pass(&folder, &cache, &Disk::default(),
            Some((&first, &revisions)), &mut super::Revisions::new())?;
        assert_ne!(first, next);
    }
    Ok(())
}
