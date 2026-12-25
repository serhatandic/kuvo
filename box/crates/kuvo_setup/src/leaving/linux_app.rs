//! The app on Linux, which goes with Kuvo as it does on Windows: its folder, its menu entry with its
//! links, its `kuvo` command, and the key it keeps in the keyring.

use std::{
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use kuvo_installed_app::linux::{Entries, Lock};
use kuvo_store::files;

use super::{CLOSING, Choice, KEPT, Places, READ, Report, detached, only_the_apps, remove_any};
use crate::storage::Files;

/// How long an install that's running has to finish before anything is removed.
const SETTING_UP: Duration = Duration::from_secs(300);
/// How long what a removal noted beside Kuvo's folder is there to be read.
const NOTED: Duration = Duration::from_secs(30);

/// In the receipts, what an All Data couldn't take away, for who waits to hear.
const LEFT: &str = "removal-left.json";

/// In the app's own folder, what says its key is in the keyring (`gpui/kuvo/src/keeper.rs`).
const IN_KEYRING: &str = "desktop/identity-keyring";

/// Whether the app's key is in the keyring, read while Kuvo's folder is there to say so (or is set aside
/// and not all deleted).
pub(super) fn in_keyring(places: &Places) -> bool {
    let aside = detached(&places.receipts()).unwrap_or_default();
    aside.iter().chain([&places.home]).any(|folder| folder.join(IN_KEYRING).exists())
}

/// Held while a removal is carried out: no install puts the app back meanwhile, nor does another removal
/// get in its way.
pub struct Changing {
    pub(super) _lock: Option<Lock>,
}

/// (The app, which could have forgotten it later, goes all the same: a keyring may stay locked for good.)
const DELETE_KEY: &str = "Delete “Kuvo device identity” in your desktop’s passwords app.";

/// The app's key and the app itself, once Kuvo's folder is kept or erased ([`Changing`] held).
pub(super) fn remove(places: &Places, in_keyring: bool, report: &mut Report) {
    let Some(app) = places.app.as_ref().filter(|app| app.installed()) else { return };
    // (Asked of the app itself, which put it there: a desktop seldom has a tool for it.)
    if in_keyring {
        match app.opens().map(|program| forget_key(&program, places)) {
            Some(Ok(())) => report.signed_out.push("This computer’s app key".into()),
            Some(Err(error)) => report.problems.push(format!("The app’s key in the keyring stays: {error}. {DELETE_KEY}")),
            None => report.problems.push(format!("The app’s key in the keyring stays. {DELETE_KEY}")),
        }
    }
    let problems = app.remove(&Entries::new(&places.account, None));
    if problems.is_empty() {
        report.removed.push(app.folder().to_owned());
    }
    report.problems.extend(problems);
}

/// Notes what this removal couldn't do, where who waits for it reads that.
pub(super) fn note_left(places: &Places, report: &Report) {
    let told = places.app.is_some();
    #[cfg(target_os = "macos")]
    let told = told || places.mac_app.is_some();
    if !told || report.problems.is_empty() {
        return;
    }
    let noted = match report.choice {
        Some(Choice::Keep) => Files::new(places.home.clone()).write(KEPT, report).map_err(io::Error::other),
        _ => files::create_private_dirs(&places.receipts()).and_then(|()| Files::new(places.receipts()).write(LEFT, report).map_err(io::Error::other)),
    };
    if let Err(error) = noted {
        eprintln!("Removing Kuvo: what’s left couldn’t be noted: {error}");
    }
}

fn forget_key(program: &Path, places: &Places) -> io::Result<()> {
    // (Its name has the home folder as the app had it, which may be through a link.)
    let home = std::env::var_os("HOME").map(PathBuf::from).filter(|home| home.canonicalize().is_ok_and(|home| home == places.account)).unwrap_or_else(|| places.account.clone());
    let mut asked = Command::new(program);
    asked.arg("--forget-key").env("HOME", home).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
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
    /// Waits for an install that's under way, then holds off any other, and any other removal.
    pub fn changing(&self) -> io::Result<Changing> {
        match self.lock(SETTING_UP)? {
            Some(changing) => Ok(changing),
            None => Err(io::Error::new(io::ErrorKind::WouldBlock, "Kuvo is being installed or removed here already. Wait until that’s done, then try again.")),
        }
    }

    /// None where something else holds it still after `limit`.
    fn lock(&self, limit: Duration) -> io::Result<Option<Changing>> {
        #[cfg(target_os = "macos")]
        if self.platform == kuvo_os::platform::Platform::Mac {
            return super::changing_on_a_mac(&self.home, limit);
        }
        let Some(app) = &self.app else { return Ok(Some(Changing { _lock: None })) };
        match app.lock(limit) {
            Ok(lock) => Ok(lock.map(|lock| Changing { _lock: Some(lock) })),
            // (Where this account can't write in the app's place, there's no app and no install makes one.)
            Err(error) if matches!(error.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem) && !app.installed() => Ok(Some(Changing { _lock: None })),
            Err(error) => Err(error),
        }
    }

    /// Waits until a removal its worker was given has ended, for at most `limit`: its folder kept, or
    /// gone with all in it, and the app taken away. What it couldn't take away comes back, in words.
    pub fn wait_ended(&self, choice: Choice, limit: Duration) -> io::Result<Vec<String>> {
        let until = Instant::now() + limit;
        let mut idle = 0;
        loop {
            // (Its worker holds this from before it changes anything until the app has gone too.)
            let working = self.lock(Duration::ZERO)?.is_none();
            let done = match choice {
                Choice::Keep => super::noted_kept(&self.home) && ![super::JOB, super::ASKED].iter().any(|mark| self.home.join(mark).exists()),
                Choice::All => self.only_the_app()? && !self.unfinished()?,
            };
            if let Some(problem) = super::failed(&self.home) {
                return Err(io::Error::other(problem));
            }
            if done && !working {
                return Ok(self.take_left(choice));
            }
            // (A worker that was killed says nothing more.)
            idle = if working { 0 } else { idle + 1 };
            if Instant::now() >= until || idle > 200 {
                return Err(io::Error::new(io::ErrorKind::TimedOut, if cfg!(target_os = "macos") { "Kuvo hasn’t finished removing itself. Look again later." } else { "Kuvo hasn’t finished removing itself. Run this again to go on with it." }));
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    /// What the removal that ended couldn't do, as it noted that; the note beside Kuvo's folder goes.
    fn take_left(&self, choice: Choice) -> Vec<String> {
        let left = self.left(choice);
        if choice == Choice::All && left.is_some() {
            let _ = files::remove_file_synced(&self.receipts().join(LEFT));
            // (Only where nothing else is in it.)
            let _ = std::fs::remove_dir(self.receipts());
        }
        left.unwrap_or_default()
    }

    /// What it noted that it couldn't do; none where it noted nothing.
    fn left(&self, choice: Choice) -> Option<Vec<String>> {
        let (folder, name) = match choice {
            Choice::Keep => (self.home.clone(), KEPT),
            Choice::All => (self.receipts(), LEFT),
        };
        let report: Option<Report> = Files::new(folder).read(name).ok().flatten();
        report.map(|report| report.problems).filter(|problems| !problems.is_empty())
    }

    /// Takes away what was noted beside Kuvo's folder, once there was time to read it: asked from the
    /// app or another computer, no one does.
    pub fn forget_noted(&self) {
        let notes = [LEFT, super::FAILED_BESIDE].map(|name| self.receipts().join(name));
        let until = Instant::now() + NOTED;
        while notes.iter().any(|note| note.exists()) {
            if Instant::now() >= until {
                for note in &notes {
                    let _ = files::remove_file_synced(note);
                }
                let _ = std::fs::remove_dir(self.receipts());
                return;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    /// Whether some of the app is left from a removal that was cut short.
    pub fn app_left(&self) -> bool {
        self.app.as_ref().is_some_and(|app| app.aside().exists())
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
        let Some(app) = &self.app else { return Ok(()) };
        // (Never one that's installed again meanwhile.)
        let removed = app.removed();
        if !removed.wait_closed(READ)? {
            removed.close(CLOSING)?;
        }
        let _changing = self.changing()?;
        if choice == Choice::All && !app.installed() && only_the_apps(&self.home)? {
            remove_any(&self.home)?;
        }
        Ok(())
    }

    /// Removes the app where there's no Kuvo behind it, with its own settings (which Keep keeps), and
    /// what's left of a removal that was cut short.
    pub fn remove_app_alone(&self, choice: Choice) -> io::Result<Report> {
        // (A removal that's at it already ends first.)
        let _changing = self.changing()?;
        if !self.only_the_app()? {
            return Err(io::Error::other("Kuvo is set up on this computer: it’s removed with it."));
        }
        let mut report = Report { choice: Some(choice), ..Report::default() };
        // (Its key goes only once the vault has, which an erase that was cut short didn't get to.)
        if self.unfinished()? {
            super::sign_out_vault(self, &super::vault_key_name(&self.home), &mut report);
        }
        let keyring = in_keyring(self);
        remove(self, keyring, &mut report);
        if let Some(app) = &self.app
            && let Err(error) = app.finish_removal()
        {
            report.problems.push(format!("{} stays: {error}", app.aside().display()));
        }
        let settings = (choice == Choice::All && self.only_the_app()?).then(|| self.home.clone());
        for path in self.beside().into_iter().chain([self.receipts()]).chain(settings) {
            match remove_any(&path) {
                Ok(true) => report.removed.push(path),
                Ok(false) => {}
                Err(error) => report.problems.push(format!("{} stays: {error}", path.display())),
            }
        }
        Ok(report)
    }
}
