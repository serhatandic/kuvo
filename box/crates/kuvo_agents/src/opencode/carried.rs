//! Keep the turn before submitting it. The server survives a crash as well as an
//! update. Only an orderly handover also needs the older turns.json snapshot.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    io,
    sync::{Arc, Mutex},
};

use kuvo_store::files;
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

#[derive(Deserialize, Serialize)]
enum Change {
    Sent(String),
    Child(ChildNote),
    Held(bool),
}

impl Change {
    fn append(self, path: &Path, state: &mut Value) -> io::Result<()> {
        let bytes = line(&self)?;
        self.apply(state, || files::append_journal_record(path, &bytes))
    }

    fn apply(self, state: &mut Value, keep: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        match self {
            Self::Sent(id) => {
                let Some(sent) = state["sent"].as_array_mut() else { return Err(io::ErrorKind::InvalidData.into()) };
                if sent.iter().any(|old| old == &id) {
                    return Ok(());
                }
                keep()?;
                sent.push(id.into());
            }
            Self::Child(child) => {
                if !state["children"].is_array() {
                    state["children"] = json!([]);
                }
                let children = state["children"].as_array_mut().expect("children");
                if let Some(previous) = children.iter_mut().find(|old| old["native"] == child.native) {
                    if previous["call"] == child.call {
                        return Ok(());
                    }
                    keep()?;
                    previous["call"] = child.call.into();
                } else {
                    keep()?;
                    children.push(json!(child));
                }
            }
            Self::Held(held) => {
                if state["held"] == held {
                    return Ok(());
                }
                keep()?;
                state["held"] = held.into();
            }
        }
        Ok(())
    }
}

fn line(record: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(record)?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn read_turn(path: &Path, session: &str) -> io::Result<TurnNote> {
    let bytes = std::fs::read(path)?;
    let mut lines = files::complete_journal_prefix(&bytes).split(|byte| *byte == b'\n').filter(|line| !line.is_empty());
    let mut note: TurnNote = serde_json::from_slice(lines.next().ok_or(io::ErrorKind::InvalidData)?)?;
    if note.session != session {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let state = note.state.as_mut().ok_or(io::ErrorKind::InvalidData)?;
    for line in lines {
        serde_json::from_slice::<Change>(line)?.apply(state, || Ok(()))?;
    }
    Ok(note)
}

impl Carried {
    /// A second crash while taking up a turn must leave the same work for the next resident.
    pub fn load(folder: &Path) -> Self {
        Self::load_for(folder, None)
    }

    pub fn load_for(folder: &Path, store: Option<&crate::session_store::SessionStore>) -> Self {
        let file = folder.join("turns.json");
        let mut turns = BTreeMap::new();
        if let Ok(entries) = std::fs::read_dir(folder) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(session) = name.to_str().and_then(|name| name.strip_prefix("turn-v1-"))
                    .and_then(|name| name.strip_suffix(".journal"))
                    .filter(|id| crate::session_store::valid_id(id)) else { continue };
                match read_turn(&entry.path(), session) {
                    Ok(note) => { turns.insert(session.to_owned(), note); }
                    Err(error) => eprintln!("Kuvo could not read OpenCode's turn in {session}: {error}"),
                }
            }
        }
        // Migrate an older handover before retiring it. A live journal includes
        // any input sent after the old snapshot was taken.
        if let Ok(bytes) = std::fs::read(&file)
            && let Ok(legacy) = serde_json::from_slice::<Vec<TurnNote>>(&bytes)
        {
            let mut saved = true;
            for note in legacy {
                if !crate::session_store::valid_id(&note.session) {
                    continue;
                }
                let path = file.with_file_name(format!("turn-v1-{}.journal", note.session));
                if let Some(current) = turns.get_mut(&note.session) {
                    if current.turn == note.turn {
                        // Either version may have taken more input after the
                        // other stopped. Keep just the missing message IDs.
                        if let (Some(state), Some(older)) = (current.state.as_mut(), note.state.as_ref())
                            && state["native"] == older["native"] && state["first"] == older["first"]
                            && state["sent"] != older["sent"]
                            && let Some(sent) = older["sent"].as_array()
                        {
                            for id in sent.iter().filter_map(Value::as_str) {
                                if let Err(error) = Change::Sent(id.to_owned()).append(&path, state) {
                                    eprintln!("Kuvo could not keep OpenCode's messages in {}: {error}", note.session);
                                    saved = false;
                                    break;
                                }
                            }
                        }
                        continue;
                    }
                    // After a rollback the older resident can have finished
                    // the journal's turn and left a different one in its place.
                    if let (Some(store), Some(turn)) = (store, note.turn.as_deref()) {
                        match store.still_open(&note.session, turn) {
                            Ok(true) => {}
                            Ok(false) => continue,
                            Err(error) => {
                                eprintln!("Kuvo could not check the open turn in {}: {error}", note.session);
                                saved = false;
                                continue;
                            }
                        }
                    }
                }
                if let Err(error) = line(&note).and_then(|bytes| files::write_atomic_confirmed(&path, &bytes)) {
                    eprintln!("Kuvo could not keep OpenCode's turn in {}: {error}", note.session);
                    saved = false;
                }
                turns.insert(note.session.clone(), note);
            }
            if saved {
                let _ = files::remove_file_synced(&file);
            }
        }
        Self { file, turns: Mutex::new(turns), left: Mutex::new(None) }
    }

    fn journal(&self, session: &str) -> PathBuf {
        self.file.with_file_name(format!("turn-v1-{session}.journal"))
    }

    fn turns(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, TurnNote>> {
        self.turns
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn all(&self) -> Vec<TurnNote> {
        self.turns().values().cloned().collect()
    }

    pub async fn begin(self: &Arc<Self>, under: Under) -> io::Result<()> {
        let carried = self.clone();
        tokio::task::spawn_blocking(move || carried.begun(&under)).await?
    }

    pub(super) fn begun(&self, under: &Under) -> io::Result<()> {
        if !crate::session_store::valid_id(&under.session) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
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
        let mut turns = self.turns();
        files::write_atomic_confirmed(&self.journal(&under.session), &line(&note)?)?;
        turns.insert(under.session.clone(), note);
        Ok(())
    }

    async fn change(self: &Arc<Self>, session: &str, change: Change) -> io::Result<()> {
        let carried = self.clone();
        let session = session.to_owned();
        tokio::task::spawn_blocking(move || {
            let mut turns = carried.turns();
            let Some(state) = turns.get_mut(&session).and_then(|note| note.state.as_mut()) else {
                return Ok(());
            };
            change.append(&carried.journal(&session), state)
        }).await?
    }

    pub async fn sent(self: &Arc<Self>, session: &str, id: &str) -> io::Result<()> {
        self.change(session, Change::Sent(id.into())).await
    }

    pub async fn child(self: &Arc<Self>, session: &str, native: &str, call: &str) -> io::Result<()> {
        self.change(session, Change::Child(ChildNote { native: native.into(), call: call.into() })).await
    }

    pub async fn moved(self: &Arc<Self>, session: &str, held: bool) -> io::Result<()> {
        self.change(session, Change::Held(held)).await
    }

    fn remove(&self, turns: &mut BTreeMap<String, TurnNote>, session: &str) {
        if turns.remove(session).is_some() && let Err(error) = files::remove_file_synced(&self.journal(session)) {
            eprintln!("Kuvo could not remove OpenCode's turn in {session}: {error}");
        }
    }

    pub fn ended(&self, session: &str) {
        self.remove(&mut self.turns(), session);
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
            self.remove(&mut turns, session);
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
        for session in self.turns().keys() {
            let _ = files::remove_file_synced(&self.journal(session));
        }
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

    #[tokio::test]
    async fn a_crash_before_handover_keeps_each_live_turn_until_its_end() {
        let folder = tempfile::tempdir().unwrap();
        let start = |held| Under {
            session: if held { "ses_held" } else { "ses_shared" }.into(),
            turn: "msg_first".into(), native: "ses_native".into(), directory: "/work".into(),
            first: "msg_first".into(), sent: vec!["msg_first".into()], compact: false, children: vec![], held,
        };
        let running = Arc::new(Carried::load(folder.path()));
        for held in [true, false] {
            let turn = start(held);
            running.begun(&turn).unwrap();
            running.sent(&turn.session, "msg_more").await.unwrap();
            running.child(&turn.session, "ses_child", "call").await.unwrap();
        }
        // The last append was cut before the newline.
        use std::io::Write;
        std::fs::OpenOptions::new().append(true).open(running.journal("ses_held"))
            .unwrap().write_all(br#"{"Sent":"cut"#).unwrap();
        drop(running);
        let next = Carried::load(folder.path());
        assert_eq!(next.all().len(), 2);
        next.finished("ses_shared", "msg_first");
        next.finished("ses_held", "msg_old");
        drop(next);
        let again = Carried::load(folder.path());
        let notes = again.all();
        assert_eq!(notes.len(), 1);
        let left = Under::of(&notes[0]).unwrap();
        assert!(left.held);
        assert_eq!(left.sent, ["msg_first", "msg_more"]);
        assert_eq!(left.children[0].call, "call");
        again.ended("ses_held");
        assert!(Carried::load(folder.path()).all().is_empty());
    }

    #[tokio::test]
    async fn a_handover_after_rollback_and_a_live_journal_are_matched_to_the_open_turn() {
        let folder = tempfile::tempdir().unwrap();
        let store = crate::session_store::SessionStore::new(folder.path().join("sessions"));
        let id = "ses_rollback";
        store.create(json!({"id":id, "location":{"directory":folder.path()}}).as_object().unwrap().clone()).await.unwrap();
        store.write_messages(id, vec![
            json!({"type":"user","id":"msg_old","text":"first"}),
            json!({"type":"idle","id":"msg_end","outcome":"succeeded"}),
            json!({"type":"user","id":"msg_new","text":"next"}),
        ]).await.unwrap();
        let turn = |first: &str| Under {
            session: id.into(), turn: first.into(), native: id.into(), directory: "/work".into(),
            first: first.into(), sent: vec![first.into()], compact: false, children: vec![], held: false,
        };
        for (journal, snapshot) in [("msg_old", "msg_new"), ("msg_new", "msg_old")] {
            let running = Carried::load(folder.path());
            running.begun(&turn(snapshot)).unwrap();
            running.keep().unwrap();
            running.begun(&turn(journal)).unwrap();
            let next = Carried::load_for(folder.path(), Some(&store));
            assert_eq!(next.all()[0].turn.as_deref(), Some("msg_new"));
            assert_eq!(Carried::load(folder.path()).all()[0].turn.as_deref(), Some("msg_new"));
        }
    }

    #[tokio::test]
    async fn the_same_turn_after_rollback_keeps_steers_from_both_versions_once() {
        let folder = tempfile::tempdir().unwrap();
        let carried = Arc::new(Carried::load(folder.path()));
        carried.begun(&Under {
            session: "ses_a".into(), turn: "msg_1".into(), native: "ses_a".into(), directory: "/work".into(),
            first: "msg_1".into(), sent: vec!["msg_1".into()], compact: false, children: vec![], held: false,
        }).unwrap();
        carried.sent("ses_a", "msg_2").await.unwrap();
        let mut legacy = carried.all();
        legacy[0].state.as_mut().unwrap()["sent"] = json!(["msg_1", "msg_3"]);
        std::fs::write(&carried.file, serde_json::to_vec(&legacy).unwrap()).unwrap();
        for _ in 0..2 {
            let next = Carried::load(folder.path());
            assert_eq!(Under::of(&next.all()[0]).unwrap().sent, ["msg_1", "msg_2", "msg_3"]);
            assert!(!next.file.exists());
        }
    }

    #[tokio::test]
    async fn an_older_handover_survives_another_crash_until_the_turn_ends() {
        let folder = tempfile::tempdir().unwrap();
        let carried = Arc::new(Carried::load(folder.path()));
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
        }).unwrap();
        carried.sent("ses_a", "msg_2").await.unwrap();
        carried.keep().unwrap();
        // The older resident only left turns.json.
        files::remove_file_synced(&carried.journal("ses_a")).unwrap();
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
        assert!(!folder.path().join("turns.json").exists());
        assert_eq!(Carried::load(folder.path()).all().len(), 1);
        next.ended("ses_a");
        assert!(next.all().is_empty());
    }
}
