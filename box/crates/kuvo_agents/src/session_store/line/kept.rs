//! Lines are kept in the messages' database (`kuvo_store::messages`). A Kuvo from before it (0.7.2
//! and the first betas of 0.8.0) kept each in its conversation's `agent.json`. Those are taken in
//! once. While an update is on trial each file is written just after the database is, before
//! anything goes on from there: the Kuvo it may go back to finds all that waits. What that one did
//! is taken in from its files as the next update is tried. In between only this Kuvo ran, and what
//! the database has holds.
//!
//! COMPAT(2027-03-11): the files, but not `Line`'s JSON, which a move carries. They go when no
//! supported upgrade or rollback has a Kuvo without the database.

use super::{Admission, Line, Resolution};
use crate::session_store::handover::receipts;
use crate::{
    inbox::{IfAbsent, Input, StartState},
    session_store::{SessionHeader, read_agent, read_row, slots, valid_id},
};
use kuvo_store::{
    files,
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
/// The trial the files were last read for, or `ONCE`.
const FILES_READ: &str = "files-read";
const ONCE: &str = "true";

/// What's kept of a line beside its messages.
#[derive(Default, Deserialize, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct Whole {
    #[serde(skip_serializing_if = "Map::is_empty")]
    cancelled_handoffs: Map<String, Value>,
    /// The digest of what its file has of the line, as last written here. One with anything else
    /// was written by an earlier Kuvo. (Two while the line is taken out of the file.)
    #[serde(skip_serializing_if = "Vec::is_empty")]
    filed: Vec<String>,
    /// What's here is newer than what its file has. (`messages::beta_queue` looks for it.)
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    behind: bool,
    /// While it's `behind`: the messages its file has.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    in_file: Vec<String>,
    /// Finished commands' messages taken in since its file was written, which says so of each.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    completions: Vec<String>,
    /// Its file couldn't be read: what waits isn't known until it can be.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    unread: bool,
}

#[derive(Clone)]
pub(in crate::session_store) struct KeptLines {
    root: PathBuf,
    /// What's read or changed goes through `messages`, which first has what's in files.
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

impl Whole {
    /// `line`, as it was up to now, is about to change here first, and then in its file.
    fn falls_behind(&mut self, line: &Line) {
        if !self.behind && self.filed.len() == 1 {
            self.in_file = line.starting.iter().chain(&line.inputs).chain(&line.unread).map(|input| input.id.clone()).collect();
        }
        self.behind = true;
    }
}

impl Line {
    fn has(&self, id: &str) -> bool {
        self.starting.iter().chain(&self.inputs).chain(&self.unread).any(|input| input.id == id)
    }

    /// Whether its agent may have it to begin a turn.
    fn handed(&self, id: &str) -> bool {
        self.starting.iter().chain(&self.inputs).any(|input| input.id == id
            && (input.start_state == Some(StartState::Handing) || input.starts.as_ref().is_some_and(|start| !start.handed.is_empty())))
    }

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

    /// As `put_in`, for the computer it moves to, whose Kuvo may be an earlier one: that one begins
    /// again whatever has a start, and only a start that may be begun again keeps it.
    pub(in crate::session_store) fn put_in_to_move(&self, agent: &mut Map<String, Value>) -> io::Result<()> {
        let mut line = self.clone();
        line.take_start_back();
        for input in &mut line.inputs {
            input.starts.take_if(|start| start.if_absent != IfAbsent::Retry);
        }
        line.put_in(agent)
    }

    /// This runs with both the conversation and its queue edit held.
    /// If the receipt cannot be saved, neither release the input nor
    /// authorize the native write.
    fn save_outcomes(&mut self, folder: &Path, header: &SessionHeader) -> io::Result<()> {
        if self.outcomes.is_empty() {
            return Ok(());
        }
        let mut agent = read_agent(folder)?;
        let mut changed = false;
        for (id, outcome) in std::mem::take(&mut self.outcomes) {
            if matches!(outcome, Resolution::NotSent(_))
                && !read_row(folder, &id)?.is_some_and(|row| row["type"] == "user")
            {
                // Stop before staging: the original input still owns it.
                continue;
            }
            // A staged start already has its transcript row. Keeping a
            // second, ordinary queue entry would block the next idle send
            // after a crash before leave_line.
            if matches!(outcome, Resolution::NotSent(super::Proof::BeforeWrite))
                && self.find(&id).is_some_and(|input| input.starts.is_none()
                    && input.start_state.is_none() && input.steer_receipt.is_none())
            {
                self.take(&id);
                self.sent.push(id.clone());
            }
            if let Resolution::Received { provider, .. } = &outcome {
                changed = true;
                if !Self::note_seen(folder, header, &mut agent, provider, &id)? {
                    // The turn explicitly declined this steer before the
                    // late acknowledgement of its transport arrived.
                    continue;
                }
            }
            if let Resolution::Unknown(start) = &outcome
                && start.carrier.is_some()
            {
                // Guard the late write under the conversation lock.
                if receipts::owed(&agent, &id) {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                for carried in receipts::carried(&agent, &id) {
                    if self.find(&carried).is_some() {
                        return Err(io::ErrorKind::Interrupted.into());
                    }
                    let row = read_row(folder, &carried)?.ok_or(io::ErrorKind::NotFound)?;
                    let files = row["files"].as_array().into_iter().flatten()
                        .filter_map(crate::session_store::sent_file).collect();
                    let mut input = Input::new(carried, row["text"].as_str().unwrap_or_default().to_owned(),
                        files, crate::inbox::Delivery::Steer);
                    input.metadata = row["metadata"].as_object().cloned();
                    input.held = true;
                    input.start_state = Some(StartState::Handing);
                    input.starts = Some(start.clone());
                    self.inputs.push(input);
                }
            }
            changed |= receipts::settle(&mut agent, &id, &outcome);
        }
        if changed {
            write(folder, &agent)?;
        }
        Ok(())
    }

    /// An explicit refusal takes precedence over a late transport acknowledgement.
    fn note_seen(
        folder: &Path, header: &SessionHeader, agent: &mut Map<String, Value>, provider: &str, input: &str,
    ) -> io::Result<bool> {
        let threads = slots(folder, header, agent)?;
        let Some(slot) = threads.get_mut(provider).and_then(Value::as_object_mut) else { return Ok(true) };
        if let Some(Value::Array(missed)) = slot.get_mut("missedSteers")
            && let Some(at) = missed.iter().position(|id| id == input)
        {
            missed.remove(at);
            if missed.is_empty() {
                slot.remove("missedSteers");
            }
            return Ok(false);
        }
        receipts::seen_steer(slot, input);
        Ok(true)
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

fn save(db: &Connection, session: &str, line: &Line, mut whole: Whole, arrived: Option<i64>) -> Result<(), Error> {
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
    rows::set_messages_at(db, Of::Line, session, &messages, &line.sent, arrived)?;
    for completion in &line.completions {
        rows::note(db, session, completion)?;
    }
    whole.cancelled_handoffs.clone_from(&line.cancelled_handoffs);
    if !whole.behind {
        whole.in_file.clear();
    }
    set_whole(db, session, &whole)
}

/// Writes the line as it's saved to its file, where that's behind. Its caller has the conversation.
fn file_behind(db: &Connection, session: &str, folder: &Path) -> Result<(), Error> {
    let (mut line, mut whole) = load(db, session)?;
    if !whole.behind {
        return Ok(());
    }
    line.completions = std::mem::take(&mut whole.completions);
    #[cfg(debug_assertions)]
    kuvo_store::test_stop::at("line-kept");
    let mut agent = read_agent(folder)?;
    line.put_in(&mut agent)?;
    write(folder, &agent)?;
    #[cfg(debug_assertions)]
    kuvo_store::test_stop::at("line-filed");
    save(db, session, &line, Whole { filed: vec![digest(&agent)], behind: false, ..whole }, None)
}

/// The line that waits after an earlier Kuvo went on from a file that was behind: what its file
/// has, but not what left the line here since; and what only this line has, unless the file had it:
/// then that Kuvo sent it, or took it out. It may have had any other from elsewhere, so the person
/// is asked about it.
fn both(db: &Connection, session: &str, folder: &Path, here: Line, mut filed: Line, whole: &Whole, admitted: &[String]) -> Result<Line, Error> {
    for part in [&mut filed.inputs, &mut filed.unread] {
        for mut input in std::mem::take(part) {
            if !here.has(&input.id) && rows::known(db, session, &input.id)? {
                continue;
            }
            // (Handed to its agent since.)
            if here.handed(&input.id) {
                ask_about(&mut input);
            }
            part.push(input);
        }
    }
    for mut input in here.starting.into_iter().chain(here.inputs).chain(here.unread) {
        if filed.has(&input.id) {
            continue;
        }
        // (One that was starting is in the conversation before its agent has it.)
        let begun = input.starts.is_some() || input.start_state.is_some();
        if whole.in_file.contains(&input.id) || admitted.contains(&input.id) || !begun && read_row(folder, &input.id)?.is_some() {
            filed.sent.push(input.id);
            continue;
        }
        if !whole.completions.contains(&input.id) {
            input.keep_for_next();
            ask_about(&mut input);
        }
        filed.inputs.push(input);
    }
    Ok(filed)
}

/// It waits as not confirmed, until its conversation shows that its agent answered it or the person
/// says. (What it was handed as is this Kuvo's word alone: an earlier one may have handed it too.)
fn ask_about(input: &mut Input) {
    input.start_state = Some(StartState::Handing);
    input.starts = None;
}

fn set_whole(db: &Connection, session: &str, whole: &Whole) -> Result<(), Error> {
    let json = (*whole != Whole::default()).then(|| serde_json::to_string(whole)).transpose().map_err(unreadable)?;
    rows::set_whole(db, Of::Line, session, json.as_deref())
}

impl KeptLines {
    pub(in crate::session_store) fn of(root: &Path) -> Self {
        let home = if root.ends_with("agents/sessions") { root.ancestors().nth(2) } else { None }.unwrap_or(root);
        Self { database: Messages::of(home), root: root.to_owned(), files_read: Arc::default() }
    }

    fn messages(&self) -> io::Result<&Messages> {
        let mut read = self.files_read.lock().unwrap_or_else(PoisonError::into_inner);
        if !*read {
            self.take_in()?;
            *read = true;
        }
        Ok(&self.database)
    }

    /// Whether the Kuvo before this one may take over again, and find what waits in the files.
    pub(super) fn on_trial(&self) -> io::Result<bool> {
        self.database.on_trial()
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
        let (id, folder, trial) = (session.to_owned(), folder.to_owned(), self.on_trial()?);
        let (filed, files) = (id.clone(), folder.clone());
        let edited = self.messages()?.change_then_blocking(move |db| {
            let (mut line, mut whole) = load(db, &id)?;
            let arrived = (!whole.unread).then(kuvo_store::now_ms);
            if whole.unread {
                line = Line::take_from(&mut read_agent(&folder)?)?;
                whole.unread = false;
            }
            line.child = header.parent().is_some();
            let known = about.map(|about| rows::known(db, &id, &about)).transpose()?.unwrap_or_default();
            if trial {
                whole.falls_behind(&line);
            }
            let (value, changed) = change(&mut line, known);
            if changed {
                line.save_outcomes(&folder, &header)?;
                if whole.behind {
                    whole.completions.extend(line.completions.iter().cloned());
                }
                save(db, &id, &line, whole, arrived)?;
            }
            Ok((value, changed))
        }, move |db, _| if trial { file_behind(db, &filed, &files) } else { Ok(()) })?;
        #[cfg(debug_assertions)]
        if edited.1 {
            kuvo_store::test_stop::at("line-saved");
        }
        Ok(edited)
    }

    pub(super) async fn waiting_since(&self, session: &str, id: &str) -> io::Result<Option<u64>> {
        let (session, id) = (session.to_owned(), id.to_owned());
        self.database.read(move |db| rows::waiting_since(db, &session, &id)).await
    }

    /// A file that couldn't be taken in may also have something waiting.
    pub(super) fn waiting_sessions(&self) -> io::Result<HashSet<String>> {
        self.messages()?.read_blocking(|db| {
            let mut sessions: HashSet<_> = rows::waiting_sessions(db)?.into_iter().collect();
            for (id, json) in rows::wholes(db, Of::Line)? {
                if serde_json::from_str::<Whole>(&json).map_or(true, |whole| whole.unread) {
                    sessions.insert(id);
                }
            }
            Ok(sessions)
        })
    }

    /// None where its file has yet to be read.
    pub(in crate::session_store) fn read(&self, session: &str) -> io::Result<Option<Line>> {
        let id = session.to_owned();
        self.messages()?.read_blocking(move |db| Ok(Some(load(db, &id)?).filter(|(_, whole)| !whole.unread).map(|(line, _)| line)))
    }

    /// Replaces a line whole. Its caller has the conversation.
    pub(in crate::session_store) fn set(&self, session: &str, folder: &Path, line: Line) -> io::Result<()> {
        let (id, folder, trial) = (session.to_owned(), folder.to_owned(), self.on_trial()?);
        let filed = id.clone();
        self.messages()?.change_then_blocking(move |db| {
            let (before, mut whole) = load(db, &id)?;
            if trial {
                whole.falls_behind(&before);
            }
            save(db, &id, &line, Whole { unread: false, ..whole }, Some(kuvo_store::now_ms()))
        }, move |db, ()| if trial { file_behind(db, &filed, &folder) } else { Ok(()) })
    }

    /// Takes in the line of a conversation that arrives, from the `agent.json` it's about to have.
    pub(in crate::session_store) fn arrives(&self, session: &str, agent: &mut Map<String, Value>) -> io::Result<()> {
        let line = Line::take_from(agent)?;
        let mut filed = Vec::new();
        if self.on_trial()? {
            line.put_in(agent)?;
            filed.push(digest(agent));
        }
        let id = session.to_owned();
        self.messages()?.change_blocking(move |db| save(db, &id, &line, Whole { filed, ..Whole::default() }, None))
    }

    pub(in crate::session_store) fn forget(&self, session: &str) -> io::Result<()> {
        let id = session.to_owned();
        self.messages()?.change_blocking(move |db| rows::forget(db, &id))
    }

    /// Takes in the lines an earlier Kuvo kept in files: the first time, and once as each update is
    /// tried, as that one may have run since.
    fn take_in(&self) -> io::Result<()> {
        let trial = self.database.trial()?.map(str::to_owned);
        let read_for = self.database.read_blocking(|db| messages::state(db, FILES_READ))?;
        // (Off trial, what's here is ahead of whatever the files still have of it.)
        if trial.is_none() && read_for.as_deref().is_some_and(|read_for| read_for != ONCE) {
            return self.database.change_blocking(|db| messages::set_state(db, FILES_READ, ONCE));
        }
        let is_read = |read_for: &Option<String>, trial: &Option<String>| read_for.is_some() && (trial.is_none() || read_for == trial);
        if is_read(&read_for, &trial) {
            return Ok(());
        }
        let entries = match std::fs::read_dir(&self.root) {
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            entries => Some(entries?),
        };
        let root = self.root.clone();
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
            // (Another here read them meanwhile, and goes on from there.)
            let read_for = messages::state(db, FILES_READ)?;
            if is_read(&read_for, &trial) {
                return Ok(());
            }
            let went_on = read_for.as_deref() == Some(ONCE);
            for (id, read) in filed {
                let (here, mut whole) = load(db, &id)?;
                if went_on && (whole.behind || !whole.filed.is_empty()) {
                    continue;
                }
                let Some((digest, mut line)) = read else {
                    if read_for.is_none() {
                        set_whole(db, &id, &Whole { unread: true, ..Whole::default() })?;
                    }
                    continue;
                };
                let completions = std::mem::take(&mut line.completions);
                for completion in &completions {
                    rows::note(db, &id, completion)?;
                }
                if !whole.behind && (whole.filed.contains(&digest) || (line.is_empty() && whole.filed.is_empty())) {
                    continue;
                }
                if whole.behind {
                    line = both(db, &id, &root.join(&id), here, line, &whole, &completions)?;
                    whole.completions.clear();
                    whole.filed = vec![digest];
                } else if whole.filed.len() == 1 || here.is_empty() {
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
                (whole.unread, whole.behind) = (false, false);
                save(db, &id, &line, whole, None)?;
            }
            messages::set_state(db, FILES_READ, trial.as_deref().unwrap_or(ONCE))
        })
    }

    /// The conversations whose files have a line, or are `behind`.
    pub(in crate::session_store) fn filed(&self, behind: bool) -> io::Result<Vec<String>> {
        let lines = self.messages()?.read_blocking(|db| rows::wholes(db, Of::Line))?;
        let has = |json: &str| serde_json::from_str::<Whole>(json).is_ok_and(|whole| whole.behind || !behind && !whole.filed.is_empty());
        Ok(lines.into_iter().filter(|(_, json)| has(json)).map(|(id, _)| id).collect())
    }

    /// The trial is over: what's here holds, whatever a file still has.
    pub(in crate::session_store) fn stays(&self) -> io::Result<()> {
        self.messages()?.change_blocking(|db| messages::set_state(db, FILES_READ, ONCE))
    }

    /// Writes the line to its conversation's file where Kuvo ended before it did, or couldn't.
    pub(in crate::session_store) fn catch_up(&self, session: &str, folder: &Path) -> io::Result<()> {
        let (id, folder) = (session.to_owned(), folder.to_owned());
        self.messages()?.change_then_blocking(|_| Ok(()), move |db, ()| file_behind(db, &id, &folder))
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
            save(db, &id, &line, Whole { behind: whole.behind && !filed.is_empty(), filed, ..whole }, None)
        })
    }
}

#[cfg(test)]
mod tests;
