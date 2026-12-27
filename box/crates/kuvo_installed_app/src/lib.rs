//! Kuvo's app as it's installed on Windows and Linux, in one place for everything that touches it:
//! what installs it, the launcher, the app itself, and the box, which takes it away with Remove Kuvo
//! (and switches its version with its updates). The layout is the same on both
//! (`docs/architecture/windows-app.md`, `docs/architecture/linux-app.md`):
//!
//! ```text
//! %LOCALAPPDATA%\Programs\Kuvo\     ~/.local/share/kuvo/
//!     Kuvo.exe                          kuvo                the launcher: the one path the system knows
//!     current                           current             the version it opens: one line, `v_0.8.0`
//!     previous                          previous            the one before it, while a new one proves itself
//!     versions\v_0.8.0\                 versions/v_0.8.0/   a version, whole: the app, box-release
//! ```
//!
//! A version is whole or not there: it's put there under another name and renamed. Switching is one
//! rename, of `current`. Nothing the system knows names a version, so a switch changes nothing there.
//!
//! A Mac's app (`mac`) keeps the same folder in Kuvo's home, and its bundle where the person put it: the
//! version that's chosen is swapped in there while the app is closed.

// (Only a Mac's part of it prints so far.)
#[cfg_attr(not(target_os = "macos"), allow(unused_imports))]
#[macro_use]
extern crate kuvo_log;

use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub mod coming_back;
pub mod links;
pub mod openings;
pub mod registry;
pub mod releases;
pub mod version;
pub mod versions;

#[cfg(windows)]
pub mod console;
#[cfg(windows)]
pub mod credentials;
#[cfg(windows)]
pub mod entry;
#[cfg(unix)]
pub mod linux;
#[cfg(windows)]
mod known;
#[cfg(target_os = "macos")]
pub mod mac;
#[cfg(windows)]
mod lock;
#[cfg(windows)]
pub mod processes;
#[cfg(windows)]
pub mod removal;
#[cfg(windows)]
pub mod shortcut;

#[cfg(unix)]
pub use linux::Lock;
#[cfg(windows)]
pub use lock::Lock;

/// What the system calls the app by: its notifications, its taskbar button and its menu entry are
/// one app's because each says this.
pub const APP_ID: &str = "run.kuvo.code";
/// The app's name, as people read it.
pub const NAME: &str = "Kuvo";
/// The launcher, in the app's folder.
pub const LAUNCHER: &str = if cfg!(windows) { "Kuvo.exe" } else { "kuvo" };
/// The app's own program, in a version's folder.
pub const PROGRAM: &str = if cfg!(windows) { "kuvo.exe" } else { "kuvo" };
/// How a program is asked what version it is: it loads what it needs, says so, and ends.
pub const ASKED: &str = "--app-version";

const VERSIONS: &str = "versions";
const CURRENT: &str = "current";
const PREVIOUS: &str = "previous";

/// The folder the app is installed in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    folder: PathBuf,
    /// A Mac's: its versions are put where its bundle is (`mac`).
    mac: bool,
    #[cfg(target_os = "macos")]
    fixture: bool,
}

impl App {
    /// The app in `folder` (there or not).
    pub fn at(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
            mac: false,
            #[cfg(target_os = "macos")]
            fixture: false,
        }
    }

    /// The app in an account's local app data (`%LOCALAPPDATA%\Programs\Kuvo`).
    pub fn in_local_data(local: &Path) -> Self {
        Self::at(local.join("Programs").join(NAME))
    }

    /// The app in an account's home folder on Linux (`~/.local/share/kuvo`).
    #[cfg(unix)]
    pub fn in_home(home: &Path) -> Self {
        Self::at(home.join(".local/share/kuvo"))
    }

    /// The app of the account this runs as, where Windows says its local app data is.
    #[cfg(windows)]
    pub fn of_this_account() -> io::Result<Self> {
        known::local_data().map(|local| Self::in_local_data(&local))
    }

    /// The installed app `program` belongs to: a version's program
    /// (`<folder>\versions\v_…\kuvo.exe`) with the launcher where it would be. None for a copy
    /// run from anywhere else.
    pub fn around(program: &Path) -> Option<Self> {
        let versions = program.parent()?.parent()?;
        let folder = versions.parent()?;
        let app = Self::at(folder);
        (versions.file_name()?.eq_ignore_ascii_case(VERSIONS) && app.launcher().is_file()).then_some(app)
    }

    /// Whether it's a Mac's: one bundle where the person put it (`mac`).
    pub fn is_mac(&self) -> bool {
        self.mac
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn launcher(&self) -> PathBuf {
        self.folder.join(LAUNCHER)
    }

    pub fn versions(&self) -> PathBuf {
        self.folder.join(VERSIONS)
    }

    /// A version's folder, named after it.
    pub fn version_folder(&self, version: &str) -> PathBuf {
        self.versions().join(folder_name(version))
    }

    /// A version's program, where it's there.
    pub fn program(&self, version: &str) -> Option<PathBuf> {
        #[cfg(target_os = "macos")]
        if self.mac {
            return self.mac_program(version);
        }
        Some(self.version_folder(version).join(PROGRAM)).filter(|program| program.is_file())
    }

    /// The version the launcher opens, as `current` says; none where nothing readable does.
    pub fn current(&self) -> Option<String> {
        self.selected(CURRENT)
    }

    /// The version before it, kept while a new one proves itself. (The same one is none: a switch, or
    /// going back, was cut short between its two steps.)
    pub fn previous(&self) -> Option<String> {
        self.selected(PREVIOUS).filter(|previous| self.current().as_ref() != Some(previous))
    }

    /// Whether a version before it is named, also one that says nothing ([`Self::previous`]).
    pub fn names_previous(&self) -> bool {
        self.folder.join(PREVIOUS).exists()
    }

    fn selected(&self, name: &str) -> Option<String> {
        let text = fs::read_to_string(self.folder.join(name)).ok()?;
        let version = text.trim().strip_prefix("v_")?;
        version::valid(version).then(|| version.to_owned())
    }

    /// What the launcher opens: the current version's program, or the previous one's where the
    /// current one isn't whole.
    pub fn opens(&self) -> Option<PathBuf> {
        self.openable().next()
    }

    /// The programs the launcher tries, in their order: the current version's, then the previous
    /// one's. The previous one's is first where the current one crashes.
    pub fn openable(&self) -> impl Iterator<Item = PathBuf> {
        let mut versions = [self.current(), self.previous()];
        if self.crashes() {
            versions.reverse();
        }
        versions.into_iter().flatten().filter_map(|version| self.program(&version))
    }

    /// Makes `version` the one the launcher opens, in one step. `previous`: kept as the one to go
    /// back to.
    pub fn select(&self, version: &str, previous: Option<&str>) -> io::Result<()> {
        if self.program(version).is_none() {
            return Err(io::Error::new(io::ErrorKind::NotFound, format!("Kuvo {version} isn’t in its folder")));
        }
        // (What's gone back to is named first, and for as long as it's needed.)
        if let Some(previous) = previous {
            self.write_selected(PREVIOUS, previous)?;
        }
        self.write_selected(CURRENT, version)?;
        if previous.is_some() {
            return Ok(());
        }
        match fs::remove_file(self.folder.join(PREVIOUS)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    fn write_selected(&self, name: &str, version: &str) -> io::Result<()> {
        use std::io::Write as _;
        let new = self.folder.join(format!("{name}.new"));
        let mut file = fs::File::create(&new)?;
        writeln!(file, "{}", folder_name(version))?;
        file.sync_all()?;
        drop(file);
        versions::patiently(|| fs::rename(&new, self.folder.join(name)))?;
        #[cfg(unix)]
        fs::File::open(&self.folder)?.sync_all()?;
        Ok(())
    }
}

fn folder_name(version: &str) -> String {
    format!("v_{version}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> (tempfile::TempDir, App) {
        let folder = tempfile::tempdir().unwrap();
        let app = App::in_local_data(folder.path());
        for version in ["0.8.0", "0.8.1"] {
            fs::create_dir_all(app.version_folder(version)).unwrap();
            fs::write(app.version_folder(version).join(PROGRAM), version).unwrap();
        }
        fs::write(app.launcher(), "launcher").unwrap();
        (folder, app)
    }

    #[test]
    fn the_launcher_opens_the_version_switched_to_and_goes_back_to_the_one_before_where_its_broken() {
        let (_folder, app) = app();
        assert_eq!(app.opens(), None, "nothing is selected yet");
        app.select("0.8.0", None).unwrap();
        assert_eq!(app.opens(), app.program("0.8.0"));
        app.select("0.8.1", Some("0.8.0")).unwrap();
        assert_eq!(app.opens(), app.program("0.8.1"));
        fs::remove_file(app.version_folder("0.8.1").join(PROGRAM)).unwrap();
        assert_eq!(app.opens(), app.version_folder("0.8.0").join(PROGRAM).into());
        // (A version that isn't there is never switched to.)
        assert!(app.select("0.8.2", None).is_err());
        assert_eq!(app.current().as_deref(), Some("0.8.1"));
    }

    /// Nothing decides it but the notes in the app's own folder: there's a window also where nothing else of
    /// Kuvo's runs.
    #[test]
    fn the_launcher_opens_the_version_before_where_the_current_one_crashes() {
        let (_folder, app) = app();
        app.select("0.8.1", Some("0.8.0")).unwrap();
        // (No process has these.)
        let (gone, also) = (u32::MAX / 2 - 1, u32::MAX / 2 - 5);
        #[cfg(unix)]
        let runs = std::process::id();
        // (Windows counts only what runs from the app's folder: a console there, until its input ends.)
        #[cfg(windows)]
        let mut console = {
            use std::process::{Command, Stdio};
            let program = app.program("0.8.1").unwrap();
            fs::copy(Path::new(&std::env::var_os("SystemRoot").unwrap()).join(r"System32\cmd.exe"), &program).unwrap();
            Command::new(program).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap()
        };
        #[cfg(windows)]
        let runs = console.id();
        fs::write(app.openings_file(), format!("began 0.8.1 {gone} 5\nbegan 0.8.1 {runs} 5\nbegan 0.8.0 {also} 5\n")).unwrap();
        assert_eq!(app.opens(), app.program("0.8.1"), "once isn't enough");
        #[cfg(windows)]
        {
            drop(console.stdin.take());
            console.wait().unwrap();
            assert_eq!(app.opens(), app.program("0.8.0"), "it ended too, without a word");
        }
        fs::write(app.openings_file(), format!("began 0.8.1 {gone} 5\nbegan 0.8.1 {also} 5\nended {also}\n")).unwrap();
        assert_eq!(app.opens(), app.program("0.8.1"), "it was closed");
        fs::write(app.openings_file(), format!("began 0.8.1 {gone} 5\nbegan 0.8.1 {also} 5\n")).unwrap();
        assert_eq!(app.opens(), app.program("0.8.0"));
        app.note_open("0.8.1", also).unwrap();
        assert_eq!(app.opens(), app.program("0.8.1"), "it did open");
    }

    #[test]
    fn a_selector_never_leads_out_of_the_apps_folder() {
        let (_folder, app) = app();
        for text in ["", "v_", "v_..", r"v_0.8.0\..\..\evil", "v_0.8.0/../x", "0.8.0"] {
            fs::write(app.folder().join(CURRENT), text).unwrap();
            assert_eq!(app.current(), None, "{text}");
        }
    }

    #[test]
    fn only_a_versions_program_under_a_launcher_is_the_installed_app() {
        let (folder, app) = app();
        assert_eq!(App::around(&app.program("0.8.0").unwrap()), Some(app.clone()));
        assert_eq!(App::around(&folder.path().join("build").join(PROGRAM)), None);
        fs::remove_file(app.launcher()).unwrap();
        assert_eq!(App::around(&app.program("0.8.0").unwrap()), None);
    }
}
