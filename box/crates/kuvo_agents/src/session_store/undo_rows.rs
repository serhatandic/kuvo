//! What Undo needs of a conversation beside its messages, kept as rows of its own database, so that
//! a turn saves only its own: a note for each message (the project's files around its turn, a bot's
//! memory around it) and, for each agent, how far it had been told the conversation before each
//! prompt. They're read only where Undo, Edit or a handover needs them, and go in the same
//! transaction as the messages they're of.
//!
//! COMPAT(2027-03-11): `Old` is their form in `agent.json`, where 0.8.0's betas and earlier kept them. Each
//! conversation's is taken in once (`opened`), but not while an update is on trial: the Kuvo it may
//! go back to reads only that, and refuses a database at version 2. Until then what's changed is
//! changed there. `Old` goes after 0.8.0's first update, but for `beforePrompts`, which is also how a
//! move between computers brings those.

use super::{FORMAT, SessionStore, TRANSCRIPT, open_transcript, read_agent, snapshot_notes::Note, write_messages};
use kuvo_os::timer_fires::{self, Timer};
use kuvo_store::{files, kuvo_updates::on_trial, sqlite};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    time::Duration,
};

/// The version of a conversation's database that has these. (An older Kuvo doesn't write to it, as it
/// would leave them behind.)
pub(super) const VERSION: u32 = 2;

fn schema(db: &Connection) -> rusqlite::Result<()> {
    // `at` is there until there's nothing left to forget of the note, and `unfinished` while its turn
    // goes on: each has an index of only those. A note is JSON (`Note`); one that can't be read stays as it came.
    db.execute_batch(
        "CREATE TABLE undo_note(about TEXT NOT NULL, message TEXT NOT NULL, at INTEGER, unfinished INTEGER, note TEXT NOT NULL);
         CREATE UNIQUE INDEX undo_note_message ON undo_note(about, message);
         CREATE INDEX undo_note_at ON undo_note(about, at) WHERE at IS NOT NULL;
         CREATE INDEX undo_note_unfinished ON undo_note(about) WHERE unfinished IS NOT NULL;
         CREATE TABLE undo_memory_since(only INTEGER PRIMARY KEY CHECK(only=1), at INTEGER NOT NULL);
         CREATE TABLE before_prompt(agent TEXT NOT NULL, message TEXT NOT NULL, place TEXT NOT NULL, PRIMARY KEY(agent, message)) WITHOUT ROWID;
         CREATE TABLE undo_unread(name TEXT PRIMARY KEY, kept TEXT NOT NULL) WITHOUT ROWID;",
    )
}

/// What a note is about.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum About {
    /// The project's files.
    Files,
    /// A bot's memory.
    Memory,
}

impl About {
    fn name(self) -> &'static str {
        match self {
            Self::Files => "files",
            Self::Memory => "memory",
        }
    }
}

/// The notes and places, on a connection that has their tables.
pub(super) struct Undo<'a>(&'a Connection);

/// What an Edit takes away, as it was.
#[derive(Default, Deserialize, Serialize)]
pub(super) struct Taken {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    notes: Vec<(String, String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    places: Vec<(String, String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    since: Option<u64>,
}

fn read_note(raw: &str) -> Option<Note> {
    match serde_json::from_str(raw).ok()? {
        // (As the first betas of 0.7 kept it: the tree alone.)
        Value::String(before) => Some(Note::only_before(before)),
        note => serde_json::from_value(note).ok(),
    }
}

impl Undo<'_> {
    pub(super) fn note(&self, about: About, message: &str) -> io::Result<Option<Note>> {
        let raw: Option<String> = self.0
            .prepare_cached("SELECT note FROM undo_note WHERE about=?1 AND message=?2").map_err(io::Error::other)?
            .query_row((about.name(), message), |row| row.get(0)).optional().map_err(io::Error::other)?;
        Ok(raw.as_deref().and_then(read_note))
    }

    pub(super) fn notes_of<'m>(&self, about: About, messages: impl IntoIterator<Item = &'m str>) -> io::Result<BTreeMap<String, Note>> {
        let mut found = BTreeMap::new();
        for message in messages {
            if let Some(note) = self.note(about, message)? {
                found.insert(message.to_owned(), note);
            }
        }
        Ok(found)
    }

    pub(super) fn notes(&self, about: About) -> io::Result<BTreeMap<String, Note>> {
        self.listed("SELECT message, note FROM undo_note WHERE about=?1", about)
    }

    /// Those whose turn goes on, or was cut short.
    pub(super) fn unfinished(&self, about: About) -> io::Result<BTreeMap<String, Note>> {
        self.listed("SELECT message, note FROM undo_note WHERE about=?1 AND unfinished IS NOT NULL", about)
    }

    fn listed(&self, query: &str, about: About) -> io::Result<BTreeMap<String, Note>> {
        let mut query = self.0.prepare_cached(query).map_err(io::Error::other)?;
        let mut rows = query.query([about.name()]).map_err(io::Error::other)?;
        let mut notes = BTreeMap::new();
        while let Some(row) = rows.next().map_err(io::Error::other)? {
            let raw = row.get_ref(1).and_then(|raw| Ok(raw.as_str()?)).map_err(io::Error::other)?;
            if let Some(note) = read_note(raw) {
                notes.insert(row.get(0).map_err(io::Error::other)?, note);
            }
        }
        Ok(notes)
    }

    /// The messages with a note.
    pub(super) fn noted(&self, about: About) -> io::Result<BTreeSet<String>> {
        let mut query = self.0.prepare_cached("SELECT message FROM undo_note WHERE about=?1").map_err(io::Error::other)?;
        let noted = query.query_map([about.name()], |row| row.get(0)).map_err(io::Error::other)?;
        noted.collect::<Result<_, _>>().map_err(io::Error::other)
    }

    pub(super) fn set(&self, about: About, message: &str, note: &Note) -> io::Result<()> {
        self.set_raw(about.name(), message, &serde_json::to_string(note)?)
    }

    fn set_raw(&self, about: &str, message: &str, raw: &str) -> io::Result<()> {
        let note = read_note(raw);
        self.0.prepare_cached(
            "INSERT INTO undo_note(about, message, at, unfinished, note) VALUES(?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(about, message) DO UPDATE SET at=excluded.at, unfinished=excluded.unfinished, note=excluded.note",
        ).map_err(io::Error::other)?.execute(params![
            about,
            message,
            note.as_ref().filter(|note| about == About::Memory.name() || !note.is_only_time()).and_then(|note| note.at).filter(|at| i64::try_from(*at).is_ok()),
            note.as_ref().filter(|note| note.is_open()).map(|_| 1),
            raw,
        ]).map_err(io::Error::other)?;
        Ok(())
    }

    pub(super) fn remove(&self, about: About, message: &str) -> io::Result<()> {
        self.0.prepare_cached("DELETE FROM undo_note WHERE about=?1 AND message=?2").map_err(io::Error::other)?
            .execute((about.name(), message)).map_err(io::Error::other)?;
        Ok(())
    }

    /// Of a turn from before `oldest`, all that Undo still says is that its files are no longer kept:
    /// for that its note needs only its time.
    pub(super) fn forget_files_before(&self, oldest: u64) -> io::Result<()> {
        let mut old = self.0.prepare_cached("SELECT message FROM undo_note WHERE about=?1 AND at<?2").map_err(io::Error::other)?;
        let old = old.query_map((About::Files.name(), oldest), |row| row.get::<_, String>(0)).map_err(io::Error::other)?
            .collect::<Result<Vec<_>, _>>().map_err(io::Error::other)?;
        for message in old {
            if let Some(note) = self.note(About::Files, &message)? {
                self.set(About::Files, &message, &note.only_time())?;
            }
        }
        Ok(())
    }

    /// Those of a bot's memory from before `oldest` go.
    pub(super) fn forget_memory_before(&self, oldest: u64) -> io::Result<()> {
        self.0.execute("DELETE FROM undo_note WHERE about=?1 AND at<?2", (About::Memory.name(), oldest))
            .map(drop).map_err(io::Error::other)
    }

    /// Since when a turn without a note of the bot's memory is known to have changed nothing of it.
    pub(super) fn memory_since(&self) -> io::Result<Option<u64>> {
        self.0.query_row("SELECT at FROM undo_memory_since", [], |row| row.get(0)).optional().map_err(io::Error::other)
    }

    pub(super) fn memory_noted_from(&self, at: u64) -> io::Result<()> {
        self.0.execute("INSERT OR IGNORE INTO undo_memory_since VALUES(1, ?1)", [i64::try_from(at).unwrap_or(i64::MAX)]).map(drop).map_err(io::Error::other)
    }

    /// How far `agent` had been told the conversation before `prompt`: `seen` and `seenSteers`.
    pub(super) fn place(&self, agent: &str, prompt: &str) -> io::Result<Option<Value>> {
        let raw: Option<String> = self.0
            .query_row("SELECT place FROM before_prompt WHERE agent=?1 AND message=?2", (agent, prompt), |row| row.get(0))
            .optional().map_err(io::Error::other)?;
        Ok(raw.map(|raw| serde_json::from_str(&raw)).transpose()?)
    }

    /// (The first is the one that counts: a prompt can be handed over again.)
    pub(super) fn keep_place(&self, agent: &str, prompt: &str, place: &Value) -> io::Result<()> {
        self.0.execute("INSERT OR IGNORE INTO before_prompt VALUES(?1, ?2, ?3)", (agent, prompt, place.to_string()))
            .map(drop).map_err(io::Error::other)
    }

    /// Each agent's place before `prompt`.
    pub(super) fn places(&self, prompt: &str) -> io::Result<BTreeMap<String, Value>> {
        let mut query = self.0.prepare("SELECT agent, place FROM before_prompt WHERE message=?1").map_err(io::Error::other)?;
        let mut rows = query.query([prompt]).map_err(io::Error::other)?;
        let mut places = BTreeMap::new();
        while let Some(row) = rows.next().map_err(io::Error::other)? {
            let raw: String = row.get(1).map_err(io::Error::other)?;
            places.insert(row.get(0).map_err(io::Error::other)?, serde_json::from_str(&raw)?);
        }
        Ok(places)
    }

    fn has_places(&self, agent: &str) -> io::Result<bool> {
        self.0.query_row("SELECT EXISTS(SELECT 1 FROM before_prompt WHERE agent=?1)", [agent], |row| row.get(0)).map_err(io::Error::other)
    }

    /// The conversation is taken back to `cut`: what's kept of the rows `removed` goes with them, and
    /// so do the places of an agent that `agent.json` no longer has one of its own of (`threads`).
    pub(super) fn cut(&self, cut: &str, removed: &BTreeSet<&str>, threads: Option<&Map<String, Value>>) -> io::Result<()> {
        for about in [About::Files, About::Memory] {
            for (message, note) in self.ended_with(about, cut)? {
                self.set(about, &message, &note)?;
            }
            for message in removed {
                self.remove(about, message)?;
            }
        }
        let mut places = self.0.prepare("DELETE FROM before_prompt WHERE message=?1").map_err(io::Error::other)?;
        for message in removed {
            places.execute([message]).map_err(io::Error::other)?;
        }
        let agents: Vec<&str> = threads.into_iter().flat_map(Map::keys).map(String::as_str).collect();
        self.0.execute("DELETE FROM before_prompt WHERE agent NOT IN (SELECT value FROM json_each(?1))", [json!(agents).to_string()])
            .map(drop).map_err(io::Error::other)
    }

    /// `cut` was read during a turn: the notes of what's left of that turn, which ended there, as the
    /// files went back to what they were then.
    fn ended_with(&self, about: About, cut: &str) -> io::Result<Vec<(String, Note)>> {
        let Some(Note { before: Some(before), at, until: Some(until), .. }) = self.note(about, cut)? else { return Ok(Vec::new()) };
        let mut query = self.0.prepare(
            "SELECT message, note FROM undo_note WHERE about=?1 AND message<>?2 AND json_valid(note) AND json_extract(note, '$.until')=?3",
        ).map_err(io::Error::other)?;
        let mut rows = query.query((about.name(), cut, until)).map_err(io::Error::other)?;
        let mut ended = Vec::new();
        while let Some(row) = rows.next().map_err(io::Error::other)? {
            if let Some(note) = read_note(&row.get::<_, String>(1).map_err(io::Error::other)?) {
                ended.push((row.get(0).map_err(io::Error::other)?, Note { after: Some(before.clone()), until: at, ..note }));
            }
        }
        Ok(ended)
    }

    /// What `cut` can change, as it is before. (The places are all of them: which agents keep their
    /// own conversation is known only as it's cut.)
    pub(super) fn before_cut(&self, cut: &str, removed: &BTreeSet<&str>) -> io::Result<Taken> {
        let mut notes = Vec::new();
        for about in [About::Files, About::Memory] {
            let ended = self.ended_with(about, cut)?;
            let messages: BTreeSet<&str> = ended.iter().map(|(message, _)| message.as_str()).chain(removed.iter().copied()).collect();
            for message in messages {
                let raw: Option<String> = self.0
                    .query_row("SELECT note FROM undo_note WHERE about=?1 AND message=?2", (about.name(), message), |row| row.get(0))
                    .optional().map_err(io::Error::other)?;
                notes.extend(raw.map(|raw| (about.name().to_owned(), message.to_owned(), raw)));
            }
        }
        Ok(Taken { notes, places: self.rows("SELECT agent, message, place FROM before_prompt")?, since: None })
    }

    #[cfg(test)]
    fn all(&self) -> io::Result<Taken> {
        Ok(Taken {
            notes: self.rows("SELECT about, message, note FROM undo_note")?,
            places: self.rows("SELECT agent, message, place FROM before_prompt")?,
            since: self.memory_since()?,
        })
    }

    fn rows(&self, query: &str) -> io::Result<Vec<(String, String, String)>> {
        let mut query = self.0.prepare(query).map_err(io::Error::other)?;
        let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).map_err(io::Error::other)?;
        rows.collect::<Result<_, _>>().map_err(io::Error::other)
    }

    pub(super) fn put_back(&self, taken: &Taken) -> io::Result<()> {
        for (about, message, raw) in &taken.notes {
            self.set_raw(about, message, raw)?;
        }
        for place in &taken.places {
            self.0.execute("INSERT OR REPLACE INTO before_prompt VALUES(?1, ?2, ?3)", (&place.0, &place.1, &place.2)).map_err(io::Error::other)?;
        }
        taken.since.map_or(Ok(()), |at| self.memory_noted_from(at))
    }

    fn clear(&self) -> io::Result<()> {
        self.0.execute_batch("DELETE FROM undo_note; DELETE FROM undo_memory_since; DELETE FROM before_prompt;").map_err(io::Error::other)
    }
}

/// Where a conversation has them, for a change made together with one to its messages.
pub(super) enum Kept<'a> {
    Rows(&'a Connection),
    /// Still in `agent.json`, read into a database in memory until it's written (`Kept::file`).
    Filed(Connection),
}

impl<'a> Kept<'a> {
    /// `db`: the conversation's own.
    pub(super) fn of(db: &'a Connection, agent: &Map<String, Value>) -> io::Result<Self> {
        Ok(if has_rows(db)? { Self::Rows(db) } else { Self::Filed(Old::read(agent)?) })
    }

    pub(super) fn undo(&self) -> Undo<'_> {
        match self {
            Self::Rows(db) => Undo(db),
            Self::Filed(db) => Undo(db),
        }
    }

    pub(super) fn are_rows(&self) -> bool {
        matches!(self, Self::Rows(_))
    }

    /// Puts them back in what `agent.json` holds, where they're still kept there.
    pub(super) fn file(&self, agent: &mut Map<String, Value>) -> io::Result<()> {
        match self {
            Self::Rows(_) => Ok(()),
            Self::Filed(db) => Old::write(db, agent),
        }
    }
}

fn has_rows(db: &Connection) -> io::Result<bool> {
    let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0)).map_err(io::Error::other)?;
    Ok(version >= VERSION)
}

/// Whose they are, for a change of them. Its caller holds the conversation's lock.
#[derive(Clone)]
pub(super) struct Place {
    id: String,
    home: Option<PathBuf>,
}

/// Reads what's kept, wherever it is. Nothing is taken in for that.
pub(super) fn read<T>(folder: &Path, read: impl FnOnce(&Undo<'_>) -> io::Result<T>) -> io::Result<T> {
    // (First: they leave it only once they're rows, so without rows after this it had them.)
    let agent = read_agent(folder)?;
    #[cfg(test)]
    tests::meanwhile(folder, "between its two places");
    if has_moved(folder, &agent)? {
        return read(&Undo(&Old::read(&Map::new())?));
    }
    let file = folder.join(TRANSCRIPT);
    if file.try_exists()? {
        let db = sqlite::open_agent_index(&file, Duration::from_secs(1)).map_err(io::Error::other)?;
        if has_rows(&db)? {
            return read(&Undo(&db));
        }
    }
    read(&Undo(&Old::read(&agent)?))
}

/// Whether what's noted is of the folder before a move that was cut off once the conversation was moved.
fn has_moved(folder: &Path, agent: &Map<String, Value>) -> io::Result<bool> {
    let Some(to) = agent.get(MOVING) else { return Ok(false) };
    let header = FORMAT.read(&folder.join("session.json")).map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
    let header = header.ok_or(ErrorKind::NotFound)?;
    Ok(header.fields.get("location").and_then(|location| location.get("directory")) == Some(to))
}

pub(super) const MOVING_REDO: &str = "movingRedo";

/// The header commits a move. A staged Redo belongs only to the source, even
/// before the first writer calls end_move. Never present it to the destination
/// as a half-finished Undo, which would restore files into the new project.
pub(super) fn resolve_redo(folder: &Path, agent: &mut Map<String, Value>) -> io::Result<()> {
    if !agent.contains_key(MOVING) {
        return Ok(());
    }
    let moved = has_moved(folder, agent)?;
    let redo = agent.shift_remove(MOVING_REDO);
    if moved {
        for key in super::snapshot_notes::REVERT {
            agent.shift_remove(key);
        }
    } else if let Some(redo) = redo {
        let Value::Object(mut redo) = redo else {
            return Err(io::Error::new(ErrorKind::InvalidData, "Invalid staged Redo in agent.json"));
        };
        for key in super::snapshot_notes::REVERT {
            if let Some(value) = redo.shift_remove(key) {
                agent.insert(key.into(), value);
            }
        }
    }
    Ok(())
}

impl Place {
    /// Changes what's kept, as one change.
    pub(super) fn change<T>(&self, folder: &Path, change: impl FnOnce(&Undo<'_>) -> io::Result<T>) -> io::Result<T> {
        let Some(mut db) = self.opened(folder)? else {
            let mut agent = read_agent(folder)?;
            let before = agent.clone();
            let db = Old::read(&agent)?;
            let done = change(&Undo(&db))?;
            Old::write(&db, &mut agent)?;
            if agent != before {
                files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
            }
            return Ok(done);
        };
        let saving = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(io::Error::other)?;
        let done = change(&Undo(&saving))?;
        saving.commit().map_err(io::Error::other)?;
        Ok(done)
    }

    /// `agent` starts its own conversation afresh: it was told nothing before any earlier prompt.
    pub(super) fn forget_agent(&self, folder: &Path, agent: &str) -> io::Result<()> {
        if !read(folder, |undo| undo.has_places(agent))? {
            return Ok(());
        }
        self.change(folder, |undo| {
            undo.0.execute("DELETE FROM before_prompt WHERE agent=?1", [agent]).map(drop).map_err(io::Error::other)
        })
    }

    /// Ends a move to another folder on this computer, also one that was cut off (`MOVING`): where the
    /// conversation got there, what's noted goes.
    pub(super) fn end_move(&self, folder: &Path) -> io::Result<()> {
        let mut agent = read_agent(folder)?;
        if !agent.contains_key(MOVING) {
            return Ok(());
        }
        if has_moved(folder, &agent)? {
            let file = folder.join(TRANSCRIPT);
            if file.try_exists()? {
                let mut db = open_transcript(&file)?;
                if has_rows(&db)? {
                    let clearing = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(io::Error::other)?;
                    Undo(&clearing).clear()?;
                    clearing.commit().map_err(io::Error::other)?;
                }
            }
            Old::remove(&mut agent);
        }
        #[cfg(test)]
        tests::meanwhile(folder, "before agent.json forgets the move");
        agent.shift_remove(MOVING);
        files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)
    }

    /// Makes sure that they're in the conversation's database, before it's opened for a change of both.
    pub(super) fn ready(&self, folder: &Path) -> io::Result<()> {
        let written = last_written(folder);
        self.opened(folder)?;
        stays_as_old(folder, written)
    }

    /// The conversation's database, with what an earlier Kuvo kept in `agent.json` taken in. None while
    /// that has to stay there.
    pub(super) fn opened(&self, folder: &Path) -> io::Result<Option<Connection>> {
        self.end_move(folder)?;
        let file = folder.join(TRANSCRIPT);
        let there = file.try_exists()?;
        if self.home.as_deref().is_some_and(on_trial) {
            let rows = there && {
                let db = sqlite::open_agent_index(&file, Duration::from_secs(1)).map_err(io::Error::other)?;
                has_rows(&db)?
            };
            if !rows {
                return Ok(None);
            }
        }
        if !there {
            // (An array from before the databases keeps its notes beside it until it's taken in, as its
            // messages are next read or written.)
            if folder.join("messages.json").try_exists()? {
                return Ok(None);
            }
            write_messages(folder, Vec::new())?;
        }
        let mut agent = read_agent(folder)?;
        let mut db = open_transcript(&file)?;
        let rows = has_rows(&db)?;
        if rows && !Old::is_in(&agent) {
            return Ok(Some(db));
        }
        // The rows first, all at once: cut off before they're saved, nothing has changed; cut off
        // after, `agent.json` still has the same, and they're taken in again.
        let written = last_written(folder);
        let taking = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(io::Error::other)?;
        if !rows {
            schema(&taking).map_err(io::Error::other)?;
            taking.pragma_update(None, "user_version", VERSION).map_err(io::Error::other)?;
        }
        Old::take(&taking, &agent, Some(&self.id))?;
        Undo(&taking).forget_files_before(oldest())?;
        #[cfg(test)]
        tests::cut_off(folder, "before the rows are saved")?;
        taking.commit().map_err(io::Error::other)?;
        db.close().map_err(|(_, error)| io::Error::other(error))?;
        stays_as_old(folder, written)?;
        #[cfg(test)]
        tests::cut_off(folder, "before agent.json is written")?;
        if Old::is_in(&agent) {
            Old::remove(&mut agent);
            files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
        }
        open_transcript(&file).map(Some)
    }
}

/// When a message was last saved in `folder`, before anything is saved there now.
fn last_written(folder: &Path) -> Option<std::time::SystemTime> {
    [format!("{TRANSCRIPT}-wal"), TRANSCRIPT.to_owned()].into_iter()
        .filter_map(|name| std::fs::metadata(folder.join(name)).ok())
        .filter(|file| file.len() > 0)
        .filter_map(|file| file.modified().ok())
        .max()
}

/// Whether a turn was stopped just now is judged by when the conversation was last written, which
/// taking in its notes isn't. The log stays, with them in it, while someone else has it open.
fn stays_as_old(folder: &Path, written: Option<std::time::SystemTime>) -> io::Result<()> {
    let Some(written) = written else { return Ok(()) };
    for name in [TRANSCRIPT.to_owned(), format!("{TRANSCRIPT}-wal")] {
        match kuvo_os::files::set_modified(&folder.join(name), written) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

/// A day more than Undo keeps the files for, so that no note is cut short while it's still asked for.
pub(super) fn oldest() -> u64 {
    crate::snapshots::cutoff(crate::turn_projection::now()).saturating_sub(24 * 60 * 60 * 1000)
}

/// In `agent.json`, the folder a conversation is moving to on this computer: once it's there, what's
/// noted is of the folder before, and goes. (Its header says where it is, and is written after this.)
pub(super) const MOVING: &str = "movingTo";
pub(super) const FILES: &str = "snapshots";
pub(super) const MEMORY: &str = "memoryNotes";
const PLACES: &str = "beforePrompts";

/// COMPAT(2027-03-11): the form in `agent.json`. See the top of this file for when it goes.
pub(super) struct Old;

impl Old {
    fn is_in(agent: &Map<String, Value>) -> bool {
        agent.contains_key(FILES) || agent.contains_key(MEMORY)
            || agent.get("threads").and_then(Value::as_object).is_some_and(|threads| threads.values().any(|slot| slot.get(PLACES).is_some()))
    }

    pub(super) fn remove(agent: &mut Map<String, Value>) {
        for key in [FILES, MEMORY] {
            agent.shift_remove(key);
        }
        for slot in agent.get_mut("threads").and_then(Value::as_object_mut).into_iter().flat_map(Map::values_mut) {
            if let Some(slot) = slot.as_object_mut() {
                slot.shift_remove(PLACES);
            }
        }
    }

    fn read(agent: &Map<String, Value>) -> io::Result<Connection> {
        let db = Connection::open_in_memory().map_err(io::Error::other)?;
        schema(&db).map_err(io::Error::other)?;
        let taking = db.unchecked_transaction().map_err(io::Error::other)?;
        Self::take(&taking, agent, None)?;
        taking.commit().map_err(io::Error::other)?;
        Ok(db)
    }

    /// `told`: the conversation to name for what can't be read, as it's taken in for good.
    fn take(db: &Connection, agent: &Map<String, Value>, told: Option<&str>) -> io::Result<()> {
        let undo = Undo(db);
        let mut unread = 0;
        let aside = |name: &str, value: &Value| -> io::Result<()> {
            db.execute("INSERT OR REPLACE INTO undo_unread VALUES(?1, ?2)", (name, value.to_string())).map(drop).map_err(io::Error::other)
        };
        let memory = agent.get(MEMORY);
        let memory_turns = match memory {
            Some(Value::Object(notes)) => {
                if let Some(at) = notes.get("since").and_then(Value::as_u64) {
                    undo.memory_noted_from(at)?;
                }
                notes.get("turns")
            }
            other => other,
        };
        for (about, name, notes) in [(About::Files, FILES, agent.get(FILES)), (About::Memory, MEMORY, memory_turns)] {
            match notes {
                Some(Value::Object(notes)) => for (message, note) in notes {
                    let raw = note.to_string();
                    unread += usize::from(read_note(&raw).is_none());
                    undo.set_raw(about.name(), message, &raw)?;
                },
                Some(other) => {
                    unread += 1;
                    aside(name, other)?;
                }
                None => {}
            }
        }
        for (agent, slot) in agent.get("threads").and_then(Value::as_object).into_iter().flatten() {
            match slot.get(PLACES) {
                Some(Value::Object(places)) => for (prompt, place) in places {
                    db.prepare_cached("INSERT OR REPLACE INTO before_prompt VALUES(?1, ?2, ?3)").map_err(io::Error::other)?
                        .execute((agent, prompt, place.to_string())).map_err(io::Error::other)?;
                },
                Some(other) => {
                    unread += 1;
                    aside(&format!("{PLACES}:{agent}"), other)?;
                }
                None => {}
            }
        }
        if let Some(id) = told.filter(|_| unread > 0) {
            eprintln!("{unread} of the Undo notes of {id} can't be read. They're kept as they are.");
        }
        Ok(())
    }

    fn write(db: &Connection, agent: &mut Map<String, Value>) -> io::Result<()> {
        let undo = Undo(db);
        let (had_files, had_memory) = (agent.contains_key(FILES), agent.contains_key(MEMORY));
        Self::remove(agent);
        let raw = |raw: String| serde_json::from_str::<Value>(&raw);
        let (mut files, mut turns) = (Map::new(), Map::new());
        for (about, message, note) in undo.rows("SELECT about, message, note FROM undo_note ORDER BY message")? {
            if about == About::Files.name() { &mut files } else { &mut turns }.insert(message, raw(note)?);
        }
        if had_files || !files.is_empty() {
            agent.insert(FILES.into(), files.into());
        }
        let since = undo.memory_since()?;
        if had_memory || since.is_some() || !turns.is_empty() {
            let mut memory = Map::new();
            memory.extend(since.map(|at| ("since".to_owned(), json!(at))));
            memory.insert("turns".into(), turns.into());
            agent.insert(MEMORY.into(), memory.into());
        }
        Self::write_places(&undo, agent)?;
        // (A list that couldn't be read at all, as it was.)
        for (name, kept, _) in undo.rows("SELECT name, kept, '' FROM undo_unread")? {
            match name.split_once(':') {
                None if name == FILES || name == MEMORY => { agent.insert(name, raw(kept)?); }
                Some((PLACES, provider)) => if let Some(slot) = agent.get_mut("threads").and_then(|threads| threads.get_mut(provider)).and_then(Value::as_object_mut) {
                    slot.insert(PLACES.into(), raw(kept)?);
                },
                _ => {}
            }
        }
        Ok(())
    }

    /// Each agent's places in its slot, which is also how a move takes them along.
    pub(super) fn write_places(undo: &Undo<'_>, agent: &mut Map<String, Value>) -> io::Result<()> {
        let mut slots = agent.get_mut("threads").and_then(Value::as_object_mut);
        for (provider, prompt, place) in undo.rows("SELECT agent, message, place FROM before_prompt ORDER BY agent, message")? {
            if let Some(slot) = slots.as_mut().and_then(|slots| slots.get_mut(&provider)).and_then(Value::as_object_mut)
                && let Some(places) = slot.entry(PLACES).or_insert_with(|| json!({})).as_object_mut()
            {
                places.insert(prompt, serde_json::from_str(&place)?);
            }
        }
        Ok(())
    }
}

/// Before it looks again whether an update is still on trial.
const LATER: Duration = Duration::from_secs(2 * 60);

impl SessionStore {
    pub(super) fn undo_place(&self, id: &str) -> Place {
        Place { id: id.to_owned(), home: self.home() }
    }

    pub(super) async fn read_undo<T: Send + 'static>(
        &self,
        id: &str,
        look: impl FnOnce(&Undo<'_>) -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        let folder = self.folder(id).ok_or(ErrorKind::NotFound)?;
        tokio::task::spawn_blocking(move || read(&folder, look)).await?
    }

    pub(super) async fn change_undo(
        &self,
        id: &str,
        change: impl FnOnce(&Undo<'_>) -> io::Result<()> + Send + 'static,
    ) -> io::Result<()> {
        let place = self.undo_place(id);
        let there = self.mutate_existing(id, move |folder| place.change(folder, change)).await?;
        if there { Ok(()) } else { Err(ErrorKind::NotFound.into()) }
    }

    /// COMPAT(2027-03-11): takes in what earlier versions kept in `agent.json` of the conversations nobody goes on
    /// with, one at a time, once the update is confirmed. Any other is as it's next changed.
    pub async fn take_in_undo_notes(self) {
        let Some(home) = self.home() else { return };
        while on_trial(&home) || kuvo_os::power::sparing_battery() {
            timer_fires::sleep(Timer::TranscriptArraysRest, LATER).await;
        }
        let root = self.root.clone();
        let old = tokio::task::spawn_blocking(move || with_old_notes(&root)).await.map_err(io::Error::other).flatten();
        let old = match old {
            Ok(old) => old,
            Err(error) => return eprintln!("Kuvo couldn't look for older Undo notes: {error}"),
        };
        for id in old {
            while on_trial(&home) {
                timer_fires::sleep(Timer::TranscriptArraysRest, LATER).await;
            }
            let began = std::time::Instant::now();
            let place = self.undo_place(&id);
            if let Err(error) = self.mutate_existing(&id, move |folder| place.ready(folder)).await {
                eprintln!("Kuvo couldn't take in the older Undo notes of {id}: {error}. They stay as they are.");
            }
            // (Who reads its messages looks at each once more, as its database is another size.)
            let rest = (began.elapsed() * 20).clamp(Duration::from_millis(250), Duration::from_secs(60));
            timer_fires::sleep(Timer::TranscriptArraysRest, rest).await;
        }
    }
}

fn with_old_notes(root: &Path) -> io::Result<Vec<String>> {
    let entries = match std::fs::read_dir(root) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut old = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().filter(|id| super::valid_id(id)) else { continue };
        match read_agent(&entry.path()) {
            Ok(agent) if Old::is_in(&agent) => old.push(id.to_owned()),
            Ok(_) => {}
            Err(error) => eprintln!("The record of {id} can't be read, and stays as it is: {error}"),
        }
    }
    Ok(old)
}

#[cfg(test)]
pub(super) mod tests;
