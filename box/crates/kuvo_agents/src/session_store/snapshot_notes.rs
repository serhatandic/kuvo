//! Snapshot marks are rows of the conversation's own database (`undo_rows`); the
//! trees and ignored paths live in the shared repository's own object store.

use super::{Rewinding, SessionStore, Stays, TRANSCRIPT, open_transcript, read_agent, told::Kind, undo_rows::{self, About, Kept as KeptNotes}, whose_files};
use kuvo_store::{files, message_origin::has_automated_opening, sqlite};
use futures_util::{FutureExt, future::{BoxFuture, Shared}};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

#[derive(Clone, Default, Deserialize, Serialize)]
pub(crate) struct Note {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) files: Option<Vec<String>>,
    /// What changed meanwhile that wasn't the agent's doing: it stays.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) others: Vec<String>,
    /// The files as its turn ended, and when: what's different later, someone else changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) after: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) until: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) failed: bool,
    /// The files here may not be the ones there were as its agent read the message: it can't be
    /// undone to with them. One before it still can.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) unsure: bool,
}

impl Note {
    /// It says all its agent changed since, so what's before it can be undone past it.
    fn whole(&self) -> bool {
        !self.failed && self.files.is_some() && (self.before.is_some() || self.unsure)
    }

    /// As it is before a turn: the turn isn't over.
    pub(super) fn begun(before: String, at: u64) -> Self {
        Self { before: Some(before), at: Some(at), ..Self::default() }
    }
    /// What there was before the turn couldn't be kept.
    pub(super) fn unknown(at: u64) -> Self {
        Self { at: Some(at), failed: true, ..Self::default() }
    }
    /// COMPAT(2027-03-11): As kept at first, with nothing of what its turn changed.
    /// Goes when supported upgrades, restores and rollbacks no longer need the old records.
    pub(super) fn only_before(before: String) -> Self {
        Self { before: Some(before), failed: true, ..Self::default() }
    }
    /// What's left of one whose files are no longer kept.
    pub(super) fn only_time(&self) -> Self {
        Self { at: self.at, unsure: self.unsure, failed: true, ..Self::default() }
    }
    pub(super) fn is_only_time(&self) -> bool {
        self.before.is_none() && self.after.is_none() && self.others.is_empty() && self.files.as_ref().is_none_or(Vec::is_empty)
    }
    pub(super) fn fail(&mut self) {
        self.failed = true;
    }
    /// Its turn still goes on, or was cut short.
    pub(super) fn is_open(&self) -> bool {
        !self.failed && self.files.is_none() && (self.before.is_some() || self.unsure)
    }
}

// Once committing Undo has published the native cut plan, Redo must not
// restore files in the middle of that forward-only recovery.
fn committing_revert(header: &Map<String, Value>, agent: &Map<String, Value>) -> bool {
    header
        .get("revert")
        .and_then(|value| value["messageID"].as_str())
        .is_some_and(|cut| agent.get("revertCommit").and_then(Value::as_str) == Some(cut))
}

const UNDO_WARNING: &str = "Files from before this message are no longer kept (Undo keeps 7 days). You can still take the conversation back to here; your files stay as they are now.";
const INCOMPLETE_WARNING: &str = "Kuvo couldn't keep what the files were around one of these messages. You can still take the conversation back to here; your files stay as they are now.";
const UNSURE_WARNING: &str = "Kuvo can't tell what the files were when the agent read this message. You can still take the conversation back to here; your files stay as they are now.";

pub(super) const FILES_UNSURE: &str = "Kuvo can't tell what the files were when the agent read that message, so it can't be edited. Send a new one instead.";
pub(super) const FILES_GONE: &str = "The files from before that message are no longer available.";
pub(super) const NOT_EDITABLE: &str = "That message can’t be edited any more. Send a new one instead.";

/// What editing a message takes back with the conversation.
pub(super) enum Going {
    /// The files too, in this repository: each message that can be edited, with the tree of
    /// the files from before it.
    Files(PathBuf, BTreeMap<String, String>),
    /// Only the conversation (its folder isn't in a Git repository, so its files stay as they
    /// are): the messages that can be edited.
    Words(BTreeSet<String>),
}

/// The rows from a message of the person's on, in order, with what edits need of them.
#[derive(Default)]
struct Following {
    ids: Vec<String>,
    /// When the first was written.
    at: Option<u64>,
    /// The user rows.
    users: BTreeSet<String>,
    /// The user rows the person didn't write: another agent's letter, a wake-up, the box's note.
    not_yours: BTreeSet<String>,
    /// Summaries of the conversation that didn't fail (one under way may yet be kept).
    summaries: BTreeSet<String>,
}

/// A user row's marks of who it's from (`metadata.kuvo`).
pub(super) struct Marks {
    pub(super) mail: bool,
    pub(super) wake: bool,
    pub(super) note: bool,
}

impl Marks {
    /// The marks in a message's `metadata.kuvo` (one there is one not null).
    pub(super) fn of(kuvo: Option<&Value>) -> Self {
        let marked = |path: &str| kuvo.and_then(|kuvo| kuvo.pointer(path)).is_some_and(|mark| !mark.is_null());
        Self { mail: marked("/parts/mail"), wake: marked("/wake"), note: marked("/note") }
    }
}

impl Following {
    fn add(&mut self, id: String, kind: Option<&str>, status: Option<&str>, marks: Marks, text: &str) {
        match kind {
            Some("user") => {
                if !written_by_you(&marks, text) {
                    self.not_yours.insert(id.clone());
                }
                self.users.insert(id.clone());
            }
            Some("compaction") if status != Some("failed") => {
                self.summaries.insert(id.clone());
            }
            _ => {}
        }
        self.ids.push(id);
    }
}

/// Whether a user row is the person's own words: not another agent's letter, a wake-up, a group
/// chat's work or one of the box's notes, by their marks or by how they open.
pub(super) fn written_by_you(marks: &Marks, text: &str) -> bool {
    // Group chat prompts belong to the group chat, not to this conversation's edits.
    !(marks.mail
        || marks.wake
        || marks.note
        || text.starts_with("[Group chat \"")
        || has_automated_opening(text))
}

/// The message a staged Undo goes back to.
fn staged_cut(header: &Map<String, Value>) -> Option<String> {
    header.get("revert")?["messageID"].as_str().map(str::to_owned)
}

/// What a staged Undo keeps for Redo: the tree from before it and when, the files it put back, and
/// the tree each was put back from.
pub(super) const REVERT: [&str; 4] = ["revertNow", "revertAt", "revertFiles", "revertTo"];

/// The files the staged Undo `revert` put back, each with the tree that has it as Undo left it.
/// (None where there was nothing to put back, or a restored backup left it out.)
fn undone(agent: &Map<String, Value>, revert: &Value, notes: &BTreeMap<String, Note>) -> BTreeMap<String, String> {
    if !agent.contains_key("revertNow") {
        return BTreeMap::new();
    }
    let kept = |key: &str| agent.get(key).cloned().unwrap_or_default();
    if let Ok(to) = serde_json::from_value(kept("revertTo")) {
        return to;
    }
    // COMPAT(2027-03-23): An Undo staged before `revertTo` was kept put them all back from one tree.
    // Goes when supported upgrades, restores and rollbacks no longer need the old records.
    let files: Vec<String> = serde_json::from_value(kept("revertFiles")).unwrap_or_default();
    let before = revert["messageID"].as_str().and_then(|cut| notes.get(cut)?.before.clone());
    before.map(|tree| files.into_iter().map(|path| (path, tree.clone())).collect()).unwrap_or_default()
}

/// `answer` names the files that stay, with why, and what else does (`own`).
pub(super) fn say_left(answer: &mut Value, stay: &[String], own: &Stays) {
    let staying = whose_files::staying(&[stay, &own.names].concat());
    for said in staying.iter().chain(&own.said) {
        answer["warning"] = json!(match answer["warning"].as_str() {
            Some(files) => format!("{files} {said}"),
            None => said.clone(),
        });
    }
    if !stay.is_empty() {
        answer["left"] = json!(stay);
    }
}

/// The turn owns its marks: its first message's, taken before it began, and one for each its agent
/// read since, of the files where that one stands. So going back to a message never takes back
/// what's shown above it.
pub(crate) struct TurnSnapshots {
    directory: PathBuf,
    messages: Vec<String>,
    /// Notes being saved while the turn goes on.
    saving: Vec<tokio::task::JoinHandle<()>>,
    /// What the files are since nothing that runs changes them, kept ahead for a message that waits.
    ahead: Option<Kept>,
    /// Those a message read uses, with nothing that changes files since.
    used: Vec<Kept>,
    /// One at a time: in a large project the next waits here, and isn't kept at all once late.
    turn: Arc<tokio::sync::Mutex<()>>,
}

/// The files, as Git keeps them meanwhile.
#[derive(Clone)]
struct Kept {
    note: Shared<BoxFuture<'static, Note>>,
    /// Something that changes files ran before Git was done.
    late: Arc<AtomicBool>,
    /// A message was read with it: it's kept, late or not.
    wanted: Arc<AtomicBool>,
}

impl TurnSnapshots {
    pub fn new(directory: PathBuf, messages: Vec<String>) -> Self {
        Self { directory, messages, saving: Vec::new(), ahead: None, used: Vec::new(), turn: Default::default() }
    }
    fn keep(&self, store: &SessionStore) -> Kept {
        let (late, wanted) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (store, directory, turn) = (store.clone(), self.directory.clone(), self.turn.clone());
        let (was_late, is_wanted) = (late.clone(), wanted.clone());
        let task = tokio::spawn(async move {
            let _turn = turn.lock().await;
            if was_late.load(Ordering::SeqCst) && !is_wanted.load(Ordering::SeqCst) {
                return Note { unsure: true, ..Note::default() };
            }
            let note = store.snapshot_before(&directory).await.unwrap_or(Note { failed: true, ..Note::default() });
            Note { unsure: was_late.load(Ordering::SeqCst), ..note }
        });
        let note = async move { task.await.unwrap_or(Note { failed: true, ..Note::default() }) }.boxed().shared();
        Kept { note, late, wanted }
    }
    /// A message waits to be read, and nothing that runs changes files: they're kept now, as the
    /// first sign that it was read can be a tool that changes them.
    pub fn message_waits(&mut self, store: &SessionStore) {
        if self.ahead.is_none() {
            self.ahead = Some(self.keep(store));
        }
    }
    /// Its agent has read `messages`, whose rows are written next. `sure`: nothing shown above
    /// them still works. The turn doesn't wait for Git: a tool that starts before it's done
    /// (`tool_runs`) leaves these unsure.
    pub async fn read(&mut self, store: &SessionStore, id: &str, messages: Vec<String>, sure: bool) -> io::Result<()> {
        let directory = self.directory.clone();
        if let Err(error) = store.keep_memory(id, messages.clone()).await {
            eprintln!("Kuvo could not note a bot's memory: {error}");
        }
        if messages.is_empty()
            || tokio::task::spawn_blocking(move || crate::snapshots::outside_repository(&directory)).await??
        {
            return Ok(());
        }
        let kept = self.ahead.take().filter(|_| sure).unwrap_or_else(|| self.keep(store));
        kept.wanted.store(true, Ordering::SeqCst);
        self.used.push(kept.clone());
        // (Noted first: what came before can be undone to all the while.)
        store.save_notes(id, messages.iter().map(|message| (message.clone(), Note { unsure: true, ..Note::default() })).collect()).await?;
        self.messages.extend(messages.iter().cloned());
        let (store, id) = (store.clone(), id.to_owned());
        self.saving.push(tokio::spawn(async move {
            let note = kept.note.await;
            let note = Note { unsure: note.unsure || !sure, ..note };
            if let Err(error) = store.save_notes(&id, messages.into_iter().map(|message| (message, note.clone())).collect()).await {
                eprintln!("Kuvo could not note the repository snapshot: {error}");
            }
        }));
        Ok(())
    }
    pub fn tool_runs(&mut self) {
        for kept in self.used.drain(..).chain(self.ahead.take()) {
            kept.late.store(true, Ordering::SeqCst);
        }
    }
    /// Done keeping what they are for a message that waits.
    #[cfg(test)]
    pub async fn kept_ahead(&self) {
        self.ahead.clone().expect("a message waits").note.await;
    }
    pub async fn finish(self, store: &SessionStore, id: &str) -> io::Result<()> {
        // (Kept for one that wasn't read: not begun if it isn't yet.)
        if let Some(kept) = &self.ahead {
            kept.late.store(true, Ordering::SeqCst);
        }
        for task in self.saving {
            let _ = task.await;
        }
        let memory = store.close_memory(id, true).await;
        store.snapshot_finish(id, self.messages).await.and(memory)
    }
}

/// Saves what `edit` makes of `agent.json`, if that's anything else.
fn edit_agent(folder: &Path, edit: impl FnOnce(&mut Map<String, Value>)) -> io::Result<()> {
    let mut agent = read_agent(folder)?;
    let before = agent.clone();
    edit(&mut agent);
    if agent == before {
        return Ok(());
    }
    files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)
}

impl SessionStore {
    /// What's noted of the files around each of `messages`.
    pub(super) async fn file_notes(&self, id: &str, messages: impl IntoIterator<Item = String>) -> io::Result<BTreeMap<String, Note>> {
        let messages: BTreeSet<String> = messages.into_iter().collect();
        self.read_undo(id, move |undo| undo.notes_of(About::Files, messages.iter().map(String::as_str))).await
    }

    /// As a turn begins or ends: its notes, and nothing left of when its tools waited.
    async fn note_turn(&self, id: &str, notes: Vec<(String, Note)>) -> io::Result<()> {
        let place = self.undo_place(id);
        let saved = self.mutate_existing(id, move |folder| {
            place.change(folder, |undo| {
                for (message, note) in &notes {
                    undo.set(About::Files, message, note)?;
                }
                undo.forget_files_before(undo_rows::oldest())
            })?;
            edit_agent(folder, SessionStore::forget_waits)
        }).await?;
        if saved { Ok(()) } else { Err(ErrorKind::NotFound.into()) }
    }

    pub(super) async fn snapshot_agent(&self, id: &str) -> io::Result<Map<String, Value>> {
        let folder = self.folder(id).ok_or(ErrorKind::NotFound)?;
        tokio::task::spawn_blocking(move || read_agent(&folder)).await?
    }

    pub(super) async fn snapshot_edit(
        &self,
        id: &str,
        edit: impl FnOnce(&mut Map<String, Value>) + Send + 'static,
    ) -> io::Result<()> {
        let saved = self
            .mutate_existing(id, move |folder| edit_agent(folder, edit))
            .await?;
        if saved {
            Ok(())
        } else {
            Err(ErrorKind::NotFound.into())
        }
    }

    /// Capture a message's before tree, a failed capture noted for Undo as well.
    async fn snapshot_before(&self, directory: &Path) -> Option<Note> {
        let at = crate::turn_projection::now();
        match self.snapshots.take(directory).await {
            Ok(Some(before)) => Some(Note {
                before: Some(before),
                at: Some(at),
                ..Default::default()
            }),
            Ok(None) => None,
            Err(error) => {
                eprintln!("Kuvo could not keep repository files before a message: {error}");
                Some(Note {
                    at: Some(at),
                    failed: true,
                    ..Default::default()
                })
            }
        }
    }
    async fn keep_snapshot(&self, id: &str, message: &str, note: Note) -> io::Result<()> {
        self.note_turn(id, vec![(message.to_owned(), note)]).await
    }
    pub(crate) async fn snapshot_start(
        &self,
        id: &str,
        turn: &str,
        directory: &Path,
    ) -> io::Result<bool> {
        let Some(note) = self.snapshot_before(directory).await else {
            return Ok(false);
        };
        self.keep_snapshot(id, turn, note).await.map(|_| true)
    }
    /// A message whose row is written with no turn of its own under way: what the files were as
    /// its agent read it, if it did, isn't known. (What was changed is with the turn's others.)
    pub(crate) async fn files_unsure(&self, id: &str, message: &str) -> io::Result<()> {
        let Some(directory) = self.read(id).await?.filter(|header| header.parent().is_none())
            .and_then(|header| header.directory().map(PathBuf::from)) else { return Ok(()) };
        if tokio::task::spawn_blocking(move || crate::snapshots::outside_repository(&directory)).await?? {
            return Ok(());
        }
        let message = message.to_owned();
        self.change_undo(id, move |undo| match undo.note(About::Files, &message)? {
            Some(_) => Ok(()),
            None => undo.set(About::Files, &message, &Note { files: Some(Vec::new()), unsure: true, ..Note::default() }),
        })
        .await
    }
    async fn unfinished_notes(&self, id: &str) -> io::Result<Vec<(String, Note)>> {
        Ok(self.read_undo(id, |undo| undo.unfinished(About::Files)).await?
            .into_iter()
            .filter(|(_, note)| note.before.is_some() && note.files.is_none() && !note.failed)
            .collect())
    }
    pub(crate) async fn open_snapshots(&self, id: &str) -> io::Result<Vec<String>> {
        Ok(self
            .unfinished_notes(id)
            .await?
            .into_iter()
            .map(|(id, _)| id)
            .collect())
    }

    /// A recently interrupted turn can be finished with a fresh after-tree. Once it has been
    /// stopped for a while, the files may be the user's own later edits, so don't capture them.
    pub(super) async fn recover_snapshots(&self, id: &str) -> io::Result<()> {
        let mut open = self.unfinished_notes(id).await?;
        let folder = self.folder(id).ok_or(ErrorKind::NotFound)?;
        let lock = self.root.join(format!(".{id}.lock"));
        let recent = tokio::task::spawn_blocking(move || {
            // (Taking in older notes writes the conversation, then puts its time back.)
            let _guard = super::lock_conversation(&lock, &folder).ok();
            let stamp = ["messages-v1.sqlite-wal", TRANSCRIPT, "messages.json"]
                .into_iter()
                .filter_map(|name| std::fs::metadata(folder.join(name)).ok())
                // (Only reading a transcript leaves an empty log beside it.)
                .filter(|about| about.len() > 0)
                .filter_map(|about| about.modified().ok())
                .max();
            stamp.is_some_and(|stamp| {
                // Compare the transcript modification time at its native precision.
                std::time::SystemTime::now()
                    .duration_since(stamp)
                    .unwrap_or_default()
                    < std::time::Duration::from_secs(120)
            })
        })
        .await?;
        self.close_memory(id, recent).await?;
        if open.is_empty() {
            return Ok(());
        }
        if recent {
            return self.finish_notes(id, open).await;
        }
        for (_, note) in &mut open {
            note.failed = true;
        }
        self.save_notes(id, open).await
    }

    /// One after tree completes the accepted message marks of this turn, not another capture
    /// for every message steered into it. All are saved before the conversation goes on.
    async fn snapshot_finish(&self, id: &str, turns: Vec<String>) -> io::Result<()> {
        if turns.is_empty() {
            return Ok(());
        }
        let open = self
            .unfinished_notes(id)
            .await?
            .into_iter()
            .filter(|(id, _)| turns.contains(id))
            .collect();
        self.finish_notes(id, open).await
    }
    async fn finish_notes(&self, id: &str, mut open: Vec<(String, Note)>) -> io::Result<()> {
        if open.is_empty() {
            return Ok(());
        }
        let directory = self
            .read(id)
            .await?
            .and_then(|header| header.directory().map(PathBuf::from))
            .ok_or(ErrorKind::NotFound)?;
        let gone = || io::Error::other("The repository is no longer here.");
        let until = crate::turn_projection::now();
        let messages = open.iter().map(|(message, _)| message.clone()).collect();
        let since = open.iter().filter_map(|(_, note)| note.at).min().unwrap_or(0);
        let ended = async {
            let after = self.snapshots.take(&directory).await?.ok_or_else(gone)?;
            let top = self.snapshots.top(&directory).await?.ok_or_else(gone)?;
            let work = self.at_work(id, messages, top.clone(), since).await?;
            Ok::<_, io::Error>((after, top, work))
        }
        .await;
        for (_, note) in &mut open {
            let changed = match (&ended, note.before.as_deref()) {
                (Ok((after, top, work)), Some(before)) => {
                    match self.snapshots.changed(&directory, before, after).await {
                        Ok(paths) => whose_files::split(top.clone(), paths, note.at.unwrap_or(0), work.clone()).await,
                        Err(error) => Err(error),
                    }
                }
                (Err(error), _) => Err(io::Error::new(error.kind(), error.to_string())),
                _ => Err(gone()),
            };
            match changed {
                Ok(split) => {
                    note.files = Some(split.agents);
                    note.others = split.others;
                    note.after = ended.as_ref().ok().map(|(after, ..)| after.clone());
                    note.until = Some(until);
                }
                Err(error) => {
                    eprintln!("Kuvo could not keep repository files after a message: {error}");
                    note.failed = true;
                }
            }
        }
        self.note_turn(id, open).await
    }
    async fn save_notes(&self, id: &str, open: Vec<(String, Note)>) -> io::Result<()> {
        self.change_undo(id, move |undo| open.iter().try_for_each(|(message, note)| undo.set(About::Files, message, note))).await
    }

    /// The rows from a user message on, and when it came.
    pub(super) async fn from_message(&self, id: &str, message: &str) -> io::Result<(Vec<String>, Option<u64>)> {
        let Following { ids, at, .. } = self.after_user(id, message).await?;
        Ok((ids, at))
    }

    /// All rows starting at the requested user message, in their saved order.
    /// The SQLite path reads only the IDs and a few marks; no tool outputs or pictures.
    async fn after_user(&self, id: &str, message: &str) -> io::Result<Following> {
        let folder = self.folder(id).ok_or(ErrorKind::NotFound)?;
        let message = message.to_owned();
        tokio::task::spawn_blocking(move || {
            let db = folder.join(TRANSCRIPT);
            let missing = || io::Error::new(ErrorKind::NotFound, "No such message of yours.");
            let mut following = Following::default();
            if db.exists() {
                let db = sqlite::open_agent_index(&db, Duration::from_secs(1)).map_err(io::Error::other)?;
                let body: String = db.query_row("SELECT body FROM message WHERE id=?1", [&message], |row| row.get(0)).map_err(|_| missing())?;
                let row: Value = serde_json::from_str(&body)?;
                if row["type"] != "user" { return Err(missing()); }
                following.at = row["time"]["created"].as_u64();
                // (A mark there is one not null; a user row's words, only as far as their opening.)
                let marked = |path: &str| format!("IFNULL(json_type(body, '$.metadata.kuvo.{path}'), 'null') != 'null'");
                let query = format!(
                    "SELECT id, json_extract(body, '$.type'), json_extract(body, '$.status'), {}, {}, {}, \
                     CASE WHEN json_extract(body, '$.type') = 'user' THEN substr(json_extract(body, '$.text'), 1, 300) END \
                     FROM message WHERE position >= (SELECT position FROM message WHERE id=?1) ORDER BY position",
                    marked("parts.mail"), marked("wake"), marked("note"),
                );
                let mut stmt = db.prepare(&query).map_err(io::Error::other)?;
                let rows = stmt.query_map([message], |row| Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    Marks { mail: row.get(3)?, wake: row.get(4)?, note: row.get(5)? },
                    row.get::<_, Option<String>>(6)?,
                ))).map_err(io::Error::other)?.collect::<Result<Vec<_>, _>>().map_err(io::Error::other)?;
                for (id, kind, status, marks, text) in rows {
                    following.add(id, kind.as_deref(), status.as_deref(), marks, text.as_deref().unwrap_or_default());
                }
            } else {
                let bytes = files::read(&folder.join("messages.json"))?.ok_or_else(missing)?;
                let rows: Vec<Value> = serde_json::from_slice(&bytes)?;
                let start = rows.iter().position(|row| row["id"] == message && row["type"] == "user").ok_or_else(missing)?;
                following.at = rows[start]["time"]["created"].as_u64();
                for row in rows.into_iter().skip(start) {
                    let Some(id) = row["id"].as_str() else { continue };
                    let marks = Marks::of(row.pointer("/metadata/kuvo"));
                    following.add(id.to_owned(), row["type"].as_str(), row["status"].as_str(), marks, row["text"].as_str().unwrap_or_default());
                }
            }
            Ok(following)
        }).await?
    }

    /// `after_user` from what's kept of the rows, with only those that say what can be edited: the
    /// person's and others' messages, summaries, and any other with files kept.
    async fn told_after(&self, id: &str, message: &str) -> io::Result<Option<Following>> {
        let Some(told) = self.told(id).await? else { return Ok(None) };
        let Some(start) = told.iter().rposition(|row| *row.id == *message) else { return Ok(None) };
        let known: BTreeSet<&str> = told.iter().map(|row| &*row.id).collect();
        let others: Vec<String> = self.read_undo(id, |undo| undo.noted(About::Files)).await?.into_iter().filter(|id| !known.contains(id.as_str())).collect();
        let (from, mut rows) = (told[start].position, Vec::new());
        if !others.is_empty() {
            let db = self.folder(id).ok_or(ErrorKind::NotFound)?.join(TRANSCRIPT);
            if !db.exists() {
                return Ok(None);
            }
            rows = tokio::task::spawn_blocking(move || {
                let db = sqlite::open_agent_index(&db, Duration::from_secs(1)).map_err(io::Error::other)?;
                let mut at = db.prepare("SELECT position FROM message WHERE id=?1 AND position>?2").map_err(io::Error::other)?;
                let mut found = Vec::new();
                for id in others {
                    let mut rows = at.query((&id, from)).map_err(io::Error::other)?;
                    if let Some(row) = rows.next().map_err(io::Error::other)? {
                        found.push((row.get::<_, i64>(0).map_err(io::Error::other)?, id));
                    }
                }
                io::Result::Ok(found)
            }).await??;
        }
        let mut following = Following { at: told[start].at, ..Following::default() };
        for row in &told[start..] {
            match row.kind {
                Kind::Summary => { following.summaries.insert(row.id.to_string()); }
                kind => {
                    following.users.insert(row.id.to_string());
                    if kind == Kind::NotYours {
                        following.not_yours.insert(row.id.to_string());
                    }
                }
            }
            rows.push((row.position, row.id.to_string()));
        }
        rows.sort_unstable();
        following.ids = rows.into_iter().map(|(_, id)| id).collect();
        Ok(Some(following))
    }

    /// Which messages can be edited, by the same marks as the edit itself. Where the
    /// conversation's folder is in a Git repository, an edit takes the files back too, so only
    /// a message with the files from before it kept (for 7 days) can be. Where it isn't (a bot's
    /// folder, a chat's), no files are kept and they stay as they are: any message the person
    /// wrote can be. Never one from before a summary: the agent's own history may hold no way
    /// back there, or still know what came after it in the summary.
    /// Open marks are allowed before Stop; the interrupted turn must finalize them first.
    pub(super) async fn edit_candidates(
        &self,
        id: &str,
        earliest: &str,
        allow_open: bool,
    ) -> io::Result<Option<Going>> {
        self.candidates_from(id, earliest, allow_open, false).await
    }

    /// `edit_candidates`; `page`: only to say so on a page, by what's kept of the rows (`told`).
    async fn candidates_from(&self, id: &str, earliest: &str, allow_open: bool, page: bool) -> io::Result<Option<Going>> {
        self.prepare(id).await;
        let Some(header) = self.read(id).await? else {
            return Ok(None);
        };
        let Some(directory) = header.directory().map(PathBuf::from) else {
            return Ok(None);
        };
        if self.edit_pending(id)
            || header.parent().is_some()
            || header
                .into_fields()
                .get("revert")
                .is_some_and(|v| !v.is_null())
        {
            return Ok(None);
        }
        let following = match page {
            true => self.told_after(id, earliest).await?,
            false => None,
        };
        let following = match following {
            Some(following) => following,
            None => self.after_user(id, earliest).await?,
        };
        let outside = {
            let directory = directory.clone();
            tokio::task::spawn_blocking(move || crate::snapshots::outside_repository(&directory))
                .await??
        };
        if outside {
            let mut editable = BTreeSet::new();
            for row in following.ids.into_iter().rev() {
                if following.summaries.contains(&row) {
                    break;
                }
                if following.users.contains(&row) && !following.not_yours.contains(&row) {
                    editable.insert(row);
                }
            }
            return Ok(Some(Going::Words(editable)));
        }
        let notes = self.file_notes(id, following.ids.iter().cloned()).await?;
        let cutoff = crate::snapshots::cutoff(crate::turn_projection::now());
        let mut candidates = BTreeMap::new();
        // Walk once from the newest row: a missing or unfinished mark makes
        // every earlier cut incomplete, and so does a summary.
        for row in following.ids.into_iter().rev() {
            let note = notes.get(&row);
            let user = following.users.contains(&row);
            if following.summaries.contains(&row)
                || note.is_some_and(|note| !note.whole() && !(allow_open && note.is_open()))
                || user && note.is_none()
            {
                break;
            }
            if user
                && let Some(note) = note
                && !note.unsure
                && note.at.is_none_or(|at| at >= cutoff)
                && (row != earliest || following.at.is_none_or(|at| at >= cutoff))
                && let Some(tree) = &note.before
            {
                candidates.insert(row, tree.clone());
            }
        }
        Ok(Some(Going::Files(directory, candidates)))
    }

    pub(crate) async fn edit_available(
        &self,
        id: &str,
        message: &str,
        allow_open: bool,
    ) -> io::Result<bool> {
        Ok(match self.edit_candidates(id, message, allow_open).await? {
            None => false,
            Some(Going::Words(editable)) => editable.contains(message),
            Some(Going::Files(directory, candidates)) => match candidates.get(message) {
                Some(tree) => self.snapshots.available(&directory, tree).await?,
                None => false,
            },
        })
    }

    /// Refused, in the box's words, where the message can't be edited.
    pub(crate) async fn check_editable(
        &self,
        id: &str,
        message: &str,
        allow_open: bool,
    ) -> io::Result<()> {
        match self.edit_candidates(id, message, allow_open).await? {
            Some(Going::Words(editable)) if editable.contains(message) => Ok(()),
            Some(Going::Words(_)) => Err(io::Error::new(ErrorKind::InvalidInput, NOT_EDITABLE)),
            Some(Going::Files(directory, candidates))
                if match candidates.get(message) {
                    Some(tree) => self.snapshots.available(&directory, tree).await?,
                    None => false,
                } =>
            {
                Ok(())
            }
            _ => Err(self.no_files(id, message).await),
        }
    }

    /// Why a message can't be edited with the files from before it.
    pub(super) async fn no_files(&self, id: &str, message: &str) -> io::Error {
        let unsure = self.file_notes(id, [message.to_owned()]).await.is_ok_and(|notes| notes.values().any(|note| note.unsure));
        io::Error::new(ErrorKind::InvalidInput, if unsure { FILES_UNSURE } else { FILES_GONE })
    }

    /// Derived on every transcript read, so expiration doesn't require rewriting rows.
    /// All rows on the page share the suffix scan and one Git tree-availability check.
    pub async fn mark_editable(&self, id: &str, rows: &mut [Value], order: super::MessageOrder) {
        for row in rows.iter_mut().filter(|row| row["type"] == "user") {
            row["canEdit"] = json!(false);
        }
        let earliest = match order {
            super::MessageOrder::OldestFirst => rows.iter().find(|row| row["type"] == "user"),
            super::MessageOrder::NewestFirst => rows.iter().rev().find(|row| row["type"] == "user"),
        }
        .and_then(|row| row["id"].as_str());
        let Some(earliest) = earliest else {
            return;
        };
        let (directory, candidates) = match self.candidates_from(id, earliest, true, true).await {
            Ok(Some(Going::Files(directory, candidates))) => (directory, candidates),
            Ok(Some(Going::Words(editable))) => {
                for row in rows.iter_mut().filter(|row| row["type"] == "user") {
                    row["canEdit"] =
                        json!(row["id"].as_str().is_some_and(|id| editable.contains(id)));
                }
                return;
            }
            _ => return,
        };
        let trees: BTreeSet<String> = rows
            .iter()
            .filter_map(|row| {
                row["id"]
                    .as_str()
                    .and_then(|id| candidates.get(id))
                    .cloned()
            })
            .collect();
        let Ok(available) = self.snapshots.available_trees(&directory, &trees).await else {
            return;
        };
        let cutoff = crate::snapshots::cutoff(crate::turn_projection::now());
        for row in rows.iter_mut().filter(|row| row["type"] == "user") {
            row["canEdit"] = json!(
                row["time"]["created"]
                    .as_u64()
                    .is_none_or(|at| at >= cutoff)
                    && row["id"]
                        .as_str()
                        .and_then(|id| candidates.get(id))
                        .is_some_and(|tree| available.contains(tree))
            );
        }
    }

    /// Read-only preflight for a single user message. Stage repeats this check
    /// on the owning conversation's line, rather than trusting client state.
    pub(crate) async fn revert_status(&self, id: &str, message: &str) -> io::Result<Value> {
        self.prepare(id).await;
        let header = self.read(id).await?.ok_or(ErrorKind::NotFound)?;
        let directory = PathBuf::from(header.directory().ok_or(ErrorKind::NotFound)?);
        let Following { ids: after, at, .. } = self.after_user(id, message).await?;
        let notes = self.file_notes(id, after.iter().cloned().chain(staged_cut(&header.into_fields()))).await?;
        let mut answer = self.undo_availability(&directory, message, &after, at, &notes).await?;
        if answer["canRestoreFiles"] == true {
            let now = self.files_now(&directory).await?;
            let split = self.going_back(id, &directory, &after, &notes, &now).await?;
            say_left(&mut answer, &split.others, &Stays::default());
            answer["paths"] = json!(split.agents);
        }
        Ok(answer)
    }

    pub(super) async fn files_now(&self, directory: &Path) -> io::Result<String> {
        self.snapshots.take(directory).await?
            .ok_or_else(|| io::Error::other("Kuvo couldn't keep the files as they are now."))
    }

    /// Which files go back with the rows `after`, and which stay, the files being `now`.
    async fn going_back(
        &self,
        id: &str,
        directory: &Path,
        after: &[String],
        notes: &BTreeMap<String, Note>,
        now: &str,
    ) -> io::Result<whose_files::Split> {
        let header = self.read(id).await?.ok_or(ErrorKind::NotFound)?.into_fields();
        let agent = self.snapshot_agent(id).await?;
        let staged = header.get("revert").filter(|revert| !revert.is_null())
            .and_then(|revert| Some(whose_files::Staged {
                files: undone(&agent, revert, notes),
                now: agent.get("revertNow")?.as_str()?.to_owned(),
            }));
        let turns: Vec<_> = after.iter().filter_map(|row| notes.get(row)).collect();
        self.apart(directory, &turns, now, staged).await
    }

    async fn undo_availability(
        &self,
        directory: &Path,
        message: &str,
        after: &[String],
        at: Option<u64>,
        notes: &BTreeMap<String, Note>,
    ) -> io::Result<Value> {
        let mut answer = json!({"canRestoreFiles": false, "canRestoreConversation": true});
        let expired = |at: u64| at < crate::snapshots::cutoff(crate::turn_projection::now());
        let before = notes.get(message);
        if at.is_some_and(expired)
            || before.and_then(|note| note.at).is_some_and(expired)
        {
            answer["warning"] = json!(UNDO_WARNING);
            return Ok(answer);
        }
        if before.is_some_and(|note| note.unsure) {
            answer["warning"] = json!(UNSURE_WARNING);
            return Ok(answer);
        }
        let Some(tree) = before.and_then(|note| note.before.as_deref()) else {
            answer["warning"] = json!(INCOMPLETE_WARNING);
            return Ok(answer);
        };
        if !self.snapshots.available(directory, tree).await? {
            answer["warning"] = json!(UNDO_WARNING);
            return Ok(answer);
        }
        // A failed/incomplete later capture is not an expired target: doing
        // only part of a file revert can undo unrelated later edits.
        if after
            .iter()
            .filter_map(|row| notes.get(row))
            .any(|note| !note.whole())
        {
            answer["warning"] = json!(INCOMPLETE_WARNING);
            return Ok(answer);
        }
        answer["canRestoreFiles"] = json!(true);
        Ok(answer)
    }

    /// Stage Undo: only files changed by the marked turns follow the transcript.
    /// The per-conversation line owns exclusion from prompting during this work.
    pub(crate) async fn stage_revert(&self, id: &str, message: &str) -> io::Result<Value> {
        let line = self.rewinding(id).await;
        let staged = self.stage(&line, message).await;
        if staged.is_err() {
            self.settle_own(&line, false).await;
        }
        staged
    }

    async fn stage(&self, line: &Rewinding, message: &str) -> io::Result<Value> {
        let id = line.session();
        self.prepare(id).await;
        let header = self.read(id).await?.ok_or(ErrorKind::NotFound)?;
        let directory = PathBuf::from(header.directory().ok_or(ErrorKind::NotFound)?);
        let header = header.into_fields();
        let Following { ids: after, at: message_at, .. } = self.after_user(id, message).await?;
        let agent = self.snapshot_agent(id).await?;
        if committing_revert(&header, &agent) {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "Undo is being committed.",
            ));
        }
        let notes = self.file_notes(id, after.iter().cloned().chain(staged_cut(&header))).await?;
        let _pin = self.snapshots.pin(&directory).await?;
        let mut availability = self
            .undo_availability(&directory, message, &after, message_at, &notes)
            .await?;
        let can_restore = availability["canRestoreFiles"] == true;
        // (Before the files: until this is staged, a Kuvo that starts again puts all of it back.)
        let own = self.take_back_own(line, message).await?;
        let mut others = Vec::new();
        let at = crate::turn_projection::now();
        let mut now = None;
        let mut paths = Vec::new();
        if can_restore {
            let files = self.files_now(&directory).await?;
            let split = self.going_back(id, &directory, &after, &notes, &files).await?;
            (others, paths) = (split.others, split.agents);
            now = Some(files);
        }
        say_left(&mut availability, &others, &own);
        let before = notes.get(message).filter(|note| note.before.is_some());
        let mut diffs = vec![];
        if let Some((before, now)) = before.zip(now).filter(|_| !paths.is_empty()) {
            let tree = before.before.as_deref().expect("known tree");
            let prior_revert = header.get("revert").is_some_and(|value| !value.is_null());
            let saved = now.clone();
            let mut to = header.get("revert").map(|revert| undone(&agent, revert, &notes)).unwrap_or_default();
            to.extend(paths.iter().map(|path| (path.clone(), tree.to_owned())));
            self.snapshot_edit(id, move |agent| {
                if !prior_revert {
                    for key in REVERT {
                        agent.remove(key);
                    }
                }
                agent.entry("revertNow").or_insert(json!(saved));
                agent.entry("revertAt").or_insert(json!(at));
                agent.insert("revertFiles".into(), json!(to.keys().collect::<Vec<_>>()));
                agent.insert("revertTo".into(), json!(to));
            })
            .await?;
            let restored = async {
                let diffs = self
                    .snapshots
                    .changes(&directory, tree, &now, &paths)
                    .await?;
                self.snapshots
                    .restore(&directory, tree, &paths, before.at)
                    .await?;
                Ok::<_, io::Error>(diffs)
            }
            .await;
            match restored {
                Ok(changes) => diffs = changes,
                Err(error) => {
                    let _ = self
                        .snapshots
                        .restore(&directory, &now, &paths, Some(at))
                        .await;
                    // Restore the earlier saved redo marks too.
                    self.snapshot_edit(id, move |saved| {
                        for key in REVERT {
                            if let Some(value) = agent.get(key) {
                                saved.insert(key.into(), value.clone());
                            } else {
                                saved.remove(key);
                            }
                        }
                    })
                    .await?;
                    return Err(error);
                }
            }
        }
        let mut revert = availability;
        revert["messageID"] = json!(message);
        revert["files"] = json!(diffs);
        let shown = revert.clone();
        self.change_header(id, move |header| {
            header.insert("revert".into(), shown);
        })
        .await?;
        Ok(revert)
    }

    /// Redo: the files Undo put back are again what they were before it, but not one that changed
    /// since: that stays as it is, and the answer names it.
    pub(crate) async fn clear_revert(&self, id: &str) -> io::Result<Value> {
        let line = self.rewinding(id).await;
        let (mut answer, stay) = self.unstage(id).await?;
        say_left(&mut answer, &stay, &self.settle_own(&line, true).await);
        Ok(answer)
    }

    async fn unstage(&self, id: &str) -> io::Result<(Value, Vec<String>)> {
        let answer = json!({});
        let mut left = Vec::new();
        let header = self.read(id).await?.ok_or(ErrorKind::NotFound)?;
        let directory = PathBuf::from(header.directory().ok_or(ErrorKind::NotFound)?);
        let header = header.into_fields();
        let Some(revert) = header.get("revert").filter(|revert| !revert.is_null()) else {
            return Ok((answer, left));
        };
        let _pin = self.snapshots.pin(&directory).await?;
        let agent = self.snapshot_agent(id).await?;
        if committing_revert(&header, &agent) {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "Undo is being committed.",
            ));
        }
        if let Some(tree) = agent.get("revertNow").and_then(Value::as_str) {
            let undone = undone(&agent, revert, &self.file_notes(id, staged_cut(&header)).await?);
            if agent
                .get("revertAt")
                .and_then(Value::as_u64)
                .is_none_or(|at| at >= crate::snapshots::cutoff(crate::turn_projection::now()))
                && self.snapshots.available(&directory, tree).await?
            {
                let now = self.files_now(&directory).await?;
                let mut files: Vec<String> = undone.keys().cloned().collect();
                let mut stay = self.differ(&directory, &undone, &now).await?;
                stay.extend(self.snapshots.unkept(&directory, &now, &files).await?);
                // (One that's again what Redo would make it is done.)
                let again = undone.keys().map(|path| (path.clone(), tree.to_owned())).collect();
                let differs = self.differ(&directory, &again, &now).await?;
                stay.retain(|path| differs.contains(path));
                files.retain(|path| !stay.contains(path));
                left = stay.into_iter().collect();
                self.snapshots
                    .restore(
                        &directory,
                        tree,
                        &files,
                        agent.get("revertAt").and_then(Value::as_u64),
                    )
                    .await?;
            } else {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    "Files from before Undo are no longer kept (Undo keeps 7 days). Redo cannot put them back.",
                ));
            }
        }
        self.change_header(id, |header| {
            header.remove("revert");
        })
        .await?;
        self.snapshot_edit(id, |agent| {
            for key in REVERT {
                agent.remove(key);
            }
        })
        .await?;
        Ok((answer, left))
    }

    /// An Undo that was cut short before it was staged: the files it had put back are as they were.
    async fn put_unstaged_back(&self, id: &str, agent: &Map<String, Value>) -> io::Result<()> {
        let Some(header) = self.read(id).await? else { return Ok(()) };
        let Some(directory) = header.directory().map(PathBuf::from) else { return Ok(()) };
        let (Some(tree), true) = (agent.get("revertNow").and_then(Value::as_str), header.into_fields().get("revert").is_none_or(Value::is_null)) else { return Ok(()) };
        if self.snapshots.available(&directory, tree).await? {
            let _pin = self.snapshots.pin(&directory).await?;
            let undone: BTreeMap<String, String> = agent.get("revertTo").and_then(|to| serde_json::from_value(to.clone()).ok()).unwrap_or_default();
            let now = self.files_now(&directory).await?;
            // (One that isn't as Undo left it wasn't put back yet, or was changed since.)
            let stay = self.differ(&directory, &undone, &now).await?;
            let files: Vec<String> = undone.into_keys().filter(|path| !stay.contains(path)).collect();
            self.snapshots.restore(&directory, tree, &files, agent.get("revertAt").and_then(Value::as_u64)).await?;
        }
        self.snapshot_edit(id, |agent| {
            for key in REVERT {
                agent.remove(key);
            }
        })
        .await
    }

    pub(crate) async fn recover_revert(
        &self,
        line: &Rewinding,
        roster: std::sync::Arc<crate::roster::Roster>,
    ) -> io::Result<()> {
        let id = line.session();
        let agent = self.snapshot_agent(id).await?;
        if agent.contains_key("revertCommit") {
            let header = self
                .read(id)
                .await?
                .ok_or(ErrorKind::NotFound)?
                .into_fields();
            if committing_revert(&header, &agent) {
                self.commit_staged(line, roster).await?;
            }
        } else if agent.contains_key("revertNow") {
            self.put_unstaged_back(id, &agent).await?;
        }
        Ok(())
    }

    /// Commit the cut and durably prepare native rewind before the next prompt.
    pub(crate) async fn commit_revert(
        &self,
        id: &str,
        roster: std::sync::Arc<crate::roster::Roster>,
    ) -> io::Result<Option<String>> {
        // (Every turn asks, and most have none to wait for.)
        let header = self.read(id).await?.ok_or(ErrorKind::NotFound)?.into_fields();
        if header.get("revert").is_none_or(Value::is_null) {
            return Ok(None);
        }
        let line = self.rewinding(id).await;
        self.commit_staged(&line, roster).await
    }

    async fn commit_staged(
        &self,
        line: &Rewinding,
        roster: std::sync::Arc<crate::roster::Roster>,
    ) -> io::Result<Option<String>> {
        let id = line.session();
        let header = self
            .read(id)
            .await?
            .ok_or(ErrorKind::NotFound)?
            .into_fields();
        let Some(cut) = header
            .get("revert")
            .and_then(|value| value["messageID"].as_str())
            .map(str::to_owned)
        else {
            return Ok(None);
        };
        let cut_row = cut.clone();
        let (session, place) = (id.to_owned(), self.undo_place(id));
        self.mutate_existing(id, move |folder| {
            place.ready(folder)?;
            let db = folder.join(TRANSCRIPT);
            if !db.exists() {
                super::write_messages(folder, vec![])?;
            }
            let mut db = open_transcript(&db)?;
            db.pragma_update(None, "synchronous", "FULL")
                .map_err(io::Error::other)?;
            let tx = db.transaction().map_err(io::Error::other)?;
            let mut agent = read_agent(folder)?;
            let kept = KeptNotes::of(&tx, &agent)?;
            let rows = super::cut_rows(&tx, &cut_row)?;
            let removed = rows.removed.iter().filter_map(|row| row["id"].as_str()).collect::<BTreeSet<_>>();
            let planned = agent.get("revertCommit").and_then(Value::as_str) == Some(&cut_row);
            if !planned {
                if removed.is_empty() {
                    return Err(ErrorKind::NotFound.into());
                }
                let header = super::read_header(folder, &session)?.ok_or(ErrorKind::NotFound)?;
                let places = kept.undo().places(&cut_row)?;
                super::cut_threads(folder, &header, &mut agent, &rows, Some(&roster), &places)?;
            }
            // (Together with the messages, also where an earlier try saved only the plan.)
            kept.undo().cut(&cut_row, &removed, agent.get("threads").and_then(Value::as_object))?;
            if !planned {
                kept.file(&mut agent)?;
                for key in REVERT {
                    agent.remove(key);
                }
                // The durable plan is the forward recovery record. If the
                // process stops before the SQLite commit or header write,
                // finish the same cut without planning a second rewind.
                agent.insert("revertCommit".into(), json!(cut_row));
                files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
            }
            let _rewriting = super::rewrites::begin(folder);
            tx.execute(
                "DELETE FROM message WHERE position >= (SELECT position FROM message WHERE id=?1)",
                [&cut_row],
            )
            .map_err(io::Error::other)?;
            tx.commit().map_err(io::Error::other)
        })
        .await?;
        self.change_header(id, |header| {
            header.remove("revert");
        })
        .await?;
        // The header is the completion point. A crash before removing this
        // marker is harmless; recovery only acts on a matching staged Undo.
        if let Err(error) = self
            .snapshot_edit(id, |agent| {
                agent.remove("revertCommit");
            })
            .await
        {
            eprintln!("Kuvo could not clear the completed Undo record for {id}: {error}");
        }
        self.settle_own(line, false).await;
        Ok(Some(cut))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        session::{
            Delivery, EventEnvelope, ModelRef, Outcome, PermissionMode, TurnEvent, TurnInput,
            TurnKind, TurnResult,
        },
        turn_projection::Projection,
        turn_runtime::TurnWriter,
    };

    fn git(directory: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args(args)
            .current_dir(directory)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    /// A conversation in `directory`, its header's metadata `metadata`, and its rows.
    async fn conversation(
        home: &Path,
        id: &str,
        directory: &Path,
        metadata: Value,
        rows: Vec<Value>,
    ) -> SessionStore {
        let store = SessionStore::new(home.join("agents/sessions"));
        let folder = home.join("agents/sessions").join(id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("session.json"),
            json!({
                "id": id, "projectID": "stand", "agent": "build", "metadata": metadata,
                "location": {"directory": directory},
                "model": {"providerID": "codex-cli", "id": "one"},
                "time": {"created": 1, "updated": 1},
            })
            .to_string(),
        )
        .unwrap();
        assert!(store.write_messages(id, rows).await.unwrap());
        store
    }

    use kuvo_store::now_ms_u64 as now;
    fn user(id: &str, text: &str) -> Value {
        json!({"type": "user", "id": id, "text": text, "time": {"created": now()}})
    }
    fn marked(id: &str, text: &str, kuvo: Value) -> Value {
        let mut row = user(id, text);
        row["metadata"] = json!({"kuvo": kuvo});
        row
    }
    fn answer(id: &str) -> Vec<Value> {
        vec![
            json!({"type": "assistant", "id": format!("{id}_said"), "time": {"created": now()},
                "parts": [{"type": "text", "text": "Done."}]}),
            json!({"type": "idle", "id": format!("{id}_end"), "outcome": "succeeded", "time": {"created": now()}}),
        ]
    }
    fn summary(id: &str, status: &str) -> Value {
        json!({"type": "compaction", "id": id, "reason": "auto", "status": status, "time": {"created": now(), "completed": now()}})
    }

    /// Which of the person's messages show Edit, as a read of the conversation says.
    async fn editable(store: &SessionStore, id: &str) -> Vec<String> {
        let mut page = store
            .message_page(id, None, 50, super::super::MessageOrder::OldestFirst)
            .await
            .unwrap()
            .unwrap();
        store
            .mark_editable(id, &mut page.messages, super::super::MessageOrder::OldestFirst)
            .await;
        page.messages
            .iter()
            .filter(|row| row["canEdit"] == true)
            .map(|row| row["id"].as_str().unwrap().to_owned())
            .collect()
    }

    fn replacement(words: &str) -> crate::inbox::Input {
        crate::inbox::Input::new(
            "msg_replacement".into(),
            words.into(),
            Vec::new(),
            crate::inbox::Delivery::Steer,
        )
    }

    async fn user_rows(store: &SessionStore, id: &str) -> Vec<String> {
        let page = store
            .message_page(id, None, 50, super::super::MessageOrder::OldestFirst)
            .await
            .unwrap()
            .unwrap();
        page.messages
            .iter()
            .filter(|row| row["type"] == "user")
            .map(|row| row["id"].as_str().unwrap().to_owned())
            .collect()
    }

    #[tokio::test]
    async fn routine_aliases_follow_the_rows_kept_by_removal_undo_and_edit() {
        let home = tempfile::tempdir().unwrap();
        let id = "ses_cut";
        let folder = home.path().join("chats/chat_1");
        std::fs::create_dir_all(&folder).unwrap();
        let mut rows = Vec::new();
        for name in ["remove", "first", "edit", "undo"] {
            rows.push(marked(name, name, json!({"routineAliases":[format!("alias_{name}"), "shared"]})));
            rows.extend(answer(name));
        }
        let store = conversation(home.path(), id, &folder, json!({}), rows).await;
        store.remove_messages(id, vec!["remove".into()]).await.unwrap();
        assert!(!store.has_message(id, "alias_remove").await.unwrap());
        assert!(store.has_message(id, "shared").await.unwrap());
        store.change_header(id, |header| {
            header.insert("revert".into(), json!({"messageID":"undo"}));
        }).await.unwrap();
        assert_eq!(store.commit_revert(id, Default::default()).await.unwrap().as_deref(), Some("undo"));
        assert!(!store.has_message(id, "alias_undo").await.unwrap());
        store.edit_resend(id, "edit", replacement("Again"), None, None).await.unwrap();
        assert!(!store.has_message(id, "alias_edit").await.unwrap());
        assert!(store.has_message(id, "alias_first").await.unwrap());
        assert!(store.has_message(id, "shared").await.unwrap());
    }

    // In a bot's own folder (no Git there, so no files kept): Edit is on each message the person
    // wrote, and on no other agent's letter, wake-up or note of the box's, new or from before marks.
    #[tokio::test]
    async fn in_a_bots_conversation_the_messages_you_wrote_can_be_edited_and_no_one_elses() {
        let home = tempfile::tempdir().unwrap();
        let id = "ses_mira";
        let folder = home.path().join("bots/bot_mira");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("session"), id).unwrap();
        let mut rows = vec![user("msg_yours", "Check the build")];
        rows.extend(answer("msg_yours"));
        rows.push(marked(
            "msg_letter",
            "[Message from Ada · ses_ada]\n\nLook at the tests",
            json!({"parts": {"words": "Look at the tests", "mail": {"name": "Ada", "session": "ses_ada"}}}),
        ));
        rows.extend(answer("msg_letter"));
        rows.push(marked("msg_wake", "[Wake-up] Check the build", json!({"wake": {"occurrence": 1}})));
        rows.extend(answer("msg_wake"));
        rows.push(marked(
            "msg_note",
            "[Session finished] \"Parser\" (address ses_p), after 3 min:\nAll done.",
            json!({"note": {"from": "Its sessions", "line": "“Parser” finished"}}),
        ));
        rows.extend(answer("msg_note"));
        rows.push(user("msg_old_letter", "[Message from Ada · ses_ada]\n\nAnd the docs"));
        rows.push(user("msg_old_wake", "[Wake-up] Every morning"));
        rows.push(user("msg_group_work", "[Work from Team · Ada]\n\nWrite the release notes"));
        rows.push(user("msg_group_chat", "[Group chat \"Team\"]\n\nDiscuss the release notes"));
        rows.push(user("msg_again", "And the docs too"));
        rows.extend(answer("msg_again"));
        let store = conversation(
            home.path(),
            id,
            &folder,
            json!({"kuvo": {"bot": "bot_mira"}}),
            rows,
        )
        .await;
        assert_eq!(editable(&store, id).await, ["msg_yours", "msg_again"]);
        assert!(store.edit_available(id, "msg_yours", true).await.unwrap());
        for theirs in ["msg_letter", "msg_wake", "msg_note", "msg_old_letter", "msg_old_wake", "msg_group_work", "msg_group_chat"] {
            assert!(!store.edit_available(id, theirs, true).await.unwrap(), "{theirs}");
            let refused = store
                .edit_resend(id, theirs, replacement("Mine now"), None, None)
                .await
                .unwrap_err();
            assert_eq!(refused.to_string(), NOT_EDITABLE);
        }
        assert_eq!(user_rows(&store, id).await.len(), 9, "nothing was taken out");
    }

    /// What takes back what an agent changed, as far as the conversation is asked. As it's called, a
    /// retry of an earlier one comes too, at once or once the edit has its record.
    #[derive(Default)]
    struct Own {
        record: Option<PathBuf>,
        retry: std::sync::Mutex<Option<tokio::task::JoinHandle<io::Result<super::super::Stands>>>>,
        memory: std::sync::Mutex<Option<(Vec<(String, Option<String>)>, Vec<String>)>>,
        said: std::sync::Mutex<BTreeMap<String, bool>>,
        words: Vec<String>,
        store: std::sync::OnceLock<SessionStore>,
    }

    impl super::super::OwnChanges for Own {
        fn take_back<'a>(&'a self, _line: &'a Rewinding, going: super::super::Going) -> BoxFuture<'a, io::Result<Stays>> {
            Box::pin(async move {
                let memory = going.memory(&BTreeMap::new()).await?;
                let was = |file: &super::super::MemoryFile| file.was.clone().map(|was| String::from_utf8(was).unwrap());
                let files = memory.files.iter().map(|file| (file.path.file_name().unwrap().to_string_lossy().into_owned(), was(file))).collect();
                *self.memory.lock().unwrap() = Some((files, memory.stay));
                *self.said.lock().unwrap() = going.said(self.words.clone()).await?;
                let (store, record) = (self.store.get().unwrap().clone(), self.record.clone());
                let mut retry = tokio::spawn(async move {
                    let line = store.rewinding(&going.session).await;
                    let _ = tokio::time::timeout(Duration::from_millis(300), async {
                        while record.as_ref().is_some_and(|record| !record.exists()) { tokio::task::yield_now().await; }
                    }).await;
                    store.stands(&line, &going.cut).await
                });
                let early = tokio::time::timeout(Duration::from_millis(100), &mut retry).await;
                *self.retry.lock().unwrap() = Some(retry);
                assert!(early.is_err(), "it looked while the messages were on their way: {early:?}");
                Ok(Stays::default())
            })
        }
        fn settle<'a>(&'a self, _line: &'a Rewinding, _told: bool) -> BoxFuture<'a, io::Result<Stays>> {
            Box::pin(async { Ok(Stays::default()) })
        }
    }

    fn with_own(store: &SessionStore, own: Own) -> Arc<Own> {
        let own = Arc::new(own);
        let _ = own.store.set(store.clone());
        store.use_own_changes(own.clone());
        own
    }

    // A retry took an edit under way for one that was stopped, and put its messages back; and what
    // an Undo had just taken back, as its messages were still there.
    #[tokio::test]
    async fn what_finishes_an_undo_cut_short_waits_for_the_one_under_way() {
        use super::super::Stands;
        for (edits, waits_for_record) in [(true, false), (true, true), (false, false)] {
            let home = tempfile::tempdir().unwrap();
            let id = "ses_line";
            let folder = home.path().join("chats/chat_1");
            std::fs::create_dir_all(&folder).unwrap();
            let mut rows = vec![user("msg_first", "Hello")];
            rows.extend(answer("msg_first"));
            rows.push(user("msg_cut", "Change your job"));
            rows.extend(answer("msg_cut"));
            let store = conversation(home.path(), id, &folder, json!({}), rows).await;
            let record = waits_for_record.then(|| home.path().join("agents/sessions").join(id).join("edit-resend-v1.json"));
            let own = with_own(&store, Own { record, ..Own::default() });
            let stands = if edits {
                store.edit_resend(id, "msg_cut", replacement("Leave your job"), None, None).await.unwrap();
                Stands::Gone
            } else {
                store.stage_revert(id, "msg_cut").await.unwrap();
                Stands::TakenBack("msg_cut".into())
            };
            let retry = own.retry.lock().unwrap().take().unwrap();
            assert_eq!(retry.await.unwrap().unwrap(), stands);
            assert_eq!(store.has_message(id, "msg_cut").await.unwrap(), !edits);
        }
    }

    // Most turns change nothing of a bot's memory.
    #[tokio::test]
    async fn only_turns_that_changed_a_bots_memory_are_noted_and_it_goes_back_to_any_of_them() {
        let home = tempfile::tempdir().unwrap();
        let id = "ses_mira";
        let bot = home.path().join("bots/bot_mira");
        std::fs::create_dir_all(&bot).unwrap();
        std::fs::write(bot.join("session"), id).unwrap();
        std::fs::write(bot.join("MEMORY.md"), "first").unwrap();
        let store = conversation(home.path(), id, &bot, json!({"kuvo": {"bot": "bot_mira"}}), Vec::new()).await;
        let mut rows = Vec::new();
        for turn in 0..12 {
            let message = format!("msg_{turn:02}");
            rows.push(user(&message, "Go on"));
            store.write_messages(id, rows.clone()).await.unwrap();
            store.keep_memory(id, vec![message.clone()]).await.unwrap();
            let ran = now();
            if turn == 5 || turn == 8 { std::fs::write(bot.join("MEMORY.md"), format!("from {turn}")).unwrap(); }
            rows.push(json!({"type": "assistant", "id": format!("{message}_said"), "time": {"created": ran}, "content": [
                {"type": "tool", "id": format!("call_{turn:02}"), "name": "shell", "state": {"status": "completed", "output": format!("Scheduled 17-w{turn:02} for noon")},
                    "time": {"created": ran, "ran": ran, "completed": now() + 5}}]}));
            store.write_messages(id, rows.clone()).await.unwrap();
            store.close_memory(id, true).await.unwrap();
            tokio::time::sleep(Duration::from_millis(8)).await;
        }
        let noted = store.read_undo(id, |undo| undo.noted(About::Memory)).await.unwrap();
        assert_eq!(Vec::from_iter(noted), ["msg_00", "msg_05", "msg_08"], "the first says since when");
        let words = vec!["Scheduled [0-9]+-w03".to_owned(), "Scheduled [0-9]+-w08".into(), "call_11".into(), "Go on".into(), "nowhere".into()];
        let own = with_own(&store, Own { words: words.clone(), ..Own::default() });
        let back = |was: &str| Some((vec![("MEMORY.md".to_owned(), Some(was.to_owned()))], Vec::new()));
        for (cut, came) in [("msg_10", Some(Default::default())), ("msg_08", back("from 5")), ("msg_07", back("from 5")), ("msg_05", back("first")), ("msg_02", back("first")), ("msg_00", back("first"))] {
            store.stage_revert(id, cut).await.unwrap();
            let retry = own.retry.lock().unwrap().take().unwrap();
            retry.await.unwrap().unwrap();
            assert_eq!(*own.memory.lock().unwrap(), came, "{cut}");
            // (Said by the person, or nowhere: not there.)
            let goes = |turn: &str| cut <= turn;
            assert_eq!(*own.said.lock().unwrap(), BTreeMap::from([(words[0].clone(), goes("msg_03")), (words[1].clone(), goes("msg_08")), (words[2].clone(), true)]), "{cut}");
            store.clear_revert(id).await.unwrap();
        }
    }

    // In a chat's folder: editing takes the conversation back to the message and sends the new
    // words; the files stay as they are now, and no history of them is started there.
    #[tokio::test]
    async fn editing_in_a_chat_takes_the_conversation_back_and_leaves_its_files_as_they_are() {
        let home = tempfile::tempdir().unwrap();
        let id = "ses_chat";
        let folder = home.path().join("chats/chat_1");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("notes.txt"), "before\n").unwrap();
        let mut rows = vec![user("msg_first", "Hello")];
        rows.extend(answer("msg_first"));
        rows.push(user("msg_edited", "Write the notes"));
        rows.extend(answer("msg_edited"));
        rows.push(user("msg_later", "Shorter"));
        rows.extend(answer("msg_later"));
        let store = conversation(home.path(), id, &folder, json!({}), rows).await;
        // What the agent wrote meanwhile.
        std::fs::write(folder.join("notes.txt"), "after\n").unwrap();
        std::fs::write(folder.join("new.txt"), "made\n").unwrap();
        assert_eq!(editable(&store, id).await, ["msg_first", "msg_edited", "msg_later"]);
        // Waiting in line: one of yours, another agent's letter, your answer on a card, and a
        // group chat's work.
        let mut letter = crate::inbox::Input::new(
            "msg_waiting_letter".into(),
            "[Message from Ada · ses_ada]\n\nThe tests pass".into(),
            Vec::new(),
            crate::inbox::Delivery::Queue,
        );
        letter.metadata = json!({"kuvo": {"parts": {"words": "The tests pass", "mail": {"name": "Ada", "session": "ses_ada"}}}})
            .as_object()
            .cloned();
        let waiting = crate::inbox::Input::new(
            "msg_waiting_yours".into(),
            "And a summary".into(),
            Vec::new(),
            crate::inbox::Delivery::Queue,
        );
        let work = crate::inbox::Input::new(
            "msg_waiting_work".into(),
            "[Work from Team · Ada]\n\nWrite the release notes".into(),
            Vec::new(),
            crate::inbox::Delivery::Queue,
        );
        let answer = crate::inbox::Input::new(
            "msg_waiting_answer".into(),
            "[The user answered] Yes".into(),
            Vec::new(),
            crate::inbox::Delivery::Steer,
        );
        store.edit_line(id, |line| (line.inputs = vec![waiting, letter, answer, work], true)).await.unwrap().unwrap();
        let sent = store
            .edit_resend(id, "msg_edited", replacement("Write better notes"), None, None)
            .await
            .unwrap();
        assert_eq!(sent.text, "Write better notes");
        assert_eq!(user_rows(&store, id).await, ["msg_first"], "taken back to the message");
        let line = store.line(id).await.unwrap().unwrap();
        assert_eq!(
            line.iter().map(|input| input.id.as_str()).collect::<Vec<_>>(),
            ["msg_replacement", "msg_waiting_letter", "msg_waiting_work"],
            "yours waiting go (and your answer), the letter and the group's work wait on"
        );
        assert_eq!(line[0].text, "Write better notes");
        assert_eq!(std::fs::read_to_string(folder.join("notes.txt")).unwrap(), "after\n");
        assert_eq!(std::fs::read_to_string(folder.join("new.txt")).unwrap(), "made\n");
        assert!(!folder.join(".git").exists(), "no repository made");
        assert!(!home.path().join("agents/snapshots").exists(), "no history of the files kept");
        assert!(!home.path().join("agents/sessions").join(id).join(super::super::edit_resend::JOURNAL).exists());
    }

    // A summary the agent made: going back to before it isn't offered (the agent may hold no way
    // back there, or know what came after from the summary); one that failed doesn't count.
    #[tokio::test]
    async fn nothing_from_before_a_summary_can_be_edited() {
        let home = tempfile::tempdir().unwrap();
        let id = "ses_long";
        let folder = home.path().join("chats/chat_2");
        std::fs::create_dir_all(&folder).unwrap();
        let mut rows = vec![user("msg_before", "Start")];
        rows.extend(answer("msg_before"));
        rows.push(summary("msg_summary", "completed"));
        rows.push(user("msg_after", "Go on"));
        rows.extend(answer("msg_after"));
        rows.push(summary("msg_failed", "failed"));
        rows.push(user("msg_last", "Again"));
        rows.extend(answer("msg_last"));
        let store = conversation(home.path(), id, &folder, json!({}), rows).await;
        assert_eq!(editable(&store, id).await, ["msg_after", "msg_last"]);
        let refused = store
            .edit_resend(id, "msg_before", replacement("Begin"), None, None)
            .await
            .unwrap_err();
        assert_eq!(refused.to_string(), NOT_EDITABLE);
        assert_eq!(user_rows(&store, id).await.len(), 3);
    }

    // In a project, where an edit takes the files back too, a summary stops it the same way.
    #[tokio::test]
    async fn in_a_project_nothing_from_before_a_summary_can_be_edited_either() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        git(&project, &["init", "-q"]);
        std::fs::write(project.join("notes.txt"), "before\n").unwrap();
        let id = "ses_project";
        let store = conversation(home.path(), id, &project, json!({}), Vec::new()).await;
        for message in ["msg_before", "msg_after"] {
            assert!(store.snapshot_start(id, message, &project).await.unwrap());
        }
        store
            .snapshot_finish(id, vec!["msg_before".into(), "msg_after".into()])
            .await
            .unwrap();
        let mut rows = vec![user("msg_before", "Start")];
        rows.extend(answer("msg_before"));
        rows.push(summary("msg_summary", "completed"));
        rows.push(user("msg_after", "Go on"));
        rows.extend(answer("msg_after"));
        assert!(store.write_messages(id, rows).await.unwrap());
        assert_eq!(editable(&store, id).await, ["msg_after"]);
    }

    // A project whose Git folder is gone: as in a chat, with no error. A folder that gets Git
    // later: the project's rule, so a message from before has no files kept and no Edit.
    #[tokio::test]
    async fn a_folder_that_loses_or_gains_git_follows_the_rule_it_has_now() {
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        git(&project, &["init", "-q"]);
        std::fs::write(project.join("notes.txt"), "before\n").unwrap();
        let id = "ses_was_git";
        let store = conversation(home.path(), id, &project, json!({}), Vec::new()).await;
        assert!(store.snapshot_start(id, "msg_kept", &project).await.unwrap());
        store.snapshot_finish(id, vec!["msg_kept".into()]).await.unwrap();
        let mut rows = vec![user("msg_kept", "Write the notes")];
        rows.extend(answer("msg_kept"));
        assert!(store.write_messages(id, rows).await.unwrap());
        std::fs::write(project.join("notes.txt"), "after\n").unwrap();
        std::fs::remove_dir_all(project.join(".git")).unwrap();
        assert_eq!(editable(&store, id).await, ["msg_kept"]);
        store
            .edit_resend(id, "msg_kept", replacement("Write better notes"), None, None)
            .await
            .unwrap();
        assert!(user_rows(&store, id).await.is_empty());
        assert_eq!(std::fs::read_to_string(project.join("notes.txt")).unwrap(), "after\n");

        let chat = home.path().join("chats/chat_3");
        std::fs::create_dir_all(&chat).unwrap();
        let id = "ses_now_git";
        let mut rows = vec![user("msg_before_git", "Hello")];
        rows.extend(answer("msg_before_git"));
        let store = conversation(home.path(), id, &chat, json!({}), rows).await;
        assert_eq!(editable(&store, id).await, ["msg_before_git"]);
        git(&chat, &["init", "-q"]);
        assert!(editable(&store, id).await.is_empty());
        let refused = store
            .edit_resend(id, "msg_before_git", replacement("Hi"), None, None)
            .await
            .unwrap_err();
        assert_eq!(refused.to_string(), FILES_GONE);
        assert_eq!(user_rows(&store, id).await, ["msg_before_git"]);
    }

    async fn idle_rows(store: &SessionStore, id: &str) -> usize {
        let page = store
            .message_page(id, None, 50, super::super::MessageOrder::OldestFirst)
            .await
            .unwrap()
            .unwrap();
        page.messages
            .iter()
            .filter(|row| row["type"] == "idle")
            .count()
    }

    // #5089: a turn whose agent had answered showed as working for as long as Git took to keep
    // what it changed (here another conversation's snapshot of the same repository holds it).
    #[tokio::test]
    async fn a_turn_shows_ended_while_what_it_changed_is_still_being_kept() {
        let scratch = tempfile::tempdir().unwrap();
        let project = scratch.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        git(&project, &["init", "-q"]);
        std::fs::write(project.join("notes.txt"), "before\n").unwrap();
        let store = SessionStore::new(scratch.path().join("agents/sessions"));
        let id = "ses_keeping";
        let folder = scratch.path().join("agents/sessions").join(id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("session.json"),
            json!({
                "id": id, "projectID": "stand", "agent": "build",
                "location": {"directory": project},
                "model": {"providerID": "codex-cli", "id": "one"},
                "time": {"created": 1, "updated": 1},
            })
            .to_string(),
        )
        .unwrap();
        let input = TurnInput {
            id: "msg_keeping1".into(),
            kind: TurnKind::AgentStarted,
            model: ModelRef {
                provider: "codex-cli".into(),
                id: "one".into(),
                variant: None,
            },
            instructions: String::new(),
            permissions: PermissionMode::AskFirst,
            plan: false,
            start_cancel: Default::default(),
            bot: false,
        };
        assert!(store.snapshot_start(id, &input.id, &project).await.unwrap());
        let mut writer =
            Projection::start(store.clone(), id.into(), "build".into(), &input, None, None)
                .await
                .unwrap()
                .with_snapshots(TurnSnapshots::new(project.clone(), vec![input.id.clone()]));
        // What the turn did, and its agent's end.
        writer.apply(&EventEnvelope {
            position: None,
            delivery: Delivery::Live,
            event: TurnEvent::Tool { id: "make".into(), name: "shell".into(), state: crate::session::ToolState::Running { input: json!({}) }, metadata: Default::default() },
        }).await.unwrap();
        std::fs::write(project.join("notes.txt"), "after\n").unwrap();
        let held = store.snapshots.hold(&project).await;
        let end = tokio::spawn(async move {
            writer
                .apply(&EventEnvelope {
                    position: None,
                    delivery: Delivery::Live,
                    event: TurnEvent::Finished(TurnResult {
                        outcome: Outcome::Succeeded,
                        took_prompt: true,
                        missed: Vec::new(),
                    }),
                })
                .await
        });
        let mut shown = false;
        for _ in 0..500 {
            if idle_rows(&store, id).await == 1 {
                shown = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(shown, "the turn's end waited for the repository snapshot");
        // The turn isn't over for the conversation until what it changed is kept.
        assert!(!end.is_finished());
        drop(held);
        end.await.unwrap().unwrap();
        let kept = store.file_notes(id, [input.id.clone()]).await.unwrap();
        assert_eq!(
            kept[&input.id].files.as_deref(),
            Some(&["notes.txt".to_owned()][..])
        );
    }

    /// What's written of a conversation: `agent.json` each time it's another file, and what its
    /// database's log gets. (A reader that stays keeps the log from being folded in meanwhile.)
    struct Written {
        folder: PathBuf,
        _reader: rusqlite::Connection,
        record: Option<std::time::SystemTime>,
        log: u64,
    }
    impl Written {
        fn of(folder: PathBuf) -> Self {
            let reader = rusqlite::Connection::open(folder.join(TRANSCRIPT)).unwrap();
            reader.query_row("SELECT count(*) FROM message", [], |_| Ok(())).unwrap();
            let mut written = Self { folder, _reader: reader, record: None, log: 0 };
            written.since_the_last_look();
            written
        }
        fn since_the_last_look(&mut self) -> [u64; 2] {
            let record = std::fs::metadata(self.folder.join("agent.json")).unwrap();
            let log = std::fs::metadata(self.folder.join(format!("{TRANSCRIPT}-wal"))).map_or(0, |log| log.len());
            let again = self.record.replace(record.modified().unwrap()) != self.record;
            [if again { record.len() } else { 0 }, log.saturating_sub(std::mem::replace(&mut self.log, log))]
        }
    }

    // #7063: `agent.json` had a note of each message and each agent's place before it, and every
    // turn wrote all of them again, several times: megabytes a turn in a conversation of months.
    #[tokio::test]
    async fn a_turn_saves_its_own_notes_and_none_of_those_before_it() {
        const ID: &str = "ses_months";
        let mut turns = Vec::new();
        for earlier in [0u64, 2_000] {
            let scratch = tempfile::tempdir().unwrap();
            let project = scratch.path().join("project");
            std::fs::create_dir_all(&project).unwrap();
            git(&project, &["init", "-q"]);
            std::fs::write(project.join("notes.txt"), "before\n").unwrap();
            let store = conversation(scratch.path(), ID, &project, json!({}), vec![user("msg_first", "Start")]).await;
            let (mut notes, mut places) = (Map::new(), Map::new());
            for turn in 0..earlier {
                let at = now() - (earlier - turn) * 60_000;
                notes.insert(format!("msg_{turn:024}"), json!({"before": "a".repeat(40), "at": at, "files": ["src/one.rs", "src/two.rs"], "after": "b".repeat(40), "until": at + 30_000}));
                places.insert(format!("msg_{turn:024}"), json!({"seen": format!("msg_{turn:024}"), "seenSteers": []}));
            }
            let folder = store.folder(ID).unwrap();
            std::fs::write(folder.join("agent.json"), json!({
                "inbox": [], "threads": {"codex-cli": {"state": {}, "seen": "msg_first", "beforePrompts": places}}, "snapshots": notes,
            }).to_string()).unwrap();
            let mut written = Written::of(folder);
            for message in ["msg_next", "msg_after"] {
                let mut turn = Vec::new();
                store.write_messages(ID, vec![user(message, "Go on")]).await.unwrap();
                written.since_the_last_look();
                store.handover(ID, "codex-cli", message, false, None).await.unwrap();
                turn.push(("told", written.since_the_last_look()));
                assert!(store.snapshot_start(ID, message, &project).await.unwrap());
                turn.push(("begun", written.since_the_last_look()));
                std::fs::write(project.join("notes.txt"), message).unwrap();
                TurnSnapshots::new(project.clone(), vec![message.into()]).finish(&store, ID).await.unwrap();
                turn.push(("ended", written.since_the_last_look()));
                eprintln!("after {earlier} turns, {message} [agent.json, log]: {turn:?}");
                turns.push(turn.iter().map(|(_, [record, log])| record + log).sum::<u64>());
            }
            let status = store.revert_status(ID, "msg_after").await.unwrap();
            // (No tool of the agent's ran, so what changed is said to be yours.)
            assert_eq!((&status["canRestoreFiles"], &status["left"]), (&json!(true), &json!(["notes.txt"])), "{status}");
        }
        // (The first turn after an update takes in what there was, once.)
        let [_, short, _, long] = turns[..] else { panic!("{turns:?}") };
        assert!(long < 120_000 && long < short * 2, "a turn wrote {long} bytes after 2,000 others, and {short} after none");
    }

    async fn soon<T>(what: &str, waits: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(30), waits).await.unwrap_or_else(|_| panic!("it still waits for {what}"))
    }

    // The first sign that its agent read a message is the tool that changes the files: they were kept
    // before, as nothing ran. So going back to that message leaves what it did before, and takes back
    // the rest.
    #[tokio::test]
    async fn a_message_read_as_the_next_tool_runs_is_undone_to_the_files_before_it() {
        let scratch = tempfile::tempdir().unwrap();
        let project = scratch.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        git(&project, &["init", "-q"]);
        let file = project.join("notes.txt");
        std::fs::write(&file, "before\n").unwrap();
        let id = "ses_next_tool";
        let mut sent = crate::inbox::Input::new("msg_sent".into(), "Also this".into(), vec![], crate::inbox::Delivery::Steer);
        sent.steer_receipt = Some(serde_json::from_value(json!({
            "provider": "codex-cli", "taken": true, "receipt": {"thread": "", "turn": "", "message": "msg_sent"},
        })).unwrap());
        let store = conversation(scratch.path(), id, &project, json!({}), vec![user("msg_first", "Start")]).await;
        store.edit_line(id, move |line| (line.inputs.push(sent), true)).await.unwrap();
        assert!(store.snapshot_start(id, "msg_first", &project).await.unwrap());
        let input = TurnInput {
            id: "msg_first".into(),
            kind: TurnKind::AgentStarted,
            model: ModelRef { provider: "codex-cli".into(), id: "one".into(), variant: None },
            instructions: String::new(),
            permissions: PermissionMode::AskFirst,
            plan: false,
            start_cancel: Default::default(),
            bot: false,
        };
        let mut writer = Projection::start(store.clone(), id.into(), "build".into(), &input, None, None)
            .await
            .unwrap()
            .with_snapshots(TurnSnapshots::new(project.clone(), vec!["msg_first".into()]));
        let edit = |tool: &str, done: bool| {
            let input = json!({"path": "notes.txt"});
            let state = if done { crate::session::ToolState::Completed { input, content: vec![] } } else { crate::session::ToolState::Running { input } };
            EventEnvelope { position: None, delivery: Delivery::Live, event: TurnEvent::Tool { id: tool.into(), name: "edit".into(), state, metadata: Default::default() } }
        };
        let taken = TurnEvent::Message { id: "msg_sent".into(), read: crate::session::MessageRead::AfterStep };
        writer.apply(&edit("one", false)).await.unwrap();
        writer.apply(&EventEnvelope { position: None, delivery: Delivery::Live, event: taken }).await.unwrap();
        std::fs::write(&file, "above\n").unwrap();
        writer.apply(&edit("one", true)).await.unwrap();
        soon("the files", writer.files_kept_ahead()).await;
        // (Git is too slow for anything begun only now.)
        let held = store.snapshots.hold(&project).await;
        soon("the next tool", writer.apply(&edit("two", false))).await.unwrap();
        std::fs::write(&file, "below\n").unwrap();
        drop(held);
        writer.apply(&edit("two", true)).await.unwrap();
        let end = TurnEvent::Finished(TurnResult { outcome: Outcome::Succeeded, took_prompt: true, missed: vec![] });
        soon("the turn's end", writer.apply(&EventEnvelope { position: None, delivery: Delivery::Live, event: end })).await.unwrap();

        assert_eq!(editable(&store, id).await, ["msg_first", "msg_sent"]);
        store.edit_resend(id, "msg_sent", replacement("Not this"), None, None).await.unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "above\n");
    }

    // Its agent goes on to change files before Git has kept what they were as it read the message:
    // that message isn't offered, and Kuvo says why. The one before it still takes all of it back.
    #[tokio::test]
    async fn a_message_whose_files_werent_kept_in_time_cant_be_undone_to_with_them() {
        let scratch = tempfile::tempdir().unwrap();
        let project = scratch.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        git(&project, &["init", "-q"]);
        let file = project.join("notes.txt");
        std::fs::write(&file, "before\n").unwrap();
        let id = "ses_too_late";
        let mut sent = crate::inbox::Input::new("msg_sent".into(), "Also this".into(), vec![], crate::inbox::Delivery::Steer);
        sent.steer_receipt = Some(serde_json::from_value(json!({
            "provider": "codex-cli", "taken": true, "receipt": {"thread": "", "turn": "", "message": "msg_sent"},
        })).unwrap());
        let store = conversation(scratch.path(), id, &project, json!({}), vec![user("msg_first", "Start")]).await;
        store.edit_line(id, move |line| (line.inputs.push(sent), true)).await.unwrap();
        assert!(store.snapshot_start(id, "msg_first", &project).await.unwrap());
        let input = TurnInput {
            id: "msg_first".into(),
            kind: TurnKind::AgentStarted,
            model: ModelRef { provider: "codex-cli".into(), id: "one".into(), variant: None },
            instructions: String::new(),
            permissions: PermissionMode::AskFirst,
            plan: false,
            start_cancel: Default::default(),
            bot: false,
        };
        let mut writer = Projection::start(store.clone(), id.into(), "build".into(), &input, None, None)
            .await
            .unwrap()
            .with_snapshots(TurnSnapshots::new(project.clone(), vec!["msg_first".into()]));
        let live = |event| EventEnvelope { position: None, delivery: Delivery::Live, event };
        let edit = |state| live(TurnEvent::Tool { id: "edit".into(), name: "edit".into(), state, metadata: Default::default() });
        let held = store.snapshots.hold(&project).await;
        let input = json!({"path": "notes.txt"});
        // (The turn goes on while Git is busy: neither its message nor its tool waits for it.)
        soon("the message", writer.apply(&live(TurnEvent::Message { id: "msg_sent".into(), read: crate::session::MessageRead::Now }))).await.unwrap();
        soon("the tool", writer.apply(&edit(crate::session::ToolState::Running { input: input.clone() }))).await.unwrap();
        std::fs::write(&file, "after\n").unwrap();
        // (As offered, without asking Git if it's still kept: this holds Git.)
        let Some(Going::Files(_, offered)) = soon("what's offered", store.edit_candidates(id, "msg_first", true)).await.unwrap() else { panic!("in a project") };
        assert_eq!(offered.keys().collect::<Vec<_>>(), ["msg_first"], "while it works");
        drop(held);
        soon("the tool's end", writer.apply(&edit(crate::session::ToolState::Completed { input, content: vec![] }))).await.unwrap();
        soon("the turn's end", writer.apply(&live(TurnEvent::Finished(TurnResult { outcome: Outcome::Succeeded, took_prompt: true, missed: vec![] })))).await.unwrap();

        assert_eq!(editable(&store, id).await, ["msg_first"]);
        assert_eq!(store.revert_status(id, "msg_sent").await.unwrap()["warning"], UNSURE_WARNING);
        let refused = store.edit_resend(id, "msg_sent", replacement("Not this"), None, None).await.unwrap_err();
        assert_eq!(refused.to_string(), FILES_UNSURE);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "after\n");
        store.edit_resend(id, "msg_first", replacement("Start over"), None, None).await.unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "before\n");
    }

    /// A turn under way in a Git project whose files are `files`.
    struct Turn {
        scratch: tempfile::TempDir,
        project: PathBuf,
        store: SessionStore,
        writer: Projection,
    }
    impl Turn {
        const ID: &str = "ses_turn";
        async fn new(files: &[(&str, &str)]) -> Self {
            let scratch = tempfile::tempdir().unwrap();
            let project = scratch.path().join("project");
            std::fs::create_dir_all(&project).unwrap();
            git(&project, &["init", "-q"]);
            for (name, words) in files {
                std::fs::write(project.join(name), words).unwrap();
            }
            let store = conversation(scratch.path(), Self::ID, &project, json!({}), vec![user("msg_first", "Start")]).await;
            assert!(store.snapshot_start(Self::ID, "msg_first", &project).await.unwrap());
            let input = TurnInput {
                id: "msg_first".into(),
                kind: TurnKind::AgentStarted,
                model: ModelRef { provider: "codex-cli".into(), id: "one".into(), variant: None },
                instructions: String::new(),
                permissions: PermissionMode::AskFirst,
                plan: false,
                start_cancel: Default::default(),
                bot: false,
            };
            let writer = Projection::start(store.clone(), Self::ID.into(), "build".into(), &input, None, None).await.unwrap()
                .with_snapshots(TurnSnapshots::new(project.clone(), vec!["msg_first".into()]));
            Self { scratch, project, store, writer }
        }
        async fn says(&mut self, event: TurnEvent) {
            self.writer.apply(&EventEnvelope { position: None, delivery: Delivery::Live, event }).await.unwrap();
        }
        async fn tool(&mut self, name: &str, done: bool) {
            let input = json!({"command": "make"});
            let state = if done { crate::session::ToolState::Completed { input, content: vec![] } } else { crate::session::ToolState::Running { input } };
            self.says(TurnEvent::Tool { id: name.into(), name: "shell".into(), state, metadata: Default::default() }).await;
        }
        async fn ends(&mut self) {
            self.says(TurnEvent::Finished(TurnResult { outcome: Outcome::Succeeded, took_prompt: true, missed: vec![] })).await;
        }
        fn file(&self, name: &str) -> PathBuf {
            self.project.join(name)
        }
        fn read(&self, name: &str) -> Option<String> {
            std::fs::read_to_string(self.file(name)).ok()
        }
        async fn status(&self) -> Value {
            self.store.revert_status(Self::ID, "msg_first").await.unwrap()
        }
    }

    // You change a file while the agent thinks, and then it does too: only who was last is known, so
    // Undo goes back to the turn's start. Redo brings back exactly what the two of you made of it.
    #[tokio::test]
    async fn a_file_you_and_then_the_agent_changed_comes_back_with_redo() {
        let mut turn = Turn::new(&[("notes.txt", "start\n")]).await;
        std::fs::write(turn.file("notes.txt"), "start\nyours\r\n").unwrap();
        turn.tool("one", false).await;
        std::fs::write(turn.file("notes.txt"), "start\nyours\r\nthe agent's").unwrap();
        turn.tool("one", true).await;
        turn.ends().await;
        turn.store.stage_revert(Turn::ID, "msg_first").await.unwrap();
        assert_eq!(turn.read("notes.txt").as_deref(), Some("start\n"));
        assert_eq!(turn.store.clear_revert(Turn::ID).await.unwrap(), json!({}));
        assert_eq!(turn.read("notes.txt").as_deref(), Some("start\nyours\r\nthe agent's"));
    }

    // Redo looks at what changed since the Undo, as Undo does at what changed since the turn: one you
    // changed stays, one you made where Undo took one away too, and the answer names them.
    #[tokio::test]
    async fn redo_leaves_what_you_changed_since_the_undo() {
        let mut turn = Turn::new(&[("notes.txt", "start\n"), ("other.txt", "start\n")]).await;
        turn.tool("one", false).await;
        for name in ["notes.txt", "other.txt", "made.txt"] {
            std::fs::write(turn.file(name), "the agent's\n").unwrap();
        }
        turn.tool("one", true).await;
        turn.ends().await;
        turn.store.stage_revert(Turn::ID, "msg_first").await.unwrap();
        assert_eq!((turn.read("notes.txt").as_deref(), turn.read("made.txt")), (Some("start\n"), None));
        std::fs::write(turn.file("notes.txt"), "yours\n").unwrap();
        std::fs::write(turn.file("made.txt"), "yours\n").unwrap();
        // (Undone again meanwhile: yours is no more the agent's than before.)
        let again = turn.store.stage_revert(Turn::ID, "msg_first").await.unwrap();
        assert_eq!(again["left"], json!(["made.txt", "notes.txt"]), "{again}");
        let redone = turn.store.clear_revert(Turn::ID).await.unwrap();
        assert_eq!(redone["left"], json!(["made.txt", "notes.txt"]), "{redone}");
        assert_eq!(redone["warning"], "made.txt and notes.txt stay as they are now: they may have changes the agent didn’t make.");
        assert_eq!(turn.read("notes.txt").as_deref(), Some("yours\n"));
        assert_eq!(turn.read("made.txt").as_deref(), Some("yours\n"));
        assert_eq!(turn.read("other.txt").as_deref(), Some("the agent's\n"));
    }

    // While a command runs, nobody can tell what it changes from what you do. So all that Undo
    // overwrites or deletes then comes back with Redo, to the byte.
    #[tokio::test]
    async fn what_undo_takes_back_from_a_running_commands_time_comes_back_whole() {
        let mut turn = Turn::new(&[("notes.txt", "start\n"), ("gone.txt", "start\n"), ("folder.txt", "start\n")]).await;
        turn.tool("build", false).await;
        let yours: Vec<u8> = (0..=255u8).cycle().take(300_000).chain(*b"\r\nlast\r").collect();
        std::fs::write(turn.file("notes.txt"), &yours).unwrap();
        std::fs::remove_file(turn.file("gone.txt")).unwrap();
        std::fs::remove_file(turn.file("folder.txt")).unwrap();
        std::fs::create_dir_all(turn.file("folder.txt/deep")).unwrap();
        std::fs::write(turn.file("folder.txt/deep/new.txt"), &yours).unwrap();
        std::fs::write(turn.file("run.sh"), "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(turn.file("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
            std::os::unix::fs::symlink("notes.txt", turn.file("link")).unwrap();
        }
        turn.tool("build", true).await;
        turn.ends().await;
        turn.store.stage_revert(Turn::ID, "msg_first").await.unwrap();
        for name in ["notes.txt", "gone.txt", "folder.txt"] {
            assert_eq!(turn.read(name).as_deref(), Some("start\n"), "{name}");
        }
        assert!(!turn.file("run.sh").exists());
        assert_eq!(turn.store.clear_revert(Turn::ID).await.unwrap(), json!({}));
        assert_eq!(std::fs::read(turn.file("notes.txt")).unwrap(), yours);
        assert_eq!(std::fs::read(turn.file("folder.txt/deep/new.txt")).unwrap(), yours);
        assert!(!turn.file("gone.txt").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_ne!(std::fs::metadata(turn.file("run.sh")).unwrap().permissions().mode() & 0o100, 0);
            assert_eq!(std::fs::read_link(turn.file("link")).unwrap(), Path::new("notes.txt"));
        }
    }

    // A file nothing keeps (the agent had Git ignore it) is in the place of one that would go back,
    // or that Redo would: it couldn't be put back once overwritten, so it stays.
    #[tokio::test]
    async fn a_file_that_isnt_kept_is_never_overwritten() {
        let mut turn = Turn::new(&[("cache.txt", "start\n")]).await;
        turn.tool("one", false).await;
        std::fs::remove_file(turn.file("cache.txt")).unwrap();
        std::fs::write(turn.file(".gitignore"), "cache.txt\n").unwrap();
        turn.tool("one", true).await;
        turn.ends().await;
        std::fs::write(turn.file("cache.txt"), "yours\n").unwrap();
        let undone = turn.store.stage_revert(Turn::ID, "msg_first").await.unwrap();
        assert_eq!(undone["left"], json!(["cache.txt"]), "{undone}");
        assert_eq!((turn.read("cache.txt").as_deref(), turn.read(".gitignore")), (Some("yours\n"), None));
    }
    #[tokio::test]
    async fn redo_never_overwrites_a_file_that_isnt_kept() {
        let mut turn = Turn::new(&[]).await;
        turn.tool("one", false).await;
        std::fs::write(turn.file("made.txt"), "the agent's\n").unwrap();
        turn.tool("one", true).await;
        turn.ends().await;
        turn.store.stage_revert(Turn::ID, "msg_first").await.unwrap();
        std::fs::write(turn.file(".gitignore"), "made.txt\n").unwrap();
        std::fs::write(turn.file("made.txt"), "yours\n").unwrap();
        let redone = turn.store.clear_revert(Turn::ID).await.unwrap();
        assert_eq!(redone["left"], json!(["made.txt"]), "{redone}");
        assert_eq!(turn.read("made.txt").as_deref(), Some("yours\n"));
    }

    // Another conversation's tool runs in the same repository as the agent's own: what changes then
    // can be either's, so it stays. One at work in another folder doesn't matter.
    #[tokio::test]
    async fn what_changes_while_another_session_works_here_too_stays() {
        for here in [true, false] {
            let mut turn = Turn::new(&[("notes.txt", "start\n"), ("src.txt", "start\n")]).await;
            let folder = if here { turn.project.join("inside") } else { turn.scratch.path().join("elsewhere") };
            std::fs::create_dir_all(&folder).unwrap();
            conversation(turn.scratch.path(), "ses_other", &folder, json!({}), vec![
                json!({"type": "assistant", "id": "msg_works", "time": {"created": now()}, "content": [
                    {"type": "tool", "id": "build", "name": "shell", "state": {"status": "running"}, "time": {"created": now(), "ran": now()}}]}),
            ]).await;
            turn.tool("one", false).await;
            std::fs::write(turn.file("notes.txt"), "someone's\n").unwrap();
            turn.tool("one", true).await;
            turn.ends().await;
            let status = turn.status().await;
            let named = json!(["notes.txt"]);
            let wanted = if here { (&json!([]), &named) } else { (&named, &Value::Null) };
            assert_eq!((&status["paths"], &status["left"]), wanted, "{status}");
        }
    }
}
