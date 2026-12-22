//! Kuvo stopped on this computer until it next starts: Stop in a Mac's menu bar, and Quit Kuvo in the tray
//! on Windows and Linux. `run/paused` says so. The keeper stops the resident, with the agents it runs, and
//! goes itself. The rescue job leaves it so, and so does Windows' sign-in task, which comes round each
//! minute. It's over as Kuvo is opened (a keeper that starts takes the mark away), and at the next login:
//! Kuvo Helper's on a Mac, cron's `@reboot` on Linux, and on Windows the sign-in after the one the mark
//! names.

use std::{io, path::Path};

use kuvo_store::{files, home::Home};

const MARK: &str = "paused";

/// Asks Kuvo's keeper here to stop everything, itself too. The resident that asks is stopped with it.
pub fn pause(home: &Home) -> io::Result<()> {
    #[cfg(unix)]
    return by_the_shell_keeper(home);
    // (The native keeper watches for the mark.)
    #[cfg(windows)]
    mark(&home.run())
}

/// Marks Kuvo stopped, until this sign-in to Windows is over where that's known.
pub(crate) fn mark(run: &Path) -> io::Result<()> {
    files::write_secret(&run.join(MARK), signed_in().unwrap_or_default().as_bytes())
}

/// The sign-in task comes round: a stop made in an earlier sign-in than this one is over.
pub(crate) fn signs_in(run: &Path) -> io::Result<()> {
    ends_after(run, signed_in().as_deref())
}

fn ends_after(run: &Path, sign_in: Option<&str>) -> io::Result<()> {
    let mark = run.join(MARK);
    let made = files::text_of(&mark).unwrap_or_default();
    // (One that names none, or a sign-in that can't be told, waits for Kuvo to be opened.)
    if !made.trim().is_empty() && sign_in.is_some_and(|now| now != made.trim()) {
        files::remove_file_synced(&mark)?;
    }
    Ok(())
}

/// This sign-in to Windows, by when it began.
fn signed_in() -> Option<String> {
    #[cfg(windows)]
    match kuvo_os::windows::signed_in_at() {
        Ok(at) => return Some(at.to_string()),
        Err(error) => eprintln!("Reading when this sign-in began: {error}"),
    }
    None
}

#[cfg(unix)]
fn by_the_shell_keeper(home: &Home) -> io::Result<()> {
    let keeper = crate::shell_keeper(&home.bin());
    if !keeper.is_file() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "its keeper is missing."));
    }
    let account = home
        .root()
        .parent()
        .filter(|folder| home.root() == folder.join(".kuvo-code"))
        .ok_or_else(|| io::Error::other("its keeper does not run from this folder."))?;
    let mut task = kuvo_os::process::Spawn::new("/bin/sh", std::env::vars_os().collect());
    task.env.insert("HOME".into(), account.as_os_str().into());
    task.cwd = Some(home.root().to_owned());
    task.args = vec![keeper.into_os_string(), "pause".into()];
    task.spawn()?.leave_running_on_drop();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_stop_lasts_for_the_sign_in_it_was_made_in() {
        let scratch = tempfile::tempdir().unwrap();
        let run = scratch.path();
        let stopped = |made: &str, now: Option<&str>| {
            fs::write(run.join(MARK), made).unwrap();
            ends_after(run, now).unwrap();
            run.join(MARK).exists()
        };
        assert!(stopped("134108", Some("134108")), "each minute of the same sign-in");
        assert!(!stopped("134108", Some("134999")), "the next one");
        assert!(stopped("134108", None) && stopped("", Some("134999")), "not known: until Kuvo is opened");
        fs::remove_file(run.join(MARK)).unwrap();
        ends_after(run, Some("134999")).unwrap();
    }
}
