//! Coding agents removed from this computer, and the programs Kuvo Code's Install put on it.
//!
//! A removed agent stays off Accounts and the model picker until it's added back; its
//! conversations stay, to read. Kept in `agents/removed.json`.
//!
//! Install runs each maker's own installer, which puts the program where it always does, outside
//! Kuvo Code's folders (`docs/footprint.md`). What it put there is noted in `agents/installs.json`
//! (each program's path as Install found it), so Remove takes away only a program Kuvo Code
//! installed, and only while it's still there at that path. One installed any other way
//! (Homebrew, npm, its maker's installer run in Terminal) always stays.

use std::{
    collections::BTreeMap,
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

/// What Remove does with an agent's program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProgramPlan {
    /// None here to remove (not installed, or none of its own on the computer's PATH).
    None,
    /// Kuvo Code's Install put it at this path: Remove deletes it there, for the terminal too.
    Removes(PathBuf),
    /// It was installed some other way, at this path: it stays.
    Stays(PathBuf),
}

/// The agents removed here and the programs Kuvo Code installed, in a box's `agents` folder.
#[derive(Clone, Debug)]
pub struct Removed {
    removed: PathBuf,
    installs: PathBuf,
}

impl Removed {
    /// For a box whose agents' folder is `agents` (`<home>/agents`).
    pub fn at(agents: &Path) -> Self {
        Self {
            removed: agents.join("removed.json"),
            installs: agents.join("installs.json"),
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

    fn installs(&self) -> BTreeMap<String, PathBuf> {
        files::read_state(&self.installs).ok().flatten().unwrap_or_default()
    }

    /// Kuvo Code's Install put `kind`'s program at `path`.
    pub fn record_install(&self, kind: AgentKind, path: &Path) -> io::Result<()> {
        let _one = WRITING.lock().unwrap_or_else(|error| error.into_inner());
        let mut installs = self.installs();
        installs.insert(kind.name().to_owned(), path.to_owned());
        write(&self.installs, &installs)
    }

    fn forget_install(&self, kind: AgentKind) -> io::Result<()> {
        let _one = WRITING.lock().unwrap_or_else(|error| error.into_inner());
        let mut installs = self.installs();
        if installs.remove(kind.name()).is_none() {
            return Ok(());
        }
        write(&self.installs, &installs)
    }

    /// What Remove does with `kind`'s program, found at `found` (none: it isn't on the computer).
    pub fn plan(&self, kind: AgentKind, found: Option<&Path>) -> ProgramPlan {
        let Some(found) = found.filter(|found| found.symlink_metadata().is_ok()) else {
            return ProgramPlan::None;
        };
        match self.installs().get(kind.name()) {
            Some(recorded) if recorded == found => ProgramPlan::Removes(found.to_owned()),
            _ => ProgramPlan::Stays(found.to_owned()),
        }
    }

    /// Carry out `plan` for `kind`: the program Kuvo Code installed deleted at its path (the file
    /// or link there, never a folder), and its note with it. Anything else stays.
    pub fn remove_program(&self, kind: AgentKind, plan: &ProgramPlan) -> io::Result<()> {
        if let ProgramPlan::Removes(path) = plan {
            let there = path.symlink_metadata();
            if there.as_ref().is_ok_and(|there| there.is_dir()) {
                return Err(io::Error::other(format!("{} is a folder, not a program.", path.display())));
            }
            if there.is_ok() {
                fs::remove_file(path)?;
            }
            self.forget_install(kind)?;
        }
        Ok(())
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

    /// Only the program Install put there, still at that path, goes; any other stays, and nothing
    /// that isn't there is touched.
    #[test]
    fn only_a_program_kuvo_installed_is_removed() {
        let scratch = tempfile::tempdir().unwrap();
        let removed = Removed::at(&scratch.path().join("agents"));
        let bin = scratch.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let (ours, theirs) = (bin.join("grok"), bin.join("claude"));
        fs::write(&ours, "#!/bin/sh\n").unwrap();
        fs::write(&theirs, "#!/bin/sh\n").unwrap();
        removed.record_install(AgentKind::Grok, &ours).unwrap();

        assert_eq!(removed.plan(AgentKind::Claude, Some(&theirs)), ProgramPlan::Stays(theirs.clone()));
        assert_eq!(removed.plan(AgentKind::Grok, None), ProgramPlan::None);
        // Installed elsewhere since: that one isn't Kuvo Code's.
        let elsewhere = bin.join("grok-elsewhere");
        fs::write(&elsewhere, "").unwrap();
        assert_eq!(removed.plan(AgentKind::Grok, Some(&elsewhere)), ProgramPlan::Stays(elsewhere));

        let plan = removed.plan(AgentKind::Grok, Some(&ours));
        assert_eq!(plan, ProgramPlan::Removes(ours.clone()));
        removed.remove_program(AgentKind::Grok, &plan).unwrap();
        removed.remove_program(AgentKind::Claude, &ProgramPlan::Stays(theirs.clone())).unwrap();
        assert!(!ours.exists() && theirs.exists());
        // Its note goes with it: installed again by hand at the same path, it's the user's.
        fs::write(&ours, "").unwrap();
        assert_eq!(removed.plan(AgentKind::Grok, Some(&ours)), ProgramPlan::Stays(ours));
    }
}
