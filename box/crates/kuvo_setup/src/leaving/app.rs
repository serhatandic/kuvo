//! The app on Windows, which goes with Kuvo: its folder, its Start menu entry, its links, its entry
//! in Installed apps, and the key it keeps in Credential Manager. Windows has one way to take an app
//! away and this is it, whoever asks: the app's own Remove Kuvo, Installed apps, or another computer.

use std::{
    fs, io,
    path::Path,
    time::{Duration, Instant},
};

use kuvo_os::platform::windows_conventional_path;
use kuvo_store::files;
use kuvo_installed_app::{Lock, credentials, processes};

use super::{Choice, Places, Report, remove_any, start_worker};

/// How long a setup that's running has to finish before a removal goes on.
const SETTING_UP: Duration = Duration::from_secs(300);

/// How long what has just stopped has to let go of Kuvo's folder before it's ended.
const LETTING_GO: Duration = Duration::from_secs(10);
/// How long another program has (`Places::held`).
pub(super) const HELD: Duration = Duration::from_secs(30);

/// The folders of Kuvo's that its own programs run from. (A person may run theirs from a worktree.)
const PROGRAMS: [&str; 7] = ["bin", "versions", "engine", "rescue", "browser", "agents", "run"];

/// In the receipts from when a worker is started until what it was asked is done, or isn't. (The app
/// itself goes after that.)
const WORKING: &str = "working";

fn working(home: &Path) -> Option<std::path::PathBuf> {
    Some(home.parent()?.join(super::RECEIPTS).join(WORKING))
}

pub(super) fn begins(home: &Path) -> io::Result<()> {
    working(home).map_or(Ok(()), |file| fs::write(file, ""))
}

pub(super) fn decided(home: &Path) {
    if let Some(file) = working(home) {
        let _ = files::remove_file_synced(&file);
    }
}

impl Places {
    /// Moves Kuvo's folder aside, to be deleted: Windows does that only while nothing in it is open.
    /// What Kuvo stopped lets go in a moment, and a program of Kuvo's own that still runs there is
    /// ended; what else has something open there is the person's to close. In one step: until it's
    /// done nothing has changed, and then it's decided.
    pub(super) fn move_when_free(&self) -> io::Result<()> {
        files::create_private_dirs(&self.receipts())?;
        let aside = self.detached();
        let started = Instant::now();
        let mut ended = false;
        loop {
            let Err(error) = files::replace_synced(&self.home, &aside) else { return Ok(()) };
            if error.kind() == io::ErrorKind::NotFound {
                return Err(error);
            }
            if started.elapsed() >= self.held {
                return Err(io::Error::new(error.kind(), format!("Another program has something in Kuvo’s folder open ({}). Close the terminals, editors and File Explorer windows that show it, then try again.", plain(&self.home).display())));
            }
            if !ended && started.elapsed() >= LETTING_GO {
                ended = true;
                for folder in PROGRAMS {
                    if let Err(error) = processes::end_in(&plain(&self.home).join(folder)) {
                        eprintln!("Ending what runs in Kuvo’s folder: {error}");
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Waits until a removal its worker was given has ended, for at most `limit`: its folder kept, or
    /// gone with all in it, and only then. (The app itself goes once its windows have.)
    pub fn wait_ended(&self, choice: Choice, limit: Duration) -> io::Result<()> {
        let until = Instant::now() + limit;
        loop {
            // (Looked at before why it stopped, which is noted before its job goes.)
            let done = match choice {
                Choice::Keep => super::noted_kept(&self.home) && ![super::JOB, super::ASKED].iter().any(|mark| self.home.join(mark).exists()),
                Choice::All => self.only_the_app()? && !self.unfinished()?,
            } && !working(&self.home).is_some_and(|file| file.exists());
            if let Some(problem) = super::failed(&self.home) {
                return Err(io::Error::other(problem));
            }
            if done {
                return Ok(());
            }
            if Instant::now() >= until {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "Kuvo hasn’t finished removing itself. Look again later."));
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }
}

impl Places {
    /// Whether an All Data here was cut short, with some of what it erases still there.
    pub fn unfinished(&self) -> io::Result<bool> {
        detached(&self.receipts()).map(|folders| !folders.is_empty())
    }
}

/// Kuvo's folders put aside to be deleted, this removal's and what's left of an earlier one's.
fn detached(receipts: &Path) -> io::Result<Vec<std::path::PathBuf>> {
    let entries = match fs::read_dir(receipts) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with(super::DETACHED) {
            found.push(entry.path());
        }
    }
    Ok(found)
}

/// Deletes them. (A file in one may be held a moment longer, by a virus scan.)
pub(super) fn clear_detached(receipts: &Path) -> io::Result<()> {
    for folder in detached(receipts)? {
        kuvo_installed_app::removal::remove_folder(&folder)
            .map_err(|error| io::Error::new(error.kind(), format!("Some of Kuvo’s files couldn’t be deleted yet ({}). Uninstall Kuvo again to finish.", plain(&folder).display())))?;
    }
    Ok(())
}

/// A path as Windows' programs say it, without its `\\?\`.
fn plain(path: &Path) -> std::path::PathBuf {
    windows_conventional_path(path).unwrap_or_else(|| path.to_owned())
}

/// Held while a removal is carried out: no setup puts the app back meanwhile.
pub struct Changing {
    _lock: Option<Lock>,
}

impl Places {
    pub fn changing(&self) -> Changing {
        Changing { _lock: self.app.as_ref().and_then(|app| app.lock(SETTING_UP).ok().flatten()) }
    }
}

/// Forgets the credentials whose names `ours` says are Kuvo's own; whether that could be done.
pub(super) fn forget_credentials(ours: impl Fn(&str) -> bool, what: &str, report: &mut Report) -> bool {
    match credentials::forget(ours) {
        Ok(_) => true,
        Err(error) => {
            report.problems.push(format!("{what} in Credential Manager stays: {error}"));
            false
        }
    }
}

/// The app's key and the app itself, once Kuvo's folder is kept or erased.
pub(super) fn remove(places: &Places, choice: Choice, report: &mut Report) {
    // (Named after Kuvo's folder, as the app writes it: a plain path, in whatever case.)
    let home = plain(&places.home);
    let key = credentials::app_key(&home.display().to_string());
    if forget_credentials(|name| name.eq_ignore_ascii_case(&key), "The app’s key", report) {
        report.signed_out.push("This PC’s app key".into());
    }
    let Some(app) = places.app.as_ref().filter(|app| app.installed()) else { return };
    let problems = app.remove();
    if problems.is_empty() {
        report.removed.push(app.folder().to_owned());
    }
    report.problems.extend(problems);
    // (An app that was open until just now may have written its own settings again.)
    if choice == Choice::All {
        match only_the_apps(&places.home).and_then(|only| if only { remove_any(&places.home).map(drop) } else { Ok(()) }) {
            Ok(()) => {}
            Err(error) => report.problems.push(format!("{} stays: {error}", places.home.display())),
        }
    }
}

/// Whether nothing in Kuvo's folder is a Kuvo's: the app's own settings at most, and what its setup
/// had staged. (None there: nothing is.)
fn only_the_apps(home: &Path) -> io::Result<bool> {
    let entries = match fs::read_dir(home) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let name = entry?.file_name();
        if name != "desktop" && name != "updates" {
            return Ok(false);
        }
    }
    Ok(true)
}

impl Places {
    /// Whether this PC has only the app, and no Kuvo it set up.
    pub fn only_the_app(&self) -> io::Result<bool> {
        only_the_apps(&self.home)
    }
}

/// Hands the removal of the app alone to a worker outside its folder: this PC's Kuvo was never set
/// up, or is gone already.
pub fn hand_over_app(places: &Places) -> io::Result<()> {
    super::forget_failed(&places.home);
    start_worker(&places.home, &["remove-app"])
}

/// Removes the app where there's no Kuvo behind it (`kuvo-box remove-app`), and what a removal that
/// was cut short had left to do.
pub fn remove_app_alone(places: &Places) -> io::Result<Report> {
    let _changing = places.changing();
    if !places.only_the_app()? {
        return Err(io::Error::other("Kuvo is set up on this PC: it’s removed with it."));
    }
    // (Where one of these can't be done, the app stays, to uninstall it again.)
    if places.app.is_some() {
        kuvo_keeper::windows::StartupTask::forget(&places.home)
            .map_err(|error| io::Error::new(error.kind(), format!("Kuvo’s startup entries couldn’t be removed: {error}. Uninstall Kuvo again to finish.")))?;
    }
    clear_detached(&places.receipts())?;
    decided(&places.home);
    let mut report = Report { choice: Some(Choice::All), ..Report::default() };
    // (It looks again whether Kuvo was set up here meanwhile, and leaves that.)
    remove(places, Choice::All, &mut report);
    Ok(report)
}
