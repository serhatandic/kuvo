//! Lines are kept in the messages' database (`kuvo_store::messages`). A Kuvo from before it (0.7.2
//! and the first betas of 0.8.0) kept each in its conversation's `agent.json`. Those are taken in
//! once, and while an update is on trial each file is written just before the database is: the
//! Kuvo it may go back to finds all that waits, and after it ran its file says what still does.
//!
//! COMPAT(2027-03-11): the files, but not `Line`'s JSON, which a move carries. They go when no
//! supported upgrade or rollback has a Kuvo without the database.

use super::{Admission, Line};
use crate::{
    inbox::{Input, StartState},
    session_store::{SessionHeader, read_agent, slots, valid_id},
};
use kuvo_store::{
    files,
    kuvo_updates::on_trial,
    messages::{self, Messages, line::{self as rows, Message, Of, State}},
    sqlite::Error,
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

/// What `agent.json` can have of a line. (0.7.2 has `inbox` alone. BETA ONLY: the rest, though
/// `cancelledPromptHandoffs` and `unreadInputs` are also in what a move carries.)
const FILED: [&str; 7] = [
    "inbox", "inboxHeld", "inboxInTurn", "cancelledPromptHandoffs", "unreadInputs", "starting", COMPLETIONS,
];
const COMPLETIONS: &str = "nativeCompletionAdmissions";
const FILES_READ: &str = "files-read";

/// What's kept of a line beside its messages.
#[derive(Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Whole {
    #[serde(skip_serializing_if = "Map::is_empty")]
    cancelled_handoffs: Map<String, Value>,
    /// The digest of what its file has of the line, where it's the same as here. A file with
    /// anything else says what waits: it was written later, by this Kuvo or an earlier one. (Two
    /// while the line is taken out of the file.)
    #[serde(skip_serializing_if = "Vec::is_empty")]
    filed: Vec<String>,
    /// Its file couldn't be read: what waits isn't known until it can be.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    unread: bool,
}

#[derive(Clone)]
pub(in crate::session_store) struct KeptLines {
    home: PathBuf,
    root: PathBuf,
    /// All but `of` and `home` go through `messages`, which first has what's in files.
    database: Arc<Messages>,
    files_read: Arc<Mutex<bool>>,
}

fn unreadable(error: serde_json::Error) -> Error {
    io::Error::new(ErrorKind::InvalidData, error).into()
}

fn digest(filed: &Map<String, Value>) -> String {
    let line: Map<_, _> = filed.iter()
        .filter(|(key, _)| FILED.contains(&key.as_str()) && *key != COMPLETIONS)
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    hex::encode(Sha256::digest(Value::Object(line).to_string()))
}

impl Line {
    fn is_empty(&self) -> bool {
        *self == Self { completions: self.completions.clone(), queue: self.queue.clone(), ..Self::default() }
    }

    /// Takes the line out of what `agent.json` holds.
    pub(in crate::session_store) fn take_from(agent: &mut Map<String, Value>) -> io::Result<Self> {
        let filed: Map<_, _> = FILED.iter().filter_map(|key| Some(((*key).to_owned(), agent.shift_remove(*key)?))).collect();
        serde_json::from_value(filed.into()).map_err(|error| io::Error::new(ErrorKind::InvalidData, error))
    }

    /// Puts the line in what `agent.json` holds, in place of the one there. A message whose turn is
    /// starting still waits in it, marked: an earlier Kuvo begins it again where its agent hasn't
    /// got it, though it's in the conversation.
    pub(in crate::session_store) fn put_in(&self, agent: &mut Map<String, Value>) -> io::Result<()> {
        for key in FILED.into_iter().filter(|key| *key != COMPLETIONS) {
            agent.shift_remove(key);
        }
        if !self.completions.is_empty()
            && let Value::Array(admitted) = agent.entry(COMPLETIONS).or_insert_with(|| Value::Array(Vec::new()))
        {
            admitted.extend(self.completions.iter().cloned().map(Value::String));
        }
        let mut line = self.clone();
        line.take_start_back();
        for input in line.inputs.iter_mut().filter(|input| input.starts.is_some()) {
            input.start_state.get_or_insert(StartState::Preparing);
        }
        if let Value::Object(filed) = serde_json::to_value(line)? {
            agent.extend(filed);
        }
        Ok(())
    }

    /// Notes in what `agent.json` holds which agents read these partway through their turns: a
    /// handover later doesn't give them those again.
    fn note_seen(&self, folder: &Path, header: &SessionHeader, agent: &mut Map<String, Value>) -> io::Result<()> {
        if self.seen.is_empty() {
            return Ok(());
        }
        let threads = slots(folder, header, agent)?;
        for (provider, input) in &self.seen {
            let Some(slot) = threads.get_mut(provider).and_then(Value::as_object_mut) else { continue };
            // Its turn ended first, with it missed: the agent never got it.
            if let Some(Value::Array(missed)) = slot.get_mut("missedSteers")
                && let Some(at) = missed.iter().position(|id| id == input.as_str())
            {
                missed.remove(at);
                if missed.is_empty() {
                    slot.remove("missedSteers");
                }
                continue;
            }
            let seen = slot.entry("seenSteers").or_insert_with(|| Value::Array(Vec::new()));
            if let Value::Array(seen) = seen
                && !seen.iter().any(|id| id == input.as_str())
            {
                seen.push(Value::String(input.clone()));
            }
        }
        Ok(())
    }
}

fn write(folder: &Path, agent: &Map<String, Value>) -> io::Result<()> {
    files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(agent)?)
}

/// The line as it's kept, and what's kept beside it.
fn load(db: &Connection, session: &str) -> Result<(Line, Whole), Error> {
    let mut whole: Whole = rows::whole(db, Of::Line, session)?.map(|json| serde_json::from_str(&json)).transpose().map_err(unreadable)?.unwrap_or_default();
    let mut line = Line {
        queue: Admission {
            keeps: !rows::messages(db, Of::Queue, session)?.is_empty(),
            ..rows::whole(db, Of::Queue, session)?.map(|json| serde_json::from_str(&json)).transpose().map_err(unreadable)?.unwrap_or_default()
        },
        cancelled_handoffs: std::mem::take(&mut whole.cancelled_handoffs),
        ..Line::default()
    };
    for message in rows::messages(db, Of::Line, session)? {
        let input: Input = serde_json::from_str(&message.input).map_err(unreadable)?;
        match message.state {
            State::Starting => line.starting = Some(input),
            State::Unread => line.unread.push(input),
            _ => line.inputs.push(input),
        }
    }
    Ok((line, whole))
}

/// `on_trial`: its file has the same.
fn save(db: &Connection, session: &str, line: &Line, mut whole: Whole, on_trial: bool) -> Result<(), Error> {
    let mut messages = Vec::new();
    let mut ids = HashSet::new();
    let states = line.starting.iter().map(|input| (input, State::Starting))
        .chain(line.inputs.iter().map(|input| (input, State::Waiting)))
        .chain(line.unread.iter().map(|input| (input, State::Unread)));
    for (input, state) in states {
        // (One message is in one place. One that starts a turn doesn't wait too.)
        if ids.insert(&input.id) {
            messages.push(Message { id: input.id.clone(), state, input: serde_json::to_string(input).map_err(unreadable)? });
        }
    }
    rows::set_messages(db, Of::Line, session, &messages, &line.sent)?;
    for completion in &line.completions {
        rows::note(db, session, completion)?;
    }
    if on_trial {
        let mut filed = Map::new();
        line.put_in(&mut filed)?;
        whole.filed = vec![digest(&filed)];
    }
    whole.cancelled_handoffs.clone_from(&line.cancelled_handoffs);
    set_whole(db, session, &whole)
}

fn set_whole(db: &Connection, session: &str, whole: &Whole) -> Result<(), Error> {
    let json = (*whole != Whole::default()).then(|| serde_json::to_string(whole)).transpose().map_err(unreadable)?;
    rows::set_whole(db, Of::Line, session, json.as_deref())
}

impl KeptLines {
    pub(in crate::session_store) fn of(root: &Path) -> Self {
        let home = if root.ends_with("agents/sessions") { root.ancestors().nth(2) } else { None }.unwrap_or(root).to_owned();
        Self { database: Messages::of(&home), home, root: root.to_owned(), files_read: Arc::default() }
    }

    fn messages(&self) -> io::Result<&Messages> {
        let mut read = self.files_read.lock().unwrap_or_else(PoisonError::into_inner);
        if !*read {
            self.take_in()?;
            *read = true;
        }
        Ok(&self.database)
    }

    pub(super) fn home(&self) -> &Path {
        &self.home
    }

    /// Its caller has the conversation (`mutate_existing_with_access`), for the file.
    pub(super) fn edit<T: Send + 'static>(
        &self,
        session: &str,
        folder: &Path,
        header: SessionHeader,
        about: Option<String>,
        change: impl FnOnce(&mut Line, bool) -> (T, bool) + Send + 'static,
    ) -> io::Result<(T, bool)> {
        let (id, folder, trial) = (session.to_owned(), folder.to_owned(), on_trial(&self.home));
        let edited = self.messages()?.change_blocking(move |db| {
            let (mut line, mut whole) = load(db, &id)?;
            if whole.unread {
                line = Line::take_from(&mut read_agent(&folder)?)?;
                whole.unread = false;
            }
            line.child = header.parent().is_some();
            let known = about.map(|about| rows::known(db, &id, &about)).transpose()?.unwrap_or_default();
            let (value, changed) = change(&mut line, known);
            if changed {
                if trial || !line.seen.is_empty() {
                    let mut agent = read_agent(&folder)?;
                    line.note_seen(&folder, &header, &mut agent)?;
                    if trial {
                        line.put_in(&mut agent)?;
                    }
                    write(&folder, &agent)?;
                    #[cfg(debug_assertions)]
                    kuvo_store::test_stop::at("line-filed");
                }
                save(db, &id, &line, whole, trial)?;
            }
            Ok((value, changed))
        })?;
        #[cfg(debug_assertions)]
        if edited.1 {
            kuvo_store::test_stop::at("line-saved");
        }
        Ok(edited)
    }

    /// None where its file has yet to be read.
    pub(in crate::session_store) fn read(&self, session: &str) -> io::Result<Option<Line>> {
        let id = session.to_owned();
        self.messages()?.read_blocking(move |db| Ok(Some(load(db, &id)?).filter(|(_, whole)| !whole.unread).map(|(line, _)| line)))
    }

    /// Replaces a line whole. Its caller has the conversation.
    pub(in crate::session_store) fn set(&self, session: &str, folder: &Path, line: Line) -> io::Result<()> {
        let trial = on_trial(&self.home);
        if trial {
            let mut agent = read_agent(folder)?;
            line.put_in(&mut agent)?;
            write(folder, &agent)?;
        }
        self.put(session.to_owned(), line, trial)
    }

    /// Takes in the line of a conversation that arrives, from the `agent.json` it's about to have.
    pub(in crate::session_store) fn arrives(&self, session: &str, agent: &mut Map<String, Value>) -> io::Result<()> {
        let line = Line::take_from(agent)?;
        let trial = on_trial(&self.home);
        if trial {
            line.put_in(agent)?;
        }
        self.put(session.to_owned(), line, trial)
    }

    fn put(&self, id: String, line: Line, trial: bool) -> io::Result<()> {
        self.messages()?.change_blocking(move |db| {
            let (_, whole) = load(db, &id)?;
            save(db, &id, &line, Whole { unread: false, ..whole }, trial)
        })
    }

    pub(in crate::session_store) fn forget(&self, session: &str) -> io::Result<()> {
        let id = session.to_owned();
        self.messages()?.change_blocking(move |db| rows::forget(db, &id))
    }

    /// Takes in the lines an earlier Kuvo kept in files: the first time, and again as each update
    /// is tried, as the one before may have run since.
    fn take_in(&self) -> io::Result<()> {
        let read_before = self.database.read_blocking(|db| messages::state(db, FILES_READ))?.is_some();
        if read_before && !on_trial(&self.home) {
            return Ok(());
        }
        let entries = match std::fs::read_dir(&self.root) {
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            entries => Some(entries?),
        };
        let mut filed = Vec::new();
        for entry in entries.into_iter().flatten() {
            let entry = entry?;
            let Some(id) = entry.file_name().to_str().filter(|id| valid_id(id)).map(str::to_owned) else { continue };
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let read = read_agent(&entry.path()).and_then(|mut agent| Ok((digest(&agent), Line::take_from(&mut agent)?)));
            if let Err(error) = &read {
                eprintln!("Kuvo could not read what waits in {id}: {error}");
            }
            filed.push((id, read.ok()));
        }
        self.database.change_blocking(move |db| {
            for (id, read) in filed {
                let (here, mut whole) = load(db, &id)?;
                let Some((digest, mut line)) = read else {
                    if !read_before {
                        set_whole(db, &id, &Whole { unread: true, ..Whole::default() })?;
                    }
                    continue;
                };
                for completion in std::mem::take(&mut line.completions) {
                    rows::note(db, &id, &completion)?;
                }
                if whole.filed.contains(&digest) || (line.is_empty() && whole.filed.is_empty()) {
                    continue;
                }
                if whole.filed.len() == 1 || here.is_empty() {
                    // (What waited here and doesn't there was sent by that Kuvo, or taken out.)
                    line.sent = here.inputs.into_iter().map(|input| input.id).collect();
                    whole.filed = vec![digest];
                } else {
                    // Its file had nothing of what waits here, so that Kuvo knew nothing of it.
                    let mut both = here;
                    for input in line.inputs {
                        if !rows::known(db, &id, &input.id)? {
                            both.inputs.push(input);
                        }
                    }
                    line = both;
                }
                whole.unread = false;
                save(db, &id, &line, whole, false)?;
            }
            messages::set_state(db, FILES_READ, "true")
        })
    }

    /// The conversations whose files have a line, once no update is on trial.
    pub(in crate::session_store) fn filed(&self) -> io::Result<Vec<String>> {
        let lines = self.messages()?.read_blocking(|db| rows::wholes(db, Of::Line))?;
        Ok(lines.into_iter().filter(|(_, json)| serde_json::from_str::<Whole>(json).is_ok_and(|whole| !whole.filed.is_empty())).map(|(id, _)| id).collect())
    }

    /// Takes the line out of a conversation's file: a Kuvo from before the database that's
    /// installed by hand later finds nothing there to send again.
    pub(in crate::session_store) fn unfile(&self, session: &str, folder: &Path) -> io::Result<()> {
        let mut agent = read_agent(folder)?;
        let had = digest(&agent);
        Line::take_from(&mut agent)?;
        self.note_filed(session, vec![had, digest(&agent)])?;
        write(folder, &agent)?;
        self.note_filed(session, Vec::new())
    }

    fn note_filed(&self, session: &str, filed: Vec<String>) -> io::Result<()> {
        let id = session.to_owned();
        self.messages()?.change_blocking(move |db| {
            let (line, whole) = load(db, &id)?;
            save(db, &id, &line, Whole { filed, ..whole }, false)
        })
    }
}

#[cfg(test)]
mod tests;
