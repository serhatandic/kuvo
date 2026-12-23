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
    #[serde(default)]
    agents: Vec<AgentKind>,
    /// Every agent, also one added later (only of early versions).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    all: bool,
}

/// Where those whose early versions are on are kept, under Kuvo's home.
pub const EARLY: &str = "agents/early-versions.json";

/// The agents that have early versions (`program_updates::Early`).
const HAVE_EARLY: [AgentKind; 3] = [AgentKind::Claude, AgentKind::Codex, AgentKind::Grok];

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
        let file = self.read();
        file.all || file.agents.contains(&kind)
    }

    /// Whether every agent is, whichever are here.
    pub fn has_all(&self) -> bool {
        self.read().all
    }

    /// Every agent made one of them, or none.
    pub fn set_all(&self, listed: bool) -> io::Result<()> {
        let _one = WRITING.lock().unwrap_or_else(|error| error.into_inner());
        let file = self.read();
        if file.all == listed && file.agents.is_empty() {
            return Ok(());
        }
        write(&self.0, &Listed { agents: Vec::new(), all: listed })
    }

    /// What was chosen for `kind` alone goes with it; what's chosen for every agent stays.
    pub fn forget(&self, kind: AgentKind) -> io::Result<()> {
        if self.has_all() { Ok(()) } else { self.set(kind, false) }
    }

    /// `kind` made one of them, or no longer.
    pub fn set(&self, kind: AgentKind, listed: bool) -> io::Result<()> {
        let _one = WRITING.lock().unwrap_or_else(|error| error.into_inner());
        let mut file = self.read();
        if (file.all || file.agents.contains(&kind)) == listed {
            return Ok(());
        }
        if std::mem::take(&mut file.all) {
            file.agents = HAVE_EARLY.to_vec();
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
    fn early_versions_for_every_agent_outlast_one_thats_removed() {
        let scratch = tempfile::tempdir().unwrap();
        let early = AgentList::early_versions(scratch.path());
        early.set(AgentKind::Codex, true).unwrap();
        assert!(!early.has_all() && !early.has(AgentKind::Grok));
        early.set_all(true).unwrap();
        early.forget(AgentKind::Grok).unwrap();
        assert!(early.has_all() && early.has(AgentKind::Grok));
        // Turned off for one, the others keep theirs.
        early.set(AgentKind::Codex, false).unwrap();
        assert!(!early.has_all() && !early.has(AgentKind::Codex) && early.has(AgentKind::Claude));
        early.forget(AgentKind::Claude).unwrap();
        assert!(!early.has(AgentKind::Claude) && early.has(AgentKind::Grok));
        early.set_all(false).unwrap();
        assert!(!early.has(AgentKind::Grok));
    }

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
