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
    super::files::text_of(&home.join(FILE))
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Keeps `chosen` here (nothing chosen takes the file away).
pub fn write(home: &Path, chosen: &NewSessions) -> io::Result<()> {
    let file = home.join(FILE);
    if chosen == &NewSessions::default() {
        return match std::fs::remove_file(&file) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    }
    let text = serde_json::to_string_pretty(chosen).map_err(io::Error::other)?;
    super::files::write_atomic(&file, text.as_bytes())
}

/// The model's thinking level for `level`, of the ones it offers (`efforts`, least first): the
/// same one, or its most for `highest`; none where it offers no such level.
pub fn thinking_for(level: &str, efforts: &[String]) -> Option<String> {
    match level {
        "highest" => efforts.last().cloned(),
        level => efforts.iter().find(|effort| effort.as_str() == level).cloned(),
    }
}

/// This computer's approvals as kept (none, or unreadable: empty).
pub fn approvals(home: &Path) -> Map<String, Value> {
    super::files::text_of(&home.join(APPROVALS))
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| match value {
            Value::Object(kept) => Some(kept),
            _ => None,
        })
        .unwrap_or_default()
}

/// Keeps `change` in this computer's approvals, beside what else they keep.
pub fn keep_approvals(home: &Path, change: Map<String, Value>) -> io::Result<()> {
    let mut kept = approvals(home);
    kept.extend(change);
    let text = serde_json::to_string_pretty(&Value::Object(kept)).map_err(io::Error::other)?;
    super::files::write_secret(&home.join(APPROVALS), text.as_bytes())
}

/// The mode new sessions start in, back to how it starts (Ask First): the approvals forget the
/// last one picked, and keep the rest.
pub fn forget_mode(home: &Path) -> io::Result<()> {
    let mut kept = approvals(home);
    if kept.remove("last").is_none() {
        return Ok(());
    }
    let text = serde_json::to_string_pretty(&Value::Object(kept)).map_err(io::Error::other)?;
    super::files::write_secret(&home.join(APPROVALS), text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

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
