//! A project of this computer's, as another of yours asks for it: only one listed in its projects,
//! never just any folder.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::work::projects::git;

/// The most `.env`-style files named.
const MOST_ENV: usize = 50;

/// What another computer needs to know of a project here to put it there.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Facts {
    /// The project's own ID here. None from a computer that doesn't give projects one yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    /// A repository of its own.
    pub git: bool,
    /// Where it's cloned from (https or ssh, nothing secret).
    pub remote: Option<String>,
    pub head: Option<String>,
    pub branch: Option<String>,
    /// Edits not committed, or files git would add.
    pub dirty: bool,
    /// Commits that no remote has.
    pub unpushed: bool,
    /// Files like `.env` that git ignores.
    pub env: Vec<String>,
    /// Whether those may be copied: unasked (none) until the person says.
    pub copy_env: Option<bool>,
}

/// The listed project at `directory` here, if there's one (not removed, and still a folder).
pub fn listed(box_home: &Path, directory: &str) -> Option<(PathBuf, serde_json::Map<String, Value>)> {
    let projects = kuvo_services::git::read_projects(box_home).ok()?;
    let entry = projects.into_iter().find(|each| {
        each.get("directory").and_then(Value::as_str) == Some(directory) && each.get("removed").is_none()
    })?;
    let folder = PathBuf::from(directory);
    folder.is_dir().then_some((folder, entry))
}

fn name_of(folder: &Path, entry: &serde_json::Map<String, Value>) -> String {
    entry.get("name").and_then(Value::as_str).map(str::to_owned)
        .or_else(|| folder.file_name().map(|name| name.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "project".into())
}

/// A file name that's a local config git keeps out: `.env`, `.env.local`, `.env.production`…
pub fn env_like(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name == ".env" || (name.starts_with(".env.") && !name.ends_with(".example") && !name.ends_with(".sample") && !name.ends_with(".template"))
}

/// The facts of the listed project at `directory`, or none if it isn't one here.
pub async fn facts(box_home: &Path, directory: &str) -> Option<Facts> {
    let (folder, entry) = listed(box_home, directory)?;
    let mut facts = Facts {
        id: kuvo_services::git::id_of(&entry).map(str::to_owned),
        name: name_of(&folder, &entry),
        copy_env: entry.get("copyEnv").and_then(Value::as_bool),
        ..Facts::default()
    };
    facts.git = folder.join(".git").exists() && git(&folder, &["rev-parse", "--show-toplevel"], &[]).await.is_some_and(|top| Path::new(&top) == folder.as_path() || std::fs::canonicalize(&top).ok() == std::fs::canonicalize(&folder).ok());
    if !facts.git {
        facts.dirty = true;
        facts.env = plain_env(&folder);
        return Some(facts);
    }
    facts.remote = kuvo_services::git::remote::of(&folder);
    facts.head = git(&folder, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await.filter(|head| !head.is_empty());
    facts.branch = git(&folder, &["symbolic-ref", "--quiet", "--short", "HEAD"], &[]).await.filter(|branch| !branch.is_empty());
    let status = git(&folder, &["status", "--porcelain", "--untracked-files=normal"], &[]).await;
    facts.dirty = status.is_none_or(|status| !status.is_empty());
    facts.unpushed = match &facts.head {
        None => false,
        Some(_) => git(&folder, &["rev-list", "--count", "HEAD", "--not", "--remotes"], &[]).await
            .and_then(|count| count.parse::<u64>().ok()).is_none_or(|count| count > 0),
    };
    let ignored = git(&folder, &["ls-files", "--others", "--ignored", "--exclude-standard", "--directory", "--no-empty-directory", "-z"], &[]).await.unwrap_or_default();
    // (And those git would add: they go only where the project says, too.)
    let untracked = git(&folder, &["ls-files", "--others", "--exclude-standard", "-z"], &[]).await.unwrap_or_default();
    facts.env = ignored.split('\0').chain(untracked.split('\0')).filter(|path| !path.ends_with('/') && env_like(path)).take(MOST_ENV).map(str::to_owned).collect();
    Some(facts)
}

/// `.env`-style files in a folder that isn't a repository: its top and one level down.
pub(super) fn plain_env(folder: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut look = |dir: &Path, prefix: &str| {
        let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
        let mut dirs = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_file() && env_like(&name) && found.len() < MOST_ENV { found.push(format!("{prefix}{name}")); }
            if kind.is_dir() && !super::pack::skipped(&name) && !entry.path().join(".git").exists() { dirs.push(name); }
        }
        dirs
    };
    for dir in look(folder, "") { look(&folder.join(&dir), &format!("{dir}/")); }
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::env_like;

    #[test]
    fn only_local_config_is_env_like() {
        for yes in [".env", "web/.env.local", ".env.production"] { assert!(env_like(yes), "{yes}"); }
        for no in [".env.example", "config/.env.sample", "env", ".envrc", "README.md"] { assert!(!env_like(no), "{no}"); }
    }
}
