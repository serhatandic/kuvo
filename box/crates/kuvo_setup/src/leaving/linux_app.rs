//! The app on Linux, which goes with Kuvo as it does on Windows: its folder, its menu entry with its
//! links, its `kuvo` command, and the key it keeps in the keyring.

use std::{
    fs::{File, TryLockError},
    io,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use kuvo_installed_app::linux::Entries;

use super::{Choice, Places, Report, only_the_apps, remove_any};

/// How long an install that's running has to finish before the app is taken away.
const SETTING_UP: Duration = Duration::from_secs(300);
/// How long a window that says Kuvo was removed has to be read and closed.
const READ: Duration = Duration::from_secs(120);
/// How long the open app has to end once it's asked to.
const CLOSING: Duration = Duration::from_secs(20);

/// In the app's own folder, what says its key is in the keyring (`gpui/kuvo/src/keeper.rs`).
const IN_KEYRING: &str = "desktop/identity-keyring";

/// Whether the app's key is in the keyring, read while Kuvo's folder is there to say so.
pub(super) fn in_keyring(places: &Places) -> bool {
    places.home.join(IN_KEYRING).exists()
}

/// The app's key and the app itself, once Kuvo's folder is kept or erased.
pub(super) fn remove(places: &Places, in_keyring: bool, report: &mut Report) {
    let Some(app) = places.app.as_ref().filter(|app| app.installed()) else { return };
    let _changing = match app.lock(SETTING_UP) {
        Ok(Some(lock)) => lock,
        Ok(None) => return report.problems.push("The app stays: Kuvo is being installed.".into()),
        Err(error) => return report.problems.push(format!("The app stays: {error}")),
    };
    // (Asked of the app itself, which put it there: a desktop seldom has a tool for it.)
    if in_keyring {
        match app.opens().map(|program| forget_key(&program, places)) {
            Some(Ok(())) => report.signed_out.push("This computer’s app key".into()),
            Some(Err(error)) => report.problems.push(format!("The app’s key in the keyring stays: {error}")),
            None => report.problems.push("The app’s key in the keyring stays.".into()),
        }
    }
    let problems = app.remove(&Entries::new(&places.account, None));
    if problems.is_empty() {
        report.removed.push(app.folder().to_owned());
    }
    report.problems.extend(problems);
}

fn forget_key(program: &Path, places: &Places) -> io::Result<()> {
    let mut asked = Command::new(program);
    asked.arg("--forget-key").env("HOME", &places.account).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // (The box started with the computer, not in the person's desktop session.)
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none()
        && let Some(user) = kuvo_os::platform::effective_user_id()
    {
        asked.env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path=/run/user/{user}/bus"));
    }
    match super::run_for_a_while(asked)? {
        0 => Ok(()),
        _ => Err(io::Error::other("the keyring didn’t let it go")),
    }
}

impl Places {
    /// Waits until a removal its worker was given has ended, for at most `limit`: its folder kept, or
    /// gone with all in it, and the app taken away.
    pub fn wait_ended(&self, choice: Choice, limit: Duration) -> io::Result<()> {
        let until = Instant::now() + limit;
        let mark = self.home.join(super::WORKING);
        // (Held by the worker from before it changes anything until it's done. It's kept open, as
        // All Data erases the folder it's in.)
        let mut held: Option<File> = None;
        let mut idle = 0;
        loop {
            if held.is_none() {
                held = File::open(&mark).ok();
            }
            let working = held.as_ref().is_some_and(|file| matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock)));
            if !working && let Some(file) = &held {
                let _ = file.unlock();
            }
            let done = match choice {
                Choice::Keep => super::noted_kept(&self.home) && ![super::JOB, super::ASKED].iter().any(|mark| self.home.join(mark).exists()),
                Choice::All => self.only_the_app()? && !self.unfinished()?,
            };
            if let Some(problem) = super::failed(&self.home) {
                return Err(io::Error::other(problem));
            }
            if done && !working {
                return Ok(());
            }
            // (A worker that was killed says nothing more.)
            idle = if working { 0 } else { idle + 1 };
            if Instant::now() >= until || idle > 200 {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "Kuvo hasn’t finished removing itself. Run this again to go on with it."));
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    /// Closes the app before it's removed, where the removal was asked from outside it.
    pub fn close_app(&self) -> io::Result<()> {
        match &self.app {
            Some(app) if !app.close(CLOSING)? => Err(io::Error::other("Kuvo is still open. Close it, then try again.")),
            _ => Ok(()),
        }
    }

    /// An app that was open as it was removed says so until it's closed. It's given a while, then
    /// ended; and with All Data, what it wrote meanwhile goes.
    pub fn after_the_app(&self, choice: Choice) -> io::Result<()> {
        let Some(app) = self.app.as_ref().filter(|app| !app.installed()) else { return Ok(()) };
        if !app.wait_closed(READ)? {
            app.close(CLOSING)?;
        }
        // (Installed again meanwhile: it's that one's.)
        if choice == Choice::All && !app.installed() && only_the_apps(&self.home)? {
            remove_any(&self.home)?;
        }
        Ok(())
    }

    /// Removes the app where there's no Kuvo behind it, with its own settings.
    pub fn remove_app_alone(&self) -> io::Result<Report> {
        if !self.only_the_app()? {
            return Err(io::Error::other("Kuvo is set up on this computer: it’s removed with it."));
        }
        let mut report = Report { choice: Some(Choice::All), ..Report::default() };
        let keyring = in_keyring(self);
        remove(self, keyring, &mut report);
        if let Some(app) = &self.app {
            app.finish_removal()?;
        }
        for path in self.beside().into_iter().chain([self.receipts()]).chain(self.only_the_app()?.then(|| self.home.clone())) {
            match remove_any(&path) {
                Ok(true) => report.removed.push(path),
                Ok(false) => {}
                Err(error) => report.problems.push(format!("{} stays: {error}", path.display())),
            }
        }
        Ok(report)
    }
}
