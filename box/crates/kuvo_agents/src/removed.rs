//! Coding agents removed from this computer.
//!
//! A removed agent stays off Accounts and the model picker until it's added back; its
//! conversations stay, to read. Kept in `agents/removed.json`. Remove takes an agent out of Kuvo
//! Code only: its program, wherever it was installed (Kuvo Code's Install included), and its own
//! sign-in stay, as they work without Kuvo Code (`docs/footprint.md`).

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
};

use kuvo_store::files;
use serde::{Deserialize, Serialize};

use crate::accounts::AgentKind;

/// One change at a time to the files below, in this process.
static WRITING: Mutex<()> = Mutex::new(());

#[derive(Default, Deserialize, Serialize)]
struct RemovedFile {
    #[serde(default)]
    agents: Vec<AgentKind>,
}

/// The agents removed here, in a box's `agents` folder.
#[derive(Clone, Debug)]
pub struct Removed {
    removed: PathBuf,
}

impl Removed {
    /// For a box whose agents' folder is `agents` (`<home>/agents`).
    pub fn at(agents: &Path) -> Self {
        Self {
            removed: agents.join("removed.json"),
        }
    }

    fn read(&self) -> RemovedFile {
        files::read_state(&self.removed).ok().flatten().unwrap_or_default()
    }

    /// Whether `kind` was removed here (and not added back since).
    pub fn has(&self, kind: AgentKind) -> bool {
        self.read().agents.contains(&kind)
    }

    /// `kind` removed (`true`) or added back.
    pub fn set(&self, kind: AgentKind, removed: bool) -> io::Result<()> {
        let _one = WRITING.lock().unwrap_or_else(|error| error.into_inner());
        let mut file = self.read();
        if file.agents.contains(&kind) == removed {
            return Ok(());
        }
        file.agents.retain(|each| *each != kind);
        if removed {
            file.agents.push(kind);
        }
        write(&self.removed, &file)
    }
}

fn write<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let bytes = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    files::write_atomic(path, &bytes)
}

/// `path` as a sentence names it: under the home folder, from `~`.
pub fn shown(path: &Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from).filter(|home| !home.as_os_str().is_empty());
    match home.as_deref().and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removed_agents_are_kept_until_added_back() {
        let scratch = tempfile::tempdir().unwrap();
        let removed = Removed::at(scratch.path());
        assert!(!removed.has(AgentKind::Grok));
        removed.set(AgentKind::Grok, true).unwrap();
        removed.set(AgentKind::Cursor, true).unwrap();
        let again = Removed::at(scratch.path());
        assert!(again.has(AgentKind::Grok) && again.has(AgentKind::Cursor));
        again.set(AgentKind::Grok, false).unwrap();
        assert!(!Removed::at(scratch.path()).has(AgentKind::Grok));
        assert!(Removed::at(scratch.path()).has(AgentKind::Cursor));
    }
}
