//! The app of a Mac, as Kuvo is removed there: the copy that said it opens there goes to the Trash as
//! the very last step, once all else went. One that can't be moved stays, and that's said.

use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use kuvo_installed_app::{APP_ID, App, linux::lock_at, mac::{Info, Running, translocated}};
use kuvo_os::platform::Platform;

use super::{CLOSING, Changing, Choice, Places, READ, Report, only_the_apps, remove_any};

/// The app and what of it runs, read while Kuvo's folder still says where it is.
#[derive(Clone, Debug)]
pub struct MacApp {
    pub bundle: PathBuf,
    running: Vec<Running>,
}

impl MacApp {
    pub(super) fn of(home: &Path, platform: Platform) -> Option<Self> {
        let app = (platform == Platform::Mac).then(|| App::mac(home.join("app")))?;
        // (Moved while it's open, it's where its program runs from.)
        let open = || app.still_open(APP_ID).map(|(_, bundle)| bundle);
        let bundle = app.bundle().filter(|bundle| Info::of(bundle).is_some()).or_else(open)?;
        let elsewhere = !bundle.starts_with(home) && !bundle.components().any(|part| part.as_os_str() == ".Trash");
        elsewhere.then(|| Self { bundle, running: app.running_now() })
    }

    fn there(&self) -> bool {
        Info::of(&self.bundle).is_some()
    }

    /// Where it's dragged from, as Finder calls that folder.
    fn from(&self, account: &Path) -> String {
        match self.bundle.parent() {
            // (Opened from a download, macOS runs it from a place of its own.)
            _ if translocated(&self.bundle) => String::new(),
            Some(folder) if folder == Path::new("/Applications") => " from Applications".into(),
            Some(folder) if folder == account.join("Applications") => " from your Applications folder".into(),
            folder => format!(" from {}", folder.unwrap_or(&self.bundle).display()),
        }
    }
}

/// Moves the app to the Trash, where nothing else is left to do.
pub(super) fn to_the_trash(places: &Places, report: &mut Report) {
    let Some(app) = places.mac_app.as_ref().filter(|app| app.there()) else { return };
    let (bundle, from) = (&app.bundle, app.from(&places.account));
    if !report.problems.is_empty() {
        report.problems.push(format!("The app stays too: drag it to the Trash{from} to finish."));
        return;
    }
    let moved = if places.real { kuvo_os::trash::move_entry(&places.home, bundle) } else { into(&places.account.join(".Trash"), bundle) };
    match moved {
        Ok(()) => report.removed.push(bundle.clone()),
        Err(error) => {
            eprintln!("Removing Kuvo: {} stays: {error}", bundle.display());
            report.problems.push(format!("The app couldn’t be moved to the Trash: drag it there{from} to finish."));
        }
    }
}

/// Held while Kuvo is installed, removed or stopped on a Mac: one at a time, whoever asks. None where
/// another has it still after `limit`. (Beside Kuvo's folder, which a removal takes away; there only
/// meanwhile.)
pub fn changing_on_a_mac(home: &Path, limit: Duration) -> io::Result<Option<Changing>> {
    let name = home.file_name().ok_or(io::ErrorKind::InvalidInput)?.to_string_lossy();
    Ok(lock_at(home.with_file_name(format!("{name}-changing")), limit)?.map(|lock| Changing { _lock: Some(lock) }))
}

/// (A scratch account's Trash: the system's own is always the person's.)
fn into(trash: &Path, bundle: &Path) -> io::Result<()> {
    std::fs::create_dir_all(trash)?;
    std::fs::rename(bundle, trash.join(bundle.file_name().ok_or(io::ErrorKind::InvalidInput)?))
}

impl Places {
    /// Starts this Mac's Kuvo again where its removal couldn't go on. Its rescue job may be gone already
    /// and its login job have done its work: nothing else would.
    pub fn start_again(&self) -> io::Result<()> {
        let agent = kuvo_keeper::mac_helper::LaunchAgent::for_account(&self.account, self.real)
            .ok_or_else(|| io::Error::other("Kuvo has no login job here."))?;
        let id = self.mac_app.as_ref().and_then(|app| Info::of(&app.bundle)).map(|app| app.id);
        let started = agent.start_again(&kuvo_store::home::Home::new(self.home.clone())?, id.as_deref().unwrap_or(APP_ID))?;
        eprintln!("Removing Kuvo: it didn’t go on, so {}", started.message());
        Ok(())
    }

    /// An app that was open as it was removed says so until it's closed. It's given a while, then
    /// ended; and with All Data, what it wrote meanwhile goes.
    pub fn after_the_mac_app(&self, choice: Choice) -> io::Result<()> {
        let Some(app) = &self.mac_app else { return Ok(()) };
        // (One that stayed is the person's to close, and one put there again is in use.)
        let again = || app.there() || App::mac(self.home.join("app")).bundle().is_some_and(|bundle| bundle != app.bundle);
        if again() {
            return Ok(());
        }
        let gone = |limit: Duration| {
            let until = std::time::Instant::now() + limit;
            while app.running.iter().any(Running::still) {
                if std::time::Instant::now() >= until {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            true
        };
        if !gone(READ) {
            if again() {
                return Ok(());
            }
            app.running.iter().for_each(Running::end);
            gone(CLOSING);
        }
        let Some(_changing) = changing_on_a_mac(&self.home, Duration::ZERO)? else { return Ok(()) };
        if again() {
            return Ok(());
        }
        if choice == Choice::All && only_the_apps(&self.home)? {
            remove_any(&self.home)?;
            for folder in self.mac_folders() {
                remove_any(&folder)?;
            }
        }
        Ok(())
    }
}
