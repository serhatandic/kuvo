//! GitHub CLI (`gh`), whose sign-in is the computer's GitHub account: one way to run it.

use std::{ffi::OsStr, path::Path, process::Stdio, time::Duration};

use kuvo_os::platform::{self, Environment};
use tokio::process::Command;
use zeroize::Zeroizing;

const TIME: Duration = Duration::from_secs(5);

/// `gh` with `args`, never asking anything; `None` where it isn't installed.
pub fn command(args: &[&str]) -> Option<Command> {
    let env: Environment = std::env::vars_os().collect();
    let gh = platform::which(OsStr::new("gh"), &env, &[])?;
    let mut process = Command::new(gh.path());
    process.args(args);
    process.current_dir(std::env::temp_dir());
    process.envs([
        ("GH_PROMPT_DISABLED", "1"),
        ("GH_NO_UPDATE_NOTIFIER", "1"),
        ("NO_COLOR", "1"),
    ]);
    process
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    process.kill_on_drop(true);
    Some(process)
}

/// Whether `hosts` (its `hosts.yml`, which names each account also where the keychain keeps its
/// token) has one for github.com.
pub fn lists_account(hosts: &Path) -> bool {
    let Ok(hosts) = std::fs::read_to_string(hosts).map(Zeroizing::new) else { return false };
    hosts.lines().any(|line| matches!(line.trim_end(), "github.com:" | "\"github.com\":"))
}

/// The computer's own sign-in to github.com, where it has one. Only ever sent to GitHub: never
/// into a log, an answer or an error.
pub(crate) async fn token() -> Option<Zeroizing<String>> {
    let mut asked = command(&["auth", "token", "--hostname", "github.com"])?;
    let said = tokio::time::timeout(TIME, asked.output()).await.ok()?.ok()?;
    let out = Zeroizing::new(said.stdout);
    let token = std::str::from_utf8(&out).ok()?.trim();
    let whole = !token.is_empty() && token.bytes().all(|b| b.is_ascii_graphic());
    (said.status.success() && whole).then(|| Zeroizing::new(token.to_owned()))
}
