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

/// Process options come before Git's subcommand, even for a child with a cleared
/// environment. They never change the user's Git settings.
fn configure(command: &mut std::process::Command) {
    if crate::platform::ON_WINDOWS {
        command.args(["-c", "core.longpaths=true"]);
    }
}

pub fn command() -> std::process::Command {
    let mut command = std::process::Command::new(program());
    configure(&mut command);
    command
}

pub fn async_command() -> tokio::process::Command {
    command().into()
}

pub fn async_command_for(program: PathBuf, background: bool) -> tokio::process::Command {
    let mut command = if background {
        crate::process::background_command(program)
    } else {
        tokio::process::Command::new(program)
    };
    configure(command.as_std_mut());
    command
}

/// Git operations that expect text on success and a reason on failure.
pub fn text(output: std::process::Output) -> Result<String, String> {
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned());
    }
    let reason = String::from_utf8_lossy(&output.stderr);
    let reason = reason.trim();
    Err(if reason.is_empty() {
        format!("Git stopped without giving a reason ({}).", output.status)
    } else {
        reason.strip_prefix("fatal: ").unwrap_or(reason).to_owned()
    })
}

/// Commands issued by an agent or a shell don't go through our Git command.
/// Append the same setting after any inherited ones, once even for nested shells.
#[cfg(any(windows, test))]
pub fn long_paths(env: &mut crate::platform::Environment) {
    use crate::platform::{Platform, env_value};
    let value = |name: &str| env_value(Platform::Windows, env, name).and_then(OsStr::to_str);
    let count = value("GIT_CONFIG_COUNT").and_then(|n| n.parse::<u16>().ok()).unwrap_or(0);
    if count > 0 && value(&format!("GIT_CONFIG_KEY_{}", count - 1)) == Some("core.longpaths")
        && value(&format!("GIT_CONFIG_VALUE_{}", count - 1)) == Some("true")
    {
        return;
    }
    let key = format!("GIT_CONFIG_KEY_{count}");
    let setting = format!("GIT_CONFIG_VALUE_{count}");
    env.retain(|name, _| !name.eq_ignore_ascii_case("GIT_CONFIG_COUNT")
        && !name.eq_ignore_ascii_case(&key) && !name.eq_ignore_ascii_case(&setting));
    env.insert("GIT_CONFIG_COUNT".into(), (u32::from(count) + 1).to_string().into());
    env.insert(key.into(), "core.longpaths".into());
    env.insert(setting.into(), "true".into());
}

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

/// Whether running the git on `path` would open macOS's window to install its developer tools: its
/// stand-in comes first there, and they're missing. (`xcode-select` only says where they are.)
pub fn asks_to_install(path: &OsStr) -> bool {
    crate::platform::ON_MAC && would_ask(path, Path::new(STAND_IN), || tools().is_some())
}

fn would_ask(path: &OsStr, stand_in: &Path, tools: impl FnOnce() -> bool) -> bool {
    let env = [(OsString::from("PATH"), path.to_owned())].into();
    crate::platform::which(OsStr::new("git"), &env, &[]).is_some_and(|found| found.path() == stand_in) && !tools()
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

/// Where the selected developer tools are, if they have a git.
fn tools() -> Option<PathBuf> {
    said("/usr/bin/xcode-select", &["-p"]).filter(|tools| tools.join("usr/bin/git").is_file())
}

/// What `xcrun --find git` names, the git the stand-in runs; `None` when the
/// developer tools are missing or don't answer within a few seconds.
fn stand_in_target() -> Option<PathBuf> {
    // (Without them, `xcrun` opens the window to install them too.)
    tools()?;
    said("/usr/bin/xcrun", &["--find", "git"]).filter(|found| found.file_name() == Some(OsStr::new("git")))
}

/// The path one of Apple's programs prints.
fn said(program: &str, args: &[&str]) -> Option<PathBuf> {
    use std::process::{Command, Stdio};
    let mut child = Command::new(program)
        .args(args)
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
    (out.status.success() && found.is_absolute()).then_some(found)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_session_start_preserves_inherited_git_options_in_nested_shells() {
        let mut env = crate::platform::Environment::from([
            ("GIT_CONFIG_COUNT".into(), "1".into()),
            ("GIT_CONFIG_KEY_0".into(), "core.abbrev".into()),
            ("GIT_CONFIG_VALUE_0".into(), "12".into()),
        ]);
        long_paths(&mut env);
        long_paths(&mut env);
        assert_eq!(env[OsStr::new("GIT_CONFIG_COUNT")], "2");
        let home = tempfile::tempdir().unwrap();
        for (key, expected) in [("core.longpaths", "true"), ("core.abbrev", "12")] {
            let output = std::process::Command::new(program()).current_dir(home.path())
                .envs(&env).args(["config", "--get", key]).output().unwrap();
            assert!(output.status.success());
            assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), expected);
        }
    }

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
    fn the_stand_in_asks_to_install_the_tools_it_hands_off_to() {
        let home = tempfile::tempdir().unwrap();
        let stand_in = program_at(&home.path().join("usr/bin"));
        let brew = program_at(&home.path().join("brew/bin"));
        let own = path(&[stand_in.parent().unwrap()]);
        assert!(would_ask(&own, &stand_in, || false));
        assert!(!would_ask(&own, &stand_in, || true), "they're here");
        let brews = path(&[brew.parent().unwrap(), stand_in.parent().unwrap()]);
        assert!(!would_ask(&brews, &stand_in, || false), "another git comes first");
        assert!(!would_ask(&path(&[]), &stand_in, || false), "there's none at all");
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
