//! The app taken off the computer, once what Kuvo kept is kept or erased (`kuvo_setup::leaving`).

use std::{fs, io, path::PathBuf};

use super::Entries;
use crate::{App, versions::remove_folder};

impl App {
    /// Takes the app away: what opens it first, then its folder, out of its place in one step. An
    /// app that's open goes on until it's closed. What couldn't be done comes back in words; nothing
    /// that isn't the app's own is touched. `entries`: where they are if it didn't note that.
    pub fn remove(&self, entries: &Entries) -> Vec<String> {
        if !self.installed() {
            return Vec::new();
        }
        let entries = self.entries_noted(entries);
        let mut problems = entries.remove(self);
        entries.refresh();
        let aside = self.aside();
        let moved = remove_folder(&aside).and_then(|()| fs::rename(&self.folder, &aside));
        if let Err(error) = moved {
            problems.push(format!("{} stays: {error}", self.folder.display()));
        } else if let Err(error) = remove_folder(&aside) {
            problems.push(format!("{} stays: {error}", aside.display()));
        }
        problems
    }

    /// Finishes a removal that was cut short: what's left of its folder.
    pub fn finish_removal(&self) -> io::Result<()> {
        remove_folder(&self.aside())
    }

    /// The app as it was set aside to be removed: what of it is still open.
    pub fn removed(&self) -> Self {
        Self::at(self.aside())
    }

    /// The app's folder once it's going.
    pub fn aside(&self) -> PathBuf {
        self.folder.with_extension("removed")
    }
}
