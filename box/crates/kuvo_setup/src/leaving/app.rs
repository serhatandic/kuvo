//! The app on Windows, which goes with Kuvo: its folder, its Start menu entry, its links, its entry
//! in Installed apps, and the key it keeps in Credential Manager. Windows has one way to take an app
//! away and this is it, whoever asks: the app's own Remove Kuvo, Installed apps, or another computer.

use std::{
    fs, io,
    path::Path,
    time::Duration,
};

use kuvo_os::platform::windows_conventional_path;
use kuvo_store::files;
use kuvo_windows_app::{App, Lock, credentials};

use super::{Choice, Places, Report, remove_any, start_worker};

/// How long a setup that's running has to finish before a removal goes on.
const SETTING_UP: Duration = Duration::from_secs(300);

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
    let home = windows_conventional_path(&places.home).unwrap_or_else(|| places.home.clone());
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
    start_worker(&places.home, &["remove-app"])
}

/// Removes the app where there's no Kuvo behind it (`kuvo-box remove-app`).
pub fn remove_app_alone(places: &Places) -> io::Result<Report> {
    let _changing = places.changing();
    if !places.only_the_app()? {
        return Err(io::Error::other("Kuvo is set up on this PC: it’s removed with it."));
    }
    let mut report = Report { choice: Some(Choice::All), ..Report::default() };
    remove(places, Choice::All, &mut report);
    if places.app.as_ref().is_none_or(|app: &App| !app.installed()) {
        files::remove_tree_synced(&places.home)?;
    }
    Ok(report)
}
