//! The app as it runs: which of its programs are open, and closing them.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use crate::{App, PROGRAM, VERSIONS};

impl App {
    /// The app's programs that run now, each by its number and its program's path. (The box's own
    /// programs in a version's folder aren't the app.)
    pub fn running(&self) -> Vec<(u32, PathBuf)> {
        #[cfg(target_os = "macos")]
        if self.mac {
            return self.mac_running();
        }
        // (By the folder it's in, which is there also once the app isn't.)
        let folder = match (self.folder.parent().map(Path::canonicalize), self.folder.file_name()) {
            (Some(Ok(parent)), Some(name)) => parent.join(name),
            _ => self.folder.clone(),
        };
        let mut running = Vec::new();
        for entry in fs::read_dir("/proc").into_iter().flatten().flatten() {
            let Some(id) = entry.file_name().to_str().and_then(|name| name.parse().ok()) else { continue };
            if let Some(program) = program_of(id).filter(|program| is_the_app(&folder, program)) {
                running.push((id, program));
            }
        }
        running
    }

    /// The versions that are open, by their folders' names.
    pub(crate) fn open_versions(&self) -> Vec<std::ffi::OsString> {
        let versions = self.versions().canonicalize().unwrap_or_else(|_| self.versions());
        #[cfg(target_os = "macos")]
        let running = if self.mac { self.mac_running_anywhere() } else { self.running() };
        #[cfg(not(target_os = "macos"))]
        let running = self.running();
        running.iter().filter_map(|(_, program)| Some(program.strip_prefix(&versions).or_else(|_| program.strip_prefix(self.versions())).ok()?.components().next()?.as_os_str().to_owned())).collect()
    }

    pub fn is_open(&self) -> bool {
        !self.running().is_empty()
    }

    /// Asks the app to end where it's open, and waits until it has, for at most `limit`; whether it
    /// has. Agents' work is the box's and goes on.
    pub fn close(&self, limit: Duration) -> io::Result<bool> {
        for (id, program) in self.running() {
            // (Still that program: its number may be another's by now.)
            if let (Ok(number), Some(now)) = (i32::try_from(id), program_of(id))
                && now == program
            {
                // SAFETY: a plain call, with the number of a process this account runs.
                unsafe { libc::kill(number, libc::SIGTERM) };
            }
        }
        self.wait_closed(limit)
    }

    /// Waits until the app isn't open, for at most `limit`; whether it isn't.
    pub fn wait_closed(&self, limit: Duration) -> io::Result<bool> {
        let until = Instant::now() + limit;
        while self.is_open() {
            if Instant::now() >= until {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(true)
    }
}

/// The program process `id` runs. (The system adds that it was deleted, where it was.)
fn program_of(id: u32) -> Option<PathBuf> {
    let program = fs::read_link(format!("/proc/{id}/exe")).ok()?;
    let text = program.to_str()?;
    Some(text.strip_suffix(" (deleted)").unwrap_or(text).into())
}

/// COMPAT(2027-03-11): Whether `program` is the app in `folder`: a version's, or the one from before versions.
/// Goes when all supported peers, clients and rollback releases use the replacement.
fn is_the_app(folder: &Path, program: &Path) -> bool {
    let Ok(inside) = program.strip_prefix(folder) else { return false };
    inside == Path::new(PROGRAM) || inside.strip_prefix(VERSIONS).is_ok_and(|version| version.components().count() == 2 && version.ends_with(PROGRAM))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_apps_own_program_is_the_app() {
        let folder = Path::new("/home/sam/.local/share/kuvo");
        for ours in ["kuvo", "versions/v_0.8.0/kuvo", "versions/v_0.8.0.old/kuvo"] {
            assert!(is_the_app(folder, &folder.join(ours)), "{ours}");
        }
        for not in ["versions/v_0.8.0/box-release/kuvo-install-bin", "versions/v_0.8.0/box-release/kuvo", "../kuvo"] {
            assert!(!is_the_app(folder, &folder.join(not)), "{not}");
        }
        assert!(!is_the_app(folder, Path::new("/usr/bin/kuvo")));
    }
}
