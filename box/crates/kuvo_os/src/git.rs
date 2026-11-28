//! The git program every part of Kuvo runs.
//!
//! On a Mac, `/usr/bin/git` is a stand-in that looks up the selected
//! developer tools and hands each run to their git, which costs about
//! 10 ms per run and stalls under load. When PATH leads to that stand-in,
//! Kuvo runs the git it hands off to, found once per box run. Any other git
//! on PATH (Homebrew's, say), and every other platform, stays `git` on PATH.

use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// The git to run for a command that inherits the box's own PATH.
pub fn program() -> PathBuf {
    static OWN: OnceLock<PathBuf> = OnceLock::new();
    OWN.get_or_init(|| program_under(&std::env::var_os("PATH").unwrap_or_default()))
        .clone()
}

/// The git to run for a command started with `path` as its PATH.
pub fn program_under(path: &OsStr) -> PathBuf {
    if !crate::platform::ON_MAC {
        return PathBuf::from("git");
    }
    static REAL: OnceLock<Option<PathBuf>> = OnceLock::new();
    choose(path, Path::new(STAND_IN), || {
        REAL.get_or_init(stand_in_target).clone()
    })
}

const STAND_IN: &str = "/usr/bin/git";

/// `git` on `path`, unless the first one there is `stand_in`: then the git
/// it hands off to, when that is still a file.
fn choose(path: &OsStr, stand_in: &Path, real: impl FnOnce() -> Option<PathBuf>) -> PathBuf {
    let env = [(OsString::from("PATH"), path.to_owned())].into();
    let first = crate::platform::which(OsStr::new("git"), &env, &[]);
    first
        .filter(|found| found.path() == stand_in)
        .and_then(|_| real())
        .filter(|real| real.is_file())
        .unwrap_or_else(|| PathBuf::from("git"))
}

/// What `xcrun --find git` names, the git the stand-in runs; `None` when the
/// developer tools are missing or don't answer within a few seconds.
fn stand_in_target() -> Option<PathBuf> {
    use std::process::{Command, Stdio};
    let mut child = Command::new("/usr/bin/xcrun")
        .args(["--find", "git"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let started = std::time::Instant::now();
    while child.try_wait().ok()?.is_none() {
        if started.elapsed() > std::time::Duration::from_secs(5) {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let out = child.wait_with_output().ok()?;
    let found = PathBuf::from(String::from_utf8(out.stdout).ok()?.trim());
    (out.status.success() && found.is_absolute() && found.file_name() == Some(OsStr::new("git")))
        .then_some(found)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn program_at(folder: &Path) -> PathBuf {
        std::fs::create_dir_all(folder).unwrap();
        let git = folder.join("git");
        std::fs::write(&git, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
        git
    }

    fn path(folders: &[&Path]) -> OsString {
        std::env::join_paths(folders).unwrap()
    }

    #[test]
    fn the_stand_in_on_path_gives_way_to_the_git_it_runs() {
        let home = tempfile::tempdir().unwrap();
        let stand_in = program_at(&home.path().join("usr/bin"));
        let real = program_at(&home.path().join("tools/usr/bin"));
        let chosen = choose(
            &path(&[stand_in.parent().unwrap()]),
            &stand_in,
            || Some(real.clone()),
        );
        assert_eq!(chosen, real);
    }

    #[test]
    fn git_on_path_stays_when_the_stand_in_cant_be_resolved() {
        let home = tempfile::tempdir().unwrap();
        let stand_in = program_at(&home.path().join("usr/bin"));
        let folder = path(&[stand_in.parent().unwrap()]);
        assert_eq!(choose(&folder, &stand_in, || None), PathBuf::from("git"));
        let gone = home.path().join("removed/git");
        assert_eq!(
            choose(&folder, &stand_in, || Some(gone)),
            PathBuf::from("git"),
            "a git that is no longer there falls back to PATH"
        );
    }

    #[test]
    fn another_git_first_on_path_is_left_to_path() {
        let home = tempfile::tempdir().unwrap();
        let stand_in = program_at(&home.path().join("usr/bin"));
        let brew = program_at(&home.path().join("brew/bin"));
        let mut asked = false;
        let chosen = choose(
            &path(&[brew.parent().unwrap(), stand_in.parent().unwrap()]),
            &stand_in,
            || {
                asked = true;
                Some(stand_in.clone())
            },
        );
        assert_eq!(chosen, PathBuf::from("git"));
        assert!(!asked, "the stand-in's target is looked up only when it would run");
        assert_eq!(
            choose(&path(&[]), &stand_in, || Some(brew.clone())),
            PathBuf::from("git"),
            "no git on PATH stays git"
        );
    }

    #[test]
    fn this_computers_git_runs() {
        let git = program();
        let own = [(OsString::from("PATH"), std::env::var_os("PATH").unwrap_or_default())].into();
        let first = crate::platform::which(OsStr::new("git"), &own, &[]);
        if crate::platform::ON_MAC && first.is_some_and(|git| git.path() == Path::new(STAND_IN)) {
            if let Some(real) = stand_in_target() {
                assert_eq!(git, real, "the stand-in's own git runs");
            }
        } else {
            assert_eq!(git, PathBuf::from("git"));
        }
        if let Ok(ran) = std::process::Command::new(&git).arg("--version").output() {
            assert!(ran.status.success(), "{git:?} --version");
        }
    }
}
