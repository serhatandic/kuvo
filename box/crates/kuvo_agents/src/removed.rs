//! Coding agents removed from this computer.
//!
//! A removed agent stays off Accounts and the model picker until it's added back; its
//! conversations stay, to read. Kept in `agents/removed.json`. Remove takes an agent out of Kuvo
//! Code only: its program, wherever it was installed (Kuvo Code's Install included), and its own
//! sign-in stay, as they work without Kuvo Code (`docs/footprint.md`).
//!
//! Whether the agents get their early versions here is one of the settings (`EarlyVersions`).

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Mutex,
};

use kuvo_store::{files, settings_store::{self, AGENT_UPDATES}};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::accounts::AgentKind;

/// One change at a time to the file below, in this process.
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

/// The agents removed here, in a box's `agents` folder.
#[derive(Clone, Debug)]
pub struct Removed(PathBuf);

impl Removed {
    /// Those removed, for a box whose agents' folder is `agents` (`<home>/agents`).
    pub fn at(agents: &Path) -> Self {
        Self(agents.join("removed.json"))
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

/// Whether the agents get their early versions on this computer: one choice for all of them, also
/// one added later. One a person took back to its normal version stays there until they ask for an
/// early one of it again, or choose anew.
#[derive(Clone, Debug)]
pub struct EarlyVersions(PathBuf);

#[derive(Default, Deserialize)]
struct Early {
    #[serde(default)]
    all: bool,
    #[serde(default, deserialize_with = "known")]
    except: Vec<AgentKind>,
}

impl Early {
    fn of(settings: Map<String, Value>) -> io::Result<Self> {
        Ok(serde_json::from_value(settings.into())?)
    }

    fn keep(&self, settings: &mut Map<String, Value>) -> io::Result<()> {
        settings.insert("all".into(), self.all.into());
        settings.insert("except".into(), serde_json::to_value(&self.except)?);
        Ok(())
    }
}

impl EarlyVersions {
    /// Those of the box at `home`.
    pub fn of(home: &Path) -> Self {
        Self(home.to_owned())
    }

    fn read(&self) -> Early {
        settings_store::read(&self.0, AGENT_UPDATES).and_then(Early::of).unwrap_or_default()
    }

    /// Whether they were chosen.
    pub fn chosen(&self) -> bool {
        self.read().all
    }

    /// Whether `kind` gets them.
    pub fn has(&self, kind: AgentKind) -> bool {
        let file = self.read();
        file.all && !file.except.contains(&kind)
    }

    /// Chosen for every agent, or for none.
    pub fn choose(&self, all: bool) -> io::Result<()> {
        settings_store::change(&self.0, AGENT_UPDATES, |kept| Self::choose_in(kept, all))
    }

    /// `kind` kept from them (it was taken back to its normal version), or no longer. Nothing where
    /// they aren't chosen.
    pub fn keep_from(&self, kind: AgentKind, kept: bool) -> io::Result<()> {
        settings_store::change(&self.0, AGENT_UPDATES, |settings| {
            let mut early = Early::of(settings.clone())?;
            if early.all && early.except.contains(&kind) != kept {
                early.except.retain(|each| *each != kind);
                if kept {
                    early.except.push(kind);
                }
                early.keep(settings)?;
            }
            Ok(())
        })
    }

    /// `choose`, with what else is kept of the agents' updates.
    pub(crate) fn choose_in(settings: &mut Map<String, Value>, all: bool) -> io::Result<()> {
        let early = Early::of(settings.clone())?;
        if early.all == all && early.except.is_empty() { Ok(()) } else { Early { all, except: Vec::new() }.keep(settings) }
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
    use serde_json::json;

    #[test]
    fn early_versions_are_one_choice_that_one_agent_can_be_kept_from() {
        let scratch = tempfile::tempdir().unwrap();
        // (An earlier Kuvo could turn them on for one agent alone: that's no choice of today's.)
        settings_store::change(scratch.path(), AGENT_UPDATES, |kept| Ok(_ = kept.insert("agents".into(), json!(["codex"])))).unwrap();
        let early = EarlyVersions::of(scratch.path());
        assert!(!early.chosen() && !early.has(AgentKind::Codex));
        // Taken back where they aren't chosen: nothing to keep.
        early.keep_from(AgentKind::Codex, true).unwrap();
        early.choose(true).unwrap();
        assert!(early.chosen() && early.has(AgentKind::Codex) && early.has(AgentKind::Antigravity));
        early.keep_from(AgentKind::Codex, true).unwrap();
        assert!(early.chosen() && !early.has(AgentKind::Codex) && early.has(AgentKind::Claude));
        early.keep_from(AgentKind::Codex, false).unwrap();
        assert!(early.has(AgentKind::Codex));
        early.keep_from(AgentKind::Antigravity, true).unwrap();
        early.choose(false).unwrap();
        early.choose(true).unwrap();
        assert!(early.has(AgentKind::Antigravity), "chosen anew, for all of them");
    }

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
        settings_store::change(scratch.path(), AGENT_UPDATES, |kept| {
            kept.extend([("all".to_owned(), json!(true)), ("except".to_owned(), json!(["grok", "codex"]))]);
            Ok(())
        })
        .unwrap();
        let early = EarlyVersions::of(scratch.path());
        assert!(early.has(AgentKind::Claude) && !early.has(AgentKind::Codex));
    }
}
