//! Kuvo in Settings › Apps › Installed apps: your account's own uninstall entry.

use std::{io, path::PathBuf};

use crate::{APP_ID, App, NAME, registry};

const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";

fn key() -> String {
    format!(r"{UNINSTALL}\{APP_ID}")
}

/// What Installed apps says of the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub folder: PathBuf,
    pub version: String,
    /// What it takes on the disk, in KB, as Windows keeps it.
    pub kilobytes: u32,
    /// The day it was installed: `20261207`.
    pub day: String,
}

impl Entry {
    /// The Kuvo in Installed apps; none where there's none.
    pub fn read() -> Option<Self> {
        let key = key();
        Some(Self {
            folder: registry::get(&key, "InstallLocation")?.into(),
            version: registry::get(&key, "DisplayVersion").unwrap_or_default(),
            kilobytes: registry::get_number(&key, "EstimatedSize").unwrap_or_default(),
            day: registry::get(&key, "InstallDate").unwrap_or_default(),
        })
    }

    pub fn write(&self) -> io::Result<()> {
        let key = key();
        let launcher = App::at(&self.folder).launcher();
        let launcher = launcher.display();
        for (name, value) in [
            ("DisplayName", NAME.to_owned()),
            ("DisplayVersion", self.version.clone()),
            ("Publisher", NAME.to_owned()),
            ("DisplayIcon", format!("{launcher},0")),
            ("InstallLocation", self.folder.display().to_string()),
            ("InstallDate", self.day.clone()),
            ("URLInfoAbout", "https://kuvo.run".to_owned()),
            ("UninstallString", format!("\"{launcher}\" --uninstall")),
            ("QuietUninstallString", format!("\"{launcher}\" --uninstall --quiet")),
        ] {
            registry::set(&key, name, &value)?;
        }
        registry::set_number(&key, "EstimatedSize", self.kilobytes)?;
        // (Uninstall is all it offers: there's nothing to change, and running the setup again repairs.)
        registry::set_number(&key, "NoModify", 1)?;
        registry::set_number(&key, "NoRepair", 1)
    }

    /// Whether it's `app`'s: the same folder, as Windows compares them.
    pub fn is_of(&self, app: &App) -> bool {
        self.folder.as_os_str().eq_ignore_ascii_case(app.folder().as_os_str())
    }
}

/// Has Installed apps say the version `app` opens now, and what it takes; another folder's is left.
pub fn say_version(app: &App) -> io::Result<()> {
    let (Some(mut entry), Some(version)) = (Entry::read().filter(|entry| entry.is_of(app)), app.current()) else { return Ok(()) };
    if entry.version == version {
        return Ok(());
    }
    let (mut folders, mut bytes) = (vec![app.version_folder(&version)], 0);
    while let Some(folder) = folders.pop() {
        for inside in std::fs::read_dir(folder)? {
            let inside = inside?;
            if inside.file_type()?.is_dir() { folders.push(inside.path()) } else { bytes += inside.metadata()?.len() }
        }
    }
    entry.kilobytes = u32::try_from(bytes.div_ceil(1024)).unwrap_or(u32::MAX);
    entry.version = version;
    entry.write()
}

/// Takes Kuvo out of Installed apps.
pub fn delete() -> io::Result<()> {
    registry::delete_tree(&key())
}

/// Takes `app`'s entry out; another folder's stays.
pub fn remove(app: &App) -> io::Result<()> {
    if Entry::read().is_some_and(|entry| entry.is_of(app)) { delete() } else { Ok(()) }
}
