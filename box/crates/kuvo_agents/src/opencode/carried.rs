//! OpenCode's turns under way, carried to the next resident: its server goes on through an update,
//! and so do they. The resident making way leaves them in `run/agents/opencode/turns.json`; the
//! next takes them up from there, once.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Mutex,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::hold::TurnNote;

pub(super) struct Carried {
    file: PathBuf,
    turns: Mutex<BTreeMap<String, TurnNote>>,
    /// What this resident last left in `file`, if anything.
    left: Mutex<Option<Vec<u8>>>,
}

/// What a turn under way needs to go on in the next resident.
pub(super) struct Under {
    pub session: String,
    pub turn: String,
    pub native: String,
    /// The folder it works in, as OpenCode knows the session by.
    pub directory: String,
    /// It runs on the server for held projects.
    pub held: bool,
    /// The message that began it, and those handed to it since.
    pub first: String,
    pub sent: Vec<String>,
    pub compact: bool,
    pub children: Vec<ChildNote>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct ChildNote {
    pub native: String,
    pub call: String,
}

impl Carried {
    /// The turns the last resident left, taken up once.
    pub fn load(folder: &Path) -> Self {
        let file = folder.join("turns.json");
        let turns = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Vec<TurnNote>>(&bytes).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|note| (note.session.clone(), note))
            .collect();
        let _ = kuvo_store::files::remove_file_synced(&file);
        Self {
            file,
            turns: Mutex::new(turns),
            left: Mutex::new(None),
        }
    }

    fn turns(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, TurnNote>> {
        self.turns
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn all(&self) -> Vec<TurnNote> {
        self.turns().values().cloned().collect()
    }

    pub fn begun(&self, under: &Under) {
        let note = TurnNote {
            session: under.session.clone(),
            from: 0,
            replay_gap: false,
            turn: Some(under.turn.clone()),
            request: None,
            earlier: Vec::new(),
            sent_at: None,
            state: Some(json!({
                "native": under.native, "directory": under.directory, "held": under.held, "first": under.first, "sent": under.sent, "compact": under.compact, "children": under.children,
            })),
        };
        self.turns().insert(under.session.clone(), note);
    }

    /// Another message handed to the turn under way in `session`.
    pub fn sent(&self, session: &str, id: &str) {
        if let Some(state) = self
            .turns()
            .get_mut(session)
            .and_then(|note| note.state.as_mut())
            && let Some(sent) = state["sent"].as_array_mut()
        {
            sent.push(id.into());
        }
    }

    pub fn child(&self, session: &str, native: &str, call: &str) {
        let mut turns = self.turns();
        let Some(state) = turns.get_mut(session).and_then(|note| note.state.as_mut()) else {
            return;
        };
        let mut children: Vec<ChildNote> =
            serde_json::from_value(state["children"].clone()).unwrap_or_default();
        if let Some(child) = children.iter_mut().find(|child| child.native == native) {
            child.call = call.into();
        } else {
            children.push(ChildNote {
                native: native.into(),
                call: call.into(),
            });
        }
        state["children"] = json!(children);
    }

    /// Its turn ended here: nothing to carry.
    pub fn ended(&self, session: &str) {
        self.turns().remove(session);
    }

    /// The turn that began with the message `first` ended here, its end told: nothing to carry,
    /// unless the next turn in `session` began meanwhile.
    pub fn finished(&self, session: &str, first: &str) {
        let mut turns = self.turns();
        if turns
            .get(session)
            .and_then(|note| note.state.as_ref())
            .is_some_and(|state| state["first"] == first)
        {
            turns.remove(session);
        }
    }

    /// Left for the next resident (none left by an earlier call, of turns that ended since). The
    /// same notes as last time aren't written again.
    pub fn keep(&self) -> std::io::Result<()> {
        let turns = self.all();
        let mut left = self.left.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if turns.is_empty() {
            kuvo_store::files::remove_file_synced(&self.file)?;
            *left = None;
            return Ok(());
        }
        let bytes = serde_json::to_vec(&turns)?;
        if left.as_ref() == Some(&bytes) {
            return Ok(());
        }
        if let Some(folder) = self.file.parent() {
            kuvo_store::files::private_folder(folder)?;
        }
        kuvo_store::files::write_atomic(&self.file, &bytes)?;
        *left = Some(bytes);
        Ok(())
    }

    /// No resident follows this one: nothing is left for one.
    pub fn forget(&self) {
        let mut left = self.left.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Err(error) = kuvo_store::files::remove_file_synced(&self.file) {
            eprintln!("Kuvo could not remove OpenCode's turns left for an update: {error}");
        }
        *left = None;
    }
}

impl Under {
    /// A carried turn's, as its note says.
    pub fn of(note: &TurnNote) -> Option<Self> {
        let state = note.state.as_ref()?;
        let text = |key: &str| state[key].as_str().map(str::to_owned);
        Some(Self {
            session: note.session.clone(),
            turn: note.turn.clone()?,
            native: text("native")?,
            directory: text("directory")?,
            held: state["held"] == true,
            first: text("first")?,
            sent: state["sent"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            compact: state["compact"] == true,
            children: serde_json::from_value(state["children"].clone()).unwrap_or_default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_under_way_is_left_for_the_next_resident_once() {
        let folder = tempfile::tempdir().unwrap();
        let carried = Carried::load(folder.path());
        carried.begun(&Under {
            session: "ses_a".into(),
            turn: "msg_1".into(),
            native: "ses_a".into(),
            directory: "/work".into(),
            held: true,
            first: "msg_1".into(),
            sent: vec!["msg_1".into()],
            compact: false,
            children: vec![],
        });
        carried.sent("ses_a", "msg_2");
        carried.keep().unwrap();
        let next = Carried::load(folder.path());
        let notes = next.all();
        assert_eq!(notes.len(), 1);
        let note = &notes[0];
        let under = Under::of(note).unwrap();
        assert_eq!(
            (under.turn.as_str(), under.sent),
            ("msg_1", vec!["msg_1".to_owned(), "msg_2".to_owned()])
        );
        assert!(under.held);
        assert!(
            Carried::load(folder.path()).all().is_empty(),
            "taken up once"
        );
        next.ended("ses_a");
        assert!(next.all().is_empty());
    }
}
