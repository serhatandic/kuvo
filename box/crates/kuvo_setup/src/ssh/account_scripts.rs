//! POSIX account lock commands shared by SSH setup operations.

use std::io;

pub(in crate::ssh) const BUSY: i32 = 8;
pub(in crate::ssh) const LOST: i32 = 73;
pub(in crate::ssh) const BAD_ACCOUNT: i32 = 74;

pub(in crate::ssh) fn new_token() -> io::Result<String> {
    Ok(format!(
        "guarded-{}",
        hex::encode(crate::random::<24>().map_err(io::Error::other)?)
    ))
}

pub(in crate::ssh) fn claim_script(root: &str, token: &str, preflight: &str) -> String {
    locked_script(
        root,
        0,
        &format!(
            r#"{preflight}
if claimed; then exit {BUSY}; fi
ln -s '{token}' "$A" || exit {BAD_ACCOUNT}"#
        ),
    )
}

pub(in crate::ssh) fn release_script(root: &str, token: &str) -> String {
    locked_script(
        root,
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

/// The account an add over SSH holds, beside `~/.kuvo-code`.
pub(crate) const RESERVATION: &str = ".kuvo-code-adding";

pub(in crate::ssh) fn locked_script(root: &str, wait: u8, script: &str) -> String {
    let (marker, prepare) = if root == ".kuvo-code" {
        (RESERVATION.to_owned(), String::new())
    } else {
        (
            format!("{root}/run/ssh-adding"),
            format!(
                r#"[ ! -L "$HOME/{root}" ] && [ ! -L "$HOME/{root}/run" ] || exit {BAD_ACCOUNT}
(umask 077; mkdir -p "$HOME/{root}/run") || exit {BAD_ACCOUNT}"#
            ),
        )
    };
    format!(
        r#"{prepare}
A="$HOME/{marker}"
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

pub(in crate::ssh) fn owns(token: &str) -> String {
    format!("[ \"$(readlink \"$A\" 2>/dev/null)\" = '{token}' ]")
}
