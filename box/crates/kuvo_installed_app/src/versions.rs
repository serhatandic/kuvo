//! A version's folder put in its place and taken out of it, the same for a setup, an install command
//! and an update. A version under its own name, or set aside (`.old`), is always whole; one that's
//! half there is under another name.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use crate::{App, CURRENT, PREVIOUS};

/// The launcher, as a version carries it.
pub const CARRIED_LAUNCHER: &str = if cfg!(windows) { "launcher.exe" } else { "launcher" };
/// The app's picture, as a version carries it on Linux.
pub const PICTURE: &str = "kuvo.png";
/// The box's release, as a version carries it.
pub const RELEASE: &str = "box-release";

/// One that's being put there by a setup or an install command.
pub const NEW: &str = ".new";
/// One set aside while the same version is put in its place.
pub const OLD: &str = ".old";
/// One that's being taken away.
pub const GONE: &str = ".gone";

/// In the app's folder on Linux, what says it's Kuvo's.
pub(crate) const MARK: &str = ".kuvo-desktop-install";

/// A path under another name, while what's there is being put there or taken away.
pub fn beside(path: &Path, what: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(what);
    path.with_file_name(name)
}

/// A file that was just written or closed may be held a moment on Windows by a virus scan: asked for
/// again for a few seconds before it's a failure. Elsewhere nothing holds one.
pub fn patiently<T>(mut act: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        match act() {
            Err(error) if cfg!(windows) && (error.kind() == io::ErrorKind::PermissionDenied || error.raw_os_error() == Some(32)) && Instant::now() < until => std::thread::sleep(Duration::from_millis(200)),
            done => return done,
        }
    }
}

/// Deletes a folder whole; one that isn't there is deleted. On Windows a file just closed may be held
/// a moment longer: tried again for a while.
pub fn remove_folder(folder: &Path) -> io::Result<()> {
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        match fs::remove_dir_all(folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound && !folder.exists() => return Ok(()),
            Err(_) if cfg!(windows) && Instant::now() < until => std::thread::sleep(Duration::from_millis(250)),
            done => return done,
        }
    }
}

/// Takes a whole version away: out of its place in one step, then its files. Where that step can't be
/// done it's all still there.
pub fn discard(version: &Path) -> io::Result<()> {
    let gone = beside(version, GONE);
    remove_folder(&gone)?;
    match patiently(|| fs::rename(version, &gone)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound && !version.exists() => Ok(()),
        moved => moved.and_then(|()| remove_folder(&gone)),
    }
}

impl App {
    /// What's left by one that was killed (the power went): a version half there goes, and one set
    /// aside with nothing in its place goes back. So does what a removal left.
    pub fn finish_interrupted(&self) -> io::Result<()> {
        remove_folder(&self.aside())?;
        for file in [self.launcher(), self.folder.join(CURRENT), self.folder.join(PREVIOUS), self.folder.join(MARK)] {
            match fs::remove_file(beside(&file, NEW)) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
        for left in fs::read_dir(self.versions())? {
            let left = left?.path();
            let name = left.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if let Some(whole) = name.strip_suffix(OLD).map(|whole| left.with_file_name(whole)) {
                if whole.exists() { discard(&left)? } else { fs::rename(&left, whole)? }
            } else if name.ends_with(NEW) || name.ends_with(GONE) {
                remove_folder(&left)?;
            }
        }
        Ok(())
    }

    /// The launcher `carried` in the app's own folder, in one step; left alone where it's the same one.
    pub fn put_launcher(&self, carried: &Path) -> io::Result<()> {
        if fs::read(self.launcher()).ok() == Some(fs::read(carried)?) {
            return Ok(());
        }
        let new = beside(&self.launcher(), NEW);
        // (With its permissions: it's run.)
        fs::copy(carried, &new)?;
        fs::File::options().write(true).open(&new)?.sync_all()?;
        patiently(|| fs::rename(&new, self.launcher()))?;
        #[cfg(unix)]
        fs::File::open(&self.folder)?.sync_all()?;
        Ok(())
    }

    /// Takes the other versions away: what isn't the one that opens, nor the one to go back to, nor
    /// open now, nor one to `keep` (asked by its folder's name). Whether nothing is left that should
    /// go: one that's open or held goes another time.
    pub fn tidy_versions(&self, keep: impl Fn(&str) -> bool) -> bool {
        let open = self.open_versions();
        let keeps = [self.current(), self.previous()].map(|version| version.map(|version| self.version_folder(&version)));
        let mut tidy = true;
        for other in fs::read_dir(self.versions()).into_iter().flatten().flatten() {
            let name = other.file_name();
            if !keeps.contains(&Some(other.path())) && !keep(&name.to_string_lossy()) {
                tidy &= !open.contains(&name) && discard(&other.path()).is_ok();
            }
        }
        tidy
    }
}
