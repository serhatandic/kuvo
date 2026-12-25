//! The app on Linux: putting a version there, what the desktop knows of it, and taking it away
//! (`docs/architecture/linux-app.md`). Everything is in the account's home folder, so a test has an
//! app of its own by having a home folder of its own.

mod entries;
mod install;
pub mod lacks;
mod lock;
mod open;
mod removal;

pub use entries::{Command, Entries};
pub use install::{Failure, Installed, put};
pub use lock::{Lock, lock_at};

pub use crate::versions::RELEASE;
use crate::{App, versions::MARK};

impl App {
    /// Whether the app is here: its folder, and Kuvo's own (a folder by that name may be another
    /// program's).
    pub fn installed(&self) -> bool {
        #[cfg(target_os = "macos")]
        if self.mac {
            return self.mac_installed();
        }
        std::fs::symlink_metadata(&self.folder).is_ok_and(|folder| folder.is_dir()) && self.folder.join(MARK).is_file()
    }
}
