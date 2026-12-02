//! What a new session on this computer starts with where nothing says: its coding agent and how
//! hard its model thinks (`box/new-sessions.json`), and its mode, the approvals' last one
//! (`box/approval.json`, kept with this computer's other approvals).

use std::{io, path::Path};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Where the agent and thinking level are kept, under Kuvo's home.
pub const FILE: &str = "box/new-sessions.json";

/// Where this computer's approvals are kept: the mode a new session starts in is their `last`.
pub const APPROVALS: &str = "box/approval.json";

/// The agent that's OpenCode itself (its models are the engine's).
pub const OPENCODE: &str = "opencode";

/// The thinking levels a default can name; `highest` is the most a model offers.
pub const THINKING: [&str; 4] = ["low", "medium", "high", "highest"];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewSessions {
    /// The coding agent's provider (`claude-code`, `codex-cli`, …, or `opencode`); none: as the
    /// model for new sessions says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// One of [`THINKING`]; none: the model's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
}

/// As kept here (nothing kept, or unreadable: nothing chosen).
pub fn read(home: &Path) -> NewSessions {
    read_for_change(home).unwrap_or_default()
}

/// Absent settings have defaults; unreadable settings must not be overwritten by an edit.
pub fn read_for_change(home: &Path) -> io::Result<NewSessions> {
    match super::files::read(&home.join(FILE))? {
        Some(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        None => Ok(NewSessions::default()),
    }
}

/// Keeps `chosen` here (nothing chosen takes the file away).
pub fn write(home: &Path, chosen: &NewSessions) -> io::Result<()> {
    let file = home.join(FILE);
    if chosen == &NewSessions::default() {
        return super::files::remove_file_synced(&file);
    }
    let text = serde_json::to_string_pretty(chosen).map_err(io::Error::other)?;
    super::files::write_atomic(&file, text.as_bytes())
}

/// Change one default under the same writer lock; unreadable records stay untouched.
pub fn change(home: &Path, edit: impl FnOnce(&mut NewSessions)) -> io::Result<()> {
    super::files::create_private_dirs(&home.join("box"))?;
    let _guard = super::locks::file_lock(&home.join("box/.new-sessions.lock"))?;
    let mut chosen = read_for_change(home)?;
    edit(&mut chosen);
    write(home, &chosen)
}

/// The model's thinking level for `level`, of the ones it offers (`efforts`, least first): the
/// same one, or its most for `highest`; none where it offers no such level.
pub fn thinking_for(level: &str, efforts: &[String]) -> Option<String> {
    match level {
        "highest" => efforts.last().cloned(),
        level => efforts.iter().find(|effort| effort.as_str() == level).cloned(),
    }
}

/// Read approvals for a change, distinguishing no file from a failed read.
pub fn read_approvals(home: &Path) -> io::Result<Map<String, Value>> {
    let file = home.join(APPROVALS);
    let Some(bytes) = super::files::read(&file)? else {
        return Ok(Map::new());
    };
    let kept: Map<String, Value> = serde_json::from_slice(&bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {error}", file.display())))?;
    if ["fullAccess", "otherComputers"].iter().any(|key| kept.get(*key).is_some_and(|value| !value.is_boolean()))
        || kept.get("last").is_some_and(|value| !value.is_string())
        || kept.get("since").is_some_and(|value| !value.is_number())
    {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("Invalid approvals in {}", file.display())));
    }
    Ok(kept)
}

/// This computer's approvals as kept. A failed read confers no approvals.
pub fn approvals(home: &Path) -> Map<String, Value> {
    match read_approvals(home) {
        Ok(kept) => kept,
        Err(error) => {
            eprintln!("Kuvo could not read approvals: {error}");
            Map::new()
        }
    }
}

/// Read and update approvals under one per-home lock, publishing only changed contents.
pub fn change_approvals<T>(home: &Path, change: impl FnOnce(&mut Map<String, Value>) -> T) -> io::Result<T> {
    let file = home.join(APPROVALS);
    super::files::create_private_dirs(super::files::parent(&file)?)?;
    let _lock = super::locks::file_lock(&home.join("box/.approval.lock"))?;
    let mut kept = read_approvals(home)?;
    let before = kept.clone();
    let made = change(&mut kept);
    if kept != before {
        let text = serde_json::to_string_pretty(&kept).map_err(io::Error::other)?;
        super::files::write_secret(&file, text.as_bytes())?;
    } else if super::files::read(&file)?.is_some() {
        // An equal value may be a retry after a failed publication barrier.
        super::files::seal_file(&file)?;
    }
    Ok(made)
}

/// Keeps `change` in this computer's approvals, beside what else they keep.
pub fn keep_approvals(home: &Path, change: Map<String, Value>) -> io::Result<()> {
    change_approvals(home, |kept| {
        let picking_full = change.get("last") == Some(&Value::from("fullAccess"));
        let mut next = kept.clone();
        next.extend(change);
        if picking_full && next.get("fullAccess") != Some(&Value::Bool(true)) {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "Full Access isn't confirmed on this computer"));
        }
        *kept = next;
        Ok(())
    })?
}

/// The mode new sessions start in, back to how it starts (Ask First): the approvals forget the
/// last one picked, and keep the rest.
pub fn forget_mode(home: &Path) -> io::Result<()> {
    change_approvals(home, |kept| { kept.remove("last"); })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_defaults_are_not_replaced_by_an_edit() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join(FILE);
        super::super::files::write_atomic(&file, b"{unreadable").unwrap();
        assert!(change(home.path(), |chosen| chosen.agent = Some("codex-cli".into())).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"{unreadable");
        write(home.path(), &NewSessions { agent: Some("codex-cli".into()), thinking: Some("high".into()) }).unwrap();
        change(home.path(), |chosen| chosen.thinking = Some("low".into())).unwrap();
        assert_eq!(read(home.path()), NewSessions { agent: Some("codex-cli".into()), thinking: Some("low".into()) });
    }

    #[test]
    fn chosen_is_kept_and_nothing_chosen_takes_the_file_away() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(read(home.path()), NewSessions::default());
        let chosen = NewSessions { agent: Some("codex-cli".into()), thinking: Some("high".into()) };
        write(home.path(), &chosen).unwrap();
        assert_eq!(read(home.path()), chosen);
        write(home.path(), &NewSessions::default()).unwrap();
        assert!(!home.path().join(FILE).exists());
    }

    #[test]
    fn a_level_is_the_models_own_or_its_most() {
        let efforts = ["low", "medium", "high", "xhigh"].map(String::from);
        assert_eq!(thinking_for("high", &efforts).as_deref(), Some("high"));
        assert_eq!(thinking_for("highest", &efforts).as_deref(), Some("xhigh"));
        assert_eq!(thinking_for("medium", &[]), None);
        assert_eq!(thinking_for("highest", &[]), None);
    }

    #[test]
    fn approvals_keep_what_else_they_kept() {
        let home = tempfile::tempdir().unwrap();
        keep_approvals(home.path(), Map::from_iter([("fullAccess".into(), Value::Bool(true))])).unwrap();
        keep_approvals(home.path(), Map::from_iter([("last".into(), Value::from("acceptEdits"))])).unwrap();
        let kept = approvals(home.path());
        assert_eq!((kept["fullAccess"].clone(), kept["last"].clone()), (Value::Bool(true), Value::from("acceptEdits")));
    }
}
