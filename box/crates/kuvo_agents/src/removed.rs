//! Coding agents removed from this computer.
//!
//! A removed agent stays off Accounts and the model picker until it's added back; its
//! conversations stay, to read. Kept in `agents/removed.json`. Remove takes an agent out of Kuvo
//! Code only: its program, wherever it was installed (Kuvo Code's Install included), and its own
//! sign-in stay, as they work without Kuvo Code (`docs/footprint.md`).
//!
//! The agents whose early versions a person turned on here are kept the same way, in
//! `agents/early-versions.json`.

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
struct Listed {
    #[serde(default, deserialize_with = "known")]
    agents: Vec<AgentKind>,
}

/// The agents this version has: one it retired (Grok's), or a later version's, is passed over,
/// never the whole list with it.
fn known<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Vec<AgentKind>, D::Error> {
    Ok(Vec::<serde_json::Value>::deserialize(from)?
        .into_iter()
        .filter_map(|agent| serde_json::from_value(agent).ok())
        .collect())
}

/// The agents a choice was made for on this computer, in a box's `agents` folder.
#[derive(Clone, Debug)]
pub struct AgentList(PathBuf);

/// The agents removed here.
pub type Removed = AgentList;

impl AgentList {
    /// Those removed, for a box whose agents' folder is `agents` (`<home>/agents`).
    pub fn at(agents: &Path) -> Self {
        Self(agents.join("removed.json"))
    }

    /// Those whose early versions are on.
    pub fn early_versions(agents: &Path) -> Self {
        Self(agents.join("early-versions.json"))
    }

    fn read(&self) -> Listed {
        files::read_state(&self.0).ok().flatten().unwrap_or_default()
    }

    /// Whether `kind` is one of them.
    pub fn has(&self, kind: AgentKind) -> bool {
        self.read().agents.contains(&kind)
    }

    /// `kind` made one of them, or no longer.
    pub fn set(&self, kind: AgentKind, listed: bool) -> io::Result<()> {
        let _one = WRITING.lock().unwrap_or_else(|error| error.into_inner());
        let mut file = self.read();
        if file.agents.contains(&kind) == listed {
            return Ok(());
        }
        file.agents.retain(|each| *each != kind);
        if listed {
            file.agents.push(kind);
        }
        write(&self.0, &file)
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
        assert!(!removed.has(AgentKind::Antigravity));
        removed.set(AgentKind::Antigravity, true).unwrap();
        removed.set(AgentKind::Cursor, true).unwrap();
        let again = Removed::at(scratch.path());
        assert!(again.has(AgentKind::Antigravity) && again.has(AgentKind::Cursor));
        again.set(AgentKind::Antigravity, false).unwrap();
        assert!(!Removed::at(scratch.path()).has(AgentKind::Antigravity));
        assert!(Removed::at(scratch.path()).has(AgentKind::Cursor));
    }

    #[test]
    fn a_retired_agent_in_the_list_leaves_the_others_removed() {
        let scratch = tempfile::tempdir().unwrap();
        fs::write(scratch.path().join("removed.json"), r#"{"agents":["grok","codex"]}"#).unwrap();
        assert!(Removed::at(scratch.path()).has(AgentKind::Codex));
    }
}
