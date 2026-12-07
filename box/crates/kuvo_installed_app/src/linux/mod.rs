//! The app on Linux: putting a version there, what the desktop knows of it, and taking it away
//! (`docs/architecture/linux-app.md`). Everything is in the account's home folder, so a test has an
//! app of its own by having a home folder of its own.

mod entries;
mod install;
mod lock;
mod open;
mod removal;

pub use entries::{Command, Entries};
pub use install::{Failure, Installed, put};
pub use lock::Lock;

use crate::App;

/// In the app's folder, what says it's Kuvo's, with the folder its menu entry is under.
const MARK: &str = ".kuvo-desktop-install";
/// The launcher, as a version carries it.
const CARRIED_LAUNCHER: &str = "launcher";
/// The app's picture, as a version carries it.
const PICTURE: &str = "kuvo.png";
/// The box's release, as a version carries it.
pub const RELEASE: &str = "box-release";

impl App {
    /// Whether the app is here: its folder, and Kuvo's own (a folder by that name may be another
    /// program's).
    pub fn installed(&self) -> bool {
        std::fs::symlink_metadata(&self.folder).is_ok_and(|folder| folder.is_dir()) && self.folder.join(MARK).is_file()
    }
}
