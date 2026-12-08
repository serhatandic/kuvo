//! What an update keeps of itself, in the app's own folder: so it goes with the app, and an app that's
//! installed anew begins anew. Written before each step that changes which version opens, so one that's
//! cut short is finished or undone by the next start.

use std::path::{Path, PathBuf};

use kuvo_installed_app::App;
use kuvo_os::process::ProcessIdentity;
use kuvo_store::files;
use serde::{Deserialize, Serialize};

const JOURNAL: &str = "update.json";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Journal {
    /// The version that opened when it was last looked at: one that's older now was put there by hand.
    pub seen: Option<String>,
    /// Making a version ready, while that hasn't worked.
    pub attempt: Option<Attempt>,
    /// A version that opens from now on, and hasn't proved itself.
    pub trial: Option<Trial>,
    /// A version that isn't taken again; a newer one is.
    pub refused: Option<Refused>,
    /// The app that's open, as it said itself.
    pub open: Option<Open>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attempt {
    pub version: String,
    pub sha256: String,
    /// The release of the box that tried. Another one's tries aren't counted: a box that was replaced
    /// by its own update was only cut short, and what was wrong with it may be right by now.
    #[serde(default)]
    pub by: String,
    /// The updater that tried, for the same reason.
    #[serde(default)]
    pub with: String,
    pub tries: u32,
    /// When the last one began (ms). Counted as it begins: a try that takes the updater down with it isn't
    /// made again as soon as the updater is back.
    pub at: i64,
    /// Why it didn't work, for a person.
    pub said: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Trial {
    pub version: String,
    /// The one before it, which is known to open.
    pub from: String,
    /// When it was switched to (ms).
    pub at: i64,
    /// It opened, and told the box so.
    #[serde(default)]
    pub proved: bool,
    /// It didn't: the one before it opens again.
    #[serde(default)]
    pub back: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Refused {
    pub version: String,
    /// The version the app went on with.
    pub from: String,
    /// A person put the older one there: nothing is wrong, and nothing is said.
    #[serde(default)]
    pub by_hand: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Open {
    pub version: String,
    pub process: ProcessIdentity,
}

impl Journal {
    pub fn path(app: &App) -> PathBuf {
        app.folder().join(JOURNAL)
    }

    /// As it was kept; a new one where none was, or it can't be read.
    pub fn read(path: &Path) -> Self {
        files::read(path).ok().flatten().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        files::write_secret(path, &serde_json::to_vec(self)?)
    }
}
