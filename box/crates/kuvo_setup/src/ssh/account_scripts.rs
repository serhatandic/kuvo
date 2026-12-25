//! The hold an update from another computer has on a machine's account across its SSH commands, and
//! the lock each command takes there.

use std::{io, path::Path, time::Duration};

pub(super) const BUSY: i32 = 8;
pub(super) const LOST: i32 = 73;
const BAD_ACCOUNT: i32 = 74;

/// Beside `~/.kuvo-code`. An add over SSH held the account by it too.
const RESERVATION: &str = ".kuvo-code-adding";
/// Longer than any update takes: a hold older than this was left by one that never finished.
const HOLD_MINUTES: u64 = 60;

/// Whether another computer is changing Kuvo in the account whose home this is.
pub fn account_held(account: &Path) -> bool {
    match account.join(RESERVATION).symlink_metadata() {
        Ok(hold) => hold
            .modified()
            .ok()
            .and_then(|made| made.elapsed().ok())
            .is_none_or(|age| age < Duration::from_secs(HOLD_MINUTES * 60)),
        Err(error) => error.kind() != io::ErrorKind::NotFound,
    }
}

pub(super) fn new_token() -> io::Result<String> {
    Ok(format!(
        "guarded-{}",
        hex::encode(crate::random::<24>().map_err(io::Error::other)?)
    ))
}

pub(super) fn claim_script(token: &str, preflight: &str) -> String {
    locked_script(
        0,
        &format!(
            r#"{preflight}
if [ -L "$A" ] && [ -n "$(find "$A" -prune -mmin +{HOLD_MINUTES} 2>/dev/null)" ]; then rm -f "$A"; fi
if claimed; then exit {BUSY}; fi
ln -s '{token}' "$A" || exit {BAD_ACCOUNT}"#
        ),
    )
}

pub(super) fn release_script(token: &str) -> String {
    locked_script(
        5,
        &format!(
            r#"
if claimed; then
  prior=$(readlink "$A") || exit {BAD_ACCOUNT}
  if [ "$prior" = '{token}' ]; then rm -f "$A"; fi
fi"#
        ),
    )
}

pub(super) fn locked_script(wait: u8, script: &str) -> String {
    format!(
        r#"A="$HOME/{RESERVATION}"
claimed() {{ [ -e "$A" ] || [ -L "$A" ]; }}
if [ -L "$A.lock" ] || {{ [ -e "$A.lock" ] && [ ! -f "$A.lock" ]; }}; then
  echo 'The Kuvo Code account lock must be a regular file.' >&2
  exit {BAD_ACCOUNT}
fi
(umask 077; : >>"$A.lock") || exit {BAD_ACCOUNT}
(
  case "$(uname -s)" in
    Darwin) /usr/bin/lockf -t {wait} 9 ;;
    *) flock -w {wait} -E 75 9 ;;
  esac
  status=$?
  if [ "$status" -ne 0 ]; then
    if [ "$status" -eq 75 ] && claimed; then exit {BUSY}; fi
    exit {BAD_ACCOUNT}
  fi
  trap '' HUP
  {script}
) 9<>"$A.lock""#
    )
}

pub(super) fn owns(token: &str) -> String {
    format!("[ \"$(readlink \"$A\" 2>/dev/null)\" = '{token}' ]")
}
