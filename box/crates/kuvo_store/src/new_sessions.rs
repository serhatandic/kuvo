//! What a new session on this computer starts with where nothing says: its coding agent and how
//! hard its model thinks (`box/new-sessions.json`), and its mode ([`Start`], in
//! `box/approval.json` with this computer's other approvals).

use std::{io, path::Path};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Where the agent and thinking level are kept, under Kuvo's home.
pub const FILE: &str = "box/new-sessions.json";

/// Where this computer's approvals are kept: the mode a new session starts in is their `last`.
pub const APPROVALS: &str = "box/approval.json";

/// The agent that's OpenCode itself (its models are the engine's), and the thinking levels a
/// default can name (`highest` is the most a model offers).
pub use kuvo_protocol::settings_pages::new_sessions::{OPENCODE, THINKING};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewSessions {
    /// The coding agent's provider (`claude-code`, `codex-cli`, …, or `opencode`); none: as the
    /// model for new sessions says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// One of [`THINKING`]; none: the model's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    /// The model the person last wrote to in a session on this computer, and how hard it thought:
    /// what a new one starts on where no model is chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<Used>,
}

/// A model as a session names it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Used {
    #[serde(rename = "providerID")]
    pub provider: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
}

/// The person wrote to `model` in a session here. (Kept only where it's another than the last.)
pub fn used(home: &Path, model: Used) -> io::Result<()> {
    if read_for_change(home)?.last.as_ref() == Some(&model) {
        return Ok(());
    }
    change(home, |chosen| chosen.last = Some(model))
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
        || ["everywhere", "own"].iter().any(|key| kept.get(*key).is_some_and(|value| !value.is_string() && !value.is_null()))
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

/// How new sessions start: the mode chosen for every computer, and this one's own where it's
/// another. The approvals keep them as `everywhere` and `own`, and what they come to here as
/// `last`, which every version reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Start {
    /// None: nobody chose.
    pub everywhere: Option<String>,
    pub own: Option<String>,
}

const EVERYWHERE: &str = "everywhere";
const OWN: &str = "own";
const LAST: &str = "last";
const FULL: &str = "fullAccess";

impl Start {
    /// As `kept` has them. One from before a mode was chosen for every computer has the one it
    /// started sessions in, and one an older version changed since has that as its own.
    pub fn of(kept: &Map<String, Value>) -> Self {
        let mode = |key: &str| kept.get(key).and_then(Value::as_str).map(|mode| kuvo_protocol::approval::offered(mode).map_or(kuvo_protocol::approval::FIRST, |mode| mode.approval).to_owned());
        let last = mode(LAST).map(|last| if last == FULL && kept.get(FULL) != Some(&Value::Bool(true)) { kuvo_protocol::approval::FIRST.to_owned() } else { last });
        if !kept.contains_key(EVERYWHERE) {
            let ran = last.is_some() || kept.contains_key("since");
            return Self { everywhere: ran.then(|| last.unwrap_or_else(|| kuvo_protocol::approval::FIRST.to_owned())), own: None };
        }
        let start = Self { everywhere: mode(EVERYWHERE), own: mode(OWN) };
        match last {
            Some(last) if last != start.here() => Self { own: Some(last), ..start },
            _ => start,
        }
    }

    /// The mode a new session starts in on this computer.
    pub fn here(&self) -> &str {
        self.own.as_deref().or(self.everywhere.as_deref()).unwrap_or(kuvo_protocol::approval::FIRST)
    }

    /// Keeps them in `kept`. (Choosing Full Access here or for every computer confirms it.)
    pub fn keep(&self, kept: &mut Map<String, Value>) {
        kept.insert(EVERYWHERE.into(), self.everywhere.clone().into());
        match &self.own {
            Some(own) => kept.insert(OWN.into(), own.as_str().into()),
            None => kept.remove(OWN),
        };
        kept.insert(LAST.into(), self.here().into());
        if self.here() == FULL {
            kept.insert(FULL.into(), Value::Bool(true));
        }
    }
}

/// How new sessions start, as kept here. A failed read is an error: nothing's chosen from it.
pub fn start(home: &Path) -> io::Result<Start> {
    Ok(Start::of(&read_approvals(home)?))
}

/// Changes how new sessions start.
pub fn change_start(home: &Path, change: impl FnOnce(&mut Start)) -> io::Result<()> {
    change_approvals(home, |kept| {
        let before = Start::of(kept);
        let mut start = before.clone();
        change(&mut start);
        if start != before {
            start.keep(kept);
        }
    })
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
        write(home.path(), &NewSessions { agent: Some("codex-cli".into()), thinking: Some("high".into()), last: None }).unwrap();
        change(home.path(), |chosen| chosen.thinking = Some("low".into())).unwrap();
        assert_eq!(read(home.path()), NewSessions { agent: Some("codex-cli".into()), thinking: Some("low".into()), last: None });
    }

    #[test]
    fn chosen_is_kept_and_nothing_chosen_takes_the_file_away() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(read(home.path()), NewSessions::default());
        let chosen = NewSessions { agent: Some("codex-cli".into()), thinking: Some("high".into()), last: None };
        write(home.path(), &chosen).unwrap();
        assert_eq!(read(home.path()), chosen);
        write(home.path(), &NewSessions::default()).unwrap();
        assert!(!home.path().join(FILE).exists());
    }

    #[test]
    fn the_model_used_last_is_kept_beside_what_was_chosen() {
        let home = tempfile::tempdir().unwrap();
        change(home.path(), |chosen| chosen.thinking = Some("low".into())).unwrap();
        for id in ["opus", "opus", "gpt-6"] {
            used(home.path(), Used { provider: "claude-code".into(), id: id.into(), variant: Some("high".into()) }).unwrap();
        }
        let now = read(home.path());
        assert_eq!((now.thinking.as_deref(), now.last.map(|last| last.id).as_deref()), (Some("low"), Some("gpt-6")));
    }

    #[test]
    fn a_level_is_the_models_own_or_its_most() {
        let efforts = ["low", "medium", "high", "xhigh"].map(String::from);
        assert_eq!(thinking_for("high", &efforts).as_deref(), Some("high"));
        assert_eq!(thinking_for("highest", &efforts).as_deref(), Some("xhigh"));
        assert_eq!(thinking_for("medium", &[]), None);
        assert_eq!(thinking_for("highest", &[]), None);
    }

    fn kept(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    fn mode(start: &Start) -> (Option<&str>, Option<&str>, &str) {
        (start.everywhere.as_deref(), start.own.as_deref(), start.here())
    }

    #[test]
    fn how_sessions_started_before_is_what_was_chosen() {
        use serde_json::json;
        assert_eq!(mode(&Start::of(&kept(json!({})))), (None, None, "askFirst"));
        assert_eq!(mode(&Start::of(&kept(json!({ "since": 10 })))), (Some("askFirst"), None, "askFirst"));
        assert_eq!(mode(&Start::of(&kept(json!({ "last": "acceptEdits", "since": 10 })))), (Some("acceptEdits"), None, "acceptEdits"));
        assert_eq!(mode(&Start::of(&kept(json!({ "last": "fullAccess", "fullAccess": true })))), (Some("fullAccess"), None, "fullAccess"));
        assert_eq!(mode(&Start::of(&kept(json!({ "last": "fullAccess", "fullAccess": false })))), (Some("askFirst"), None, "askFirst"));
        assert_eq!(mode(&Start::of(&kept(json!({ "last": "auto" })))), (Some("askFirst"), None, "askFirst"));
    }

    #[test]
    fn a_computers_own_start_stays_while_everyones_changes_and_an_older_version_reads_it() {
        use serde_json::json;
        let home = tempfile::tempdir().unwrap();
        change_approvals(home.path(), |kept| kept.insert("otherComputers".into(), Value::Bool(false))).unwrap();
        change_start(home.path(), |start| start.everywhere = Some("acceptEdits".into())).unwrap();
        assert_eq!(approvals(home.path())["last"], "acceptEdits");
        change_start(home.path(), |start| start.own = Some("fullAccess".into())).unwrap();
        change_start(home.path(), |start| start.everywhere = Some("askFirst".into())).unwrap();
        let now = approvals(home.path());
        assert_eq!(Value::Object(now), json!({ "otherComputers": false, "everywhere": "askFirst", "own": "fullAccess", "last": "fullAccess", "fullAccess": true }));
        // One an older version changed since is this computer's own.
        change_approvals(home.path(), |kept| kept.insert("last".into(), json!("acceptEdits"))).unwrap();
        assert_eq!(mode(&start(home.path()).unwrap()), (Some("askFirst"), Some("acceptEdits"), "acceptEdits"));
        change_start(home.path(), |start| start.own = None).unwrap();
        assert_eq!(approvals(home.path())["last"], "askFirst");
        assert!(!approvals(home.path()).contains_key("own"));
    }
}
