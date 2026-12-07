//! The app taken off the computer, once what Kuvo kept is kept or erased (`kuvo_setup::leaving`
//! calls this, from a program that isn't in the app's folder).

use std::{
    fs, io,
    path::Path,
    time::{Duration, Instant},
};

use crate::{APP_ID, App, entry::{self, Entry}, links, processes, registry, shortcut};

/// How long a window that says Kuvo was removed has to be read and closed.
const READ: Duration = Duration::from_secs(120);

/// What Windows keeps of the app's notifications.
const KEYS: [&str; 2] = [r"Software\Classes\AppUserModelId", r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings"];

impl App {
    /// Whether anything of an installed app is here.
    pub fn installed(&self) -> bool {
        self.folder.is_dir() || Entry::read().is_some_and(|entry| entry.is_of(self))
    }

    /// Takes the app away: its links and its Start menu entry first, so nothing opens it any more;
    /// then, once its windows are closed, its folder, in one step, and its entry in Installed apps.
    /// Where its folder can't go yet, that entry still uninstalls it. What couldn't be done comes
    /// back in words; nothing outside the app's own things is touched.
    pub fn remove(&self) -> Vec<String> {
        let mut problems = Vec::new();
        let mut noted = |what: &str, done: io::Result<()>| {
            if let Err(error) = &done {
                problems.push(format!("{what}: {error}"));
            }
            done.is_ok()
        };
        noted("Its links stay", self.unregister_links());
        for key in KEYS {
            noted("Its notifications’ settings stay", registry::delete_tree(&format!(r"{key}\{APP_ID}")));
        }
        noted("Its Start menu entry stays", shortcut::remove().map(drop));
        // (A window saying it's done is closed by the person reading it; anything else is asked to.)
        noted("Kuvo’s window", self.wait_closed(READ).and_then(|closed| if closed || self.close(Duration::from_secs(20))? { Ok(()) } else { self.end() }));
        let aside = self.aside();
        if noted("Its folder stays", move_aside(&self.folder, &aside)) {
            noted("Its entry in Installed apps stays", entry::remove(self));
            noted("Some of its files stay", remove_folder(&aside));
        }
        problems
    }

    /// The app's folder once it's going; a setup takes what an earlier removal left of it.
    pub fn aside(&self) -> std::path::PathBuf {
        self.folder.with_extension("removed")
    }

    /// Its links, where what opens them is in the app's folder; another copy's stay.
    fn unregister_links(&self) -> io::Result<()> {
        let ours = links::registered().is_some_and(|command| links::program_of(&command).is_some_and(|program| processes::inside(program, &self.folder)));
        if ours { registry::delete_tree(links::KEY) } else { Ok(()) }
    }
}

/// Moves the app's folder out of the way, which Windows does once nothing in it is open: tried for a
/// while. (One that isn't there is out of the way.)
fn move_aside(folder: &Path, aside: &Path) -> io::Result<()> {
    remove_folder(aside)?;
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        match fs::rename(folder, aside) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound && !folder.exists() => return Ok(()),
            Err(error) if Instant::now() >= until => return Err(error),
            Err(_) => std::thread::sleep(Duration::from_millis(250)),
        }
    }
}

/// Deletes the app's folder whole. A file just closed may be held a moment longer (a virus scan):
/// tried again for a while.
pub fn remove_folder(folder: &Path) -> io::Result<()> {
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        match fs::remove_dir_all(folder) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound && !folder.exists() => return Ok(()),
            Err(error) if Instant::now() >= until => return Err(error),
            Err(_) => std::thread::sleep(Duration::from_millis(250)),
        }
    }
}
