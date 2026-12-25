//! What a new session on this computer starts with where nothing says: its coding agent and how
//! hard its model thinks, and its mode ([`Start`], kept with this computer's other approvals).

use std::{io, path::Path};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::settings_store::{self, APPROVAL, NEW_SESSIONS};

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
    of(settings_store::read(home, NEW_SESSIONS)?)
}

fn of(kept: Map<String, Value>) -> io::Result<NewSessions> {
    Ok(serde_json::from_value(Value::Object(kept))?)
}

pub(crate) fn checked(kept: Map<String, Value>) -> io::Result<Map<String, Value>> {
    of(kept.clone()).map(|_| kept)
}

/// Changes what's kept; unreadable records stay untouched.
pub fn change(home: &Path, edit: impl FnOnce(&mut NewSessions)) -> io::Result<()> {
    settings_store::change(home, NEW_SESSIONS, |kept| {
        let mut chosen = of(kept.clone())?;
        edit(&mut chosen);
        if let Value::Object(fields) = serde_json::to_value(&chosen)? {
            *kept = fields;
        }
        Ok(())
    })
}

/// The model's thinking level for `level`, of the ones it offers (`efforts`, least first): the
/// same one, or its most for `highest`; none where it offers no such level.
pub fn thinking_for(level: &str, efforts: &[String]) -> Option<String> {
    match level {
        "highest" => efforts.last().cloned(),
        level => efforts.iter().find(|effort| effort.as_str() == level).cloned(),
    }
}

/// Read approvals for a change, distinguishing none from a failed read.
pub fn read_approvals(home: &Path) -> io::Result<Map<String, Value>> {
    checked_approvals(settings_store::read(home, APPROVAL)?)
}

pub(crate) fn checked_approvals(kept: Map<String, Value>) -> io::Result<Map<String, Value>> {
    if ["fullAccess", "otherComputers"].iter().any(|key| kept.get(*key).is_some_and(|value| !value.is_boolean()))
        || kept.get("last").is_some_and(|value| !value.is_string())
        || ["everywhere", "own"].iter().any(|key| kept.get(*key).is_some_and(|value| !value.is_string() && !value.is_null()))
        || kept.get("since").is_some_and(|value| !value.is_number())
    {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "these aren't approvals"));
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

/// Why what somebody may do here isn't changed in an update's first minutes.
pub(crate) const UPDATING: &str = "Kuvo is still checking its update on this computer. Try again in a few minutes.";

/// Changes the approvals. While an update can still be taken back to a version that wouldn't know
/// of the change, one is refused: made stricter, it would be loose again and nobody told. Only
/// Full Access where nobody has said yet is confirmed then too (a new bot has it): lost, it asks.
pub fn change_approvals<T>(home: &Path, change: impl FnOnce(&mut Map<String, Value>) -> T) -> io::Result<T> {
    let can_be_lost = settings_store::can_be_lost(home);
    settings_store::change(home, APPROVAL, |kept| {
        let mut now = checked_approvals(kept.clone())?;
        let made = change(&mut now);
        let allows = |kept: &Map<String, Value>| (Start::of(kept), kept.get(FULL).cloned(), kept.get("otherComputers").cloned());
        let mut confirmed = kept.clone();
        confirmed.entry(FULL).or_insert(Value::Bool(true));
        // (What `last` comes to can follow from it: how sessions start is then the same.)
        let only_confirmed = (Start::of(kept), confirmed.get(FULL), kept.get("otherComputers")) == (Start::of(&now), now.get(FULL), now.get("otherComputers"));
        if can_be_lost && !only_confirmed && allows(kept) != allows(&now) {
            return Err(io::Error::new(io::ErrorKind::ResourceBusy, UPDATING));
        }
        *kept = now;
        Ok(made)
    })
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
        let file = home.path().join("box/new-sessions.json");
        crate::files::write_atomic(&file, b"{unreadable").unwrap();
        assert!(change(home.path(), |chosen| chosen.agent = Some("codex-cli".into())).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"{unreadable");
        crate::files::write_atomic(&file, br#"{"agent":"codex-cli","thinking":"high"}"#).unwrap();
        change(home.path(), |chosen| chosen.thinking = Some("low".into())).unwrap();
        assert_eq!(read(home.path()), NewSessions { agent: Some("codex-cli".into()), thinking: Some("low".into()), last: None });
    }

    #[test]
    fn what_was_chosen_is_kept_until_its_taken_back() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(read(home.path()), NewSessions::default());
        let chosen = NewSessions { agent: Some("codex-cli".into()), thinking: Some("high".into()), last: None };
        change(home.path(), |kept| *kept = chosen.clone()).unwrap();
        assert_eq!(read(home.path()), chosen);
        change(home.path(), |kept| *kept = NewSessions::default()).unwrap();
        assert_eq!(settings_store::read(home.path(), NEW_SESSIONS).unwrap(), Map::new());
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
