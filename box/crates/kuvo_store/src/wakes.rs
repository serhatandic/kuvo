//! The wake-ups and watches a computer keeps (`wakes/wakes.db`), its bots' and its conversations'.
//! The running Kuvo is the only one that changes them, one transaction a change.
//!
//! A wake-up's `name` (`<due>-<letters>[-<repeat>]`) is what it's delivered by: a message of that
//! name goes into a conversation once, however often it's sent. So a wake-up is marked as being
//! sent, delivered, and only then settled: cut off in between, it's delivered again by its name.

use crate::{attachment_changes, files, format::ObjectFormat, sqlite};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use std::{io, path::Path};

mod from_betas;
pub mod from_files;

pub const FILE: &str = "wakes/wakes.db";
pub const FAMILY: &str = "Wake-ups and watches";
/// The most wake-ups one keeps waiting, and the most watches.
pub const WAKE_LIMIT: usize = 50;
pub const WATCH_LIMIT: usize = 20;
/// How much of what its agent did last is kept of each for an Undo, and for how long (ms).
const UNDO_LIMIT: usize = WAKE_LIMIT + WATCH_LIMIT;
const UNDO_KEPT: i64 = 30 * 86_400_000;

const STEPS: &[sqlite::Step] = &[|db| {
    db.execute_batch(
        "CREATE TABLE place (
            id TEXT PRIMARY KEY, session TEXT, directory TEXT NOT NULL, hold TEXT,
            retry_at INTEGER, retry_wait INTEGER) WITHOUT ROWID;
         CREATE TABLE wake (
            place TEXT NOT NULL, letters TEXT NOT NULL, name TEXT NOT NULL, due INTEGER, repeat TEXT,
            note TEXT NOT NULL, summary TEXT, made INTEGER NOT NULL, sending TEXT,
            PRIMARY KEY (place, letters)) WITHOUT ROWID;
         CREATE TABLE watch (
            place TEXT NOT NULL, letters TEXT NOT NULL, every TEXT NOT NULL, checks TEXT NOT NULL,
            note TEXT NOT NULL, summary TEXT, next INTEGER NOT NULL, reading TEXT NOT NULL,
            PRIMARY KEY (place, letters)) WITHOUT ROWID;
         CREATE TABLE sent (
            place TEXT NOT NULL, letters TEXT NOT NULL, name TEXT NOT NULL, delivery TEXT NOT NULL,
            session TEXT NOT NULL, made INTEGER NOT NULL, at INTEGER NOT NULL,
            PRIMARY KEY (place, letters)) WITHOUT ROWID;
         CREATE TABLE undo (
            place TEXT NOT NULL, id TEXT NOT NULL, what TEXT NOT NULL, at INTEGER NOT NULL,
            PRIMARY KEY (place, id)) WITHOUT ROWID;
         CREATE TABLE state (name TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;",
    )
}];

/// Whose they are: a bot (its ID; its conversation is in its own folder), or a conversation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Place {
    pub id: String,
    /// None for a bot.
    pub session: Option<String>,
    /// Where a conversation works.
    pub directory: String,
    /// What holds them: `paused` by the person, `archived`, `moving:<move>`, `restore-review`.
    pub hold: Option<String>,
    /// After one couldn't go: not before this time (s), and how long that wait was.
    pub retry: Option<(i64, i64)>,
}

impl Place {
    /// On its way to another computer: nothing goes, and nothing changes here until it's there.
    pub fn moving(&self) -> bool {
        self.hold.as_deref().is_some_and(|hold| hold == "moving" || hold.starts_with("moving:"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Wake {
    /// They name it for good; one that comes back keeps them.
    pub letters: String,
    pub name: String,
    /// When (s). None waits for the person to be back.
    pub due: Option<i64>,
    /// How often it comes back, with the time of day it keeps (`1d@0900`).
    pub repeat: Option<String>,
    pub note: String,
    pub summary: Option<String>,
    /// When it was set (ms).
    pub made: i64,
    /// The conversation it's being delivered to.
    pub sending: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Watch {
    pub letters: String,
    pub every: String,
    pub check: String,
    pub note: String,
    pub summary: Option<String>,
    /// When its check runs next (s).
    pub next: i64,
    pub reading: Reading,
}

/// What a watch's check printed so far, each as its sum.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Reading {
    /// What its conversation last heard. None: its first run sets it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<String>,
    /// The run before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    /// How many runs in a row each printed something new.
    pub streak: i64,
    /// When a change was first seen (s): a second look is to agree.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seen: Option<i64>,
    /// What the person allowed its check with (a digest of the command, its folder and your rules
    /// that ask about it), where one is needed. (Only on this computer: it doesn't go along when
    /// they move.)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub consent: Option<String>,
    /// Why its check may not run on its own now (its conversation was told), until it may.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waits: Option<Waits>,
    /// Why it no longer runs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paused: Option<String>,
    /// A change on its way to the conversation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alert: Option<Alert>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Waits {
    /// Its conversation asks before commands here, and the person didn't allow this one.
    Asks,
    /// A rule of theirs asks before this one, and they didn't allow it since.
    Ruled,
    /// The person's rules here refuse it.
    Refused,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Alert {
    pub id: String,
    pub sum: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation: Option<Observation>,
    /// The conversation it's being delivered to.
    #[serde(default, rename = "delivery_session", skip_serializing_if = "Option::is_none")]
    pub sending: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Observation {
    pub check: String,
    pub output: String,
    pub after: u64,
}

/// The last delivery of a wake-up.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Sent {
    pub letters: String,
    pub name: String,
    /// What it was delivered by: an earlier one's name where that one still waited there.
    pub delivery: String,
    pub session: String,
    /// When the wake-up was set (ms), and when it went.
    pub made: i64,
    pub at: i64,
}

/// A wake-up or watch that was canceled, as it was.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Canceled {
    Wake(Wake),
    Watch(Watch),
}

impl Canceled {
    pub fn letters(&self) -> &str {
        match self {
            Self::Wake(wake) => &wake.letters,
            Self::Watch(watch) => &watch.letters,
        }
    }
}

/// What its agent did to one that no longer shows in it, for an Undo of the messages it did so in.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Undo {
    /// The letters of the one it canceled, or the note's own.
    pub id: String,
    /// When (ms).
    pub at: i64,
    pub what: Done,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Done {
    Canceled(Canceled),
    /// It added `note` to the wake-up `on` that waits for the person.
    Noted { on: String, note: String },
}

/// All of one place's, as it's taken in and moved.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Contents {
    pub place: Place,
    pub wakes: Vec<Wake>,
    pub watches: Vec<Watch>,
    pub sent: Vec<Sent>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub undo: Vec<Undo>,
}

/// All of one place's in a folder that goes elsewhere or came from there: a deleted bot's, or that of
/// a conversation that ended.
pub const CARRIED: &str = "wakes.json";
const CARRIED_FORMAT: ObjectFormat = ObjectFormat::additive("Wake-ups carried in a folder");

impl Contents {
    pub fn save(&self, folder: &Path) -> io::Result<()> {
        let serde_json::Value::Object(fields) = serde_json::to_value(self)? else { unreachable!("a struct") };
        files::create_private_dirs(folder)?;
        files::write_atomic_through(&folder.join(CARRIED), &serde_json::to_vec(&CARRIED_FORMAT.encode(fields))?, folder)
    }

    /// As it goes to another computer: nobody was asked there about a watch's check, and its rules
    /// are its own.
    #[must_use]
    pub fn for_another_computer(mut self) -> Self {
        for watch in &mut self.watches {
            (watch.reading.consent, watch.reading.waits) = (None, None);
        }
        self
    }

    /// What `folder` brings for `id`; none where it brings none.
    pub fn carried(folder: &Path, id: &str) -> io::Result<Option<Self>> {
        Self::saved_in(folder, id)?.map_or_else(|| from_files::read(folder, id, !id.starts_with("ses_")), |all| Ok(Some(all)))
    }

    /// What `save` left in `folder`, for `id`.
    fn saved_in(folder: &Path, id: &str) -> io::Result<Option<Self>> {
        let kept = CARRIED_FORMAT.read(&folder.join(CARRIED)).map_err(|error| match &error {
            // (`InvalidData`: what's there says nothing, however often it's read.)
            crate::format::Error::Unreadable { source, .. } if source.downcast_ref::<io::Error>().is_none_or(|source| source.kind() == io::ErrorKind::InvalidData) =>
                io::Error::new(io::ErrorKind::InvalidData, error),
            _ => io::Error::other(error),
        })?;
        let Some(kept) = kept else { return Ok(None) };
        let mut all: Self = serde_json::from_value(kept.fields.into())?;
        all.place.id = id.to_owned();
        Ok(Some(all))
    }

    /// It's kept elsewhere: `folder` no longer brings any.
    pub fn leave(folder: &Path) -> io::Result<()> {
        files::remove_file_synced(&folder.join(CARRIED))?;
        from_files::remove(folder)
    }
}

pub struct Wakes;

impl sqlite::Schema for Wakes {
    const FILE: &'static str = FILE;
    const FAMILY: &'static str = FAMILY;
    const STEPS: &'static [sqlite::Step] = STEPS;
    type Tables<'a> = Tables<'a>;
    fn tables(db: &Connection) -> Tables<'_> {
        Tables(db)
    }
}

pub type Database = sqlite::Database<Wakes>;

/// Whether the bot or conversation `id` is on its way to another computer.
pub fn moving(home: &Path, id: &str) -> Result<bool, sqlite::Error> {
    let place = Database::of(home).read(|tables| from_files::known_of(tables, id).and_then(|()| tables.place(id)))?;
    Ok(place.is_some_and(|place| place.moving()))
}

/// The conversation `id`, archived or brought back: what it has waits while it's archived. A hold of
/// the person's own stays; a move's becomes archiving's.
pub fn hold_archived(home: &Path, id: &str, archived: bool) -> Result<(), sqlite::Error> {
    Database::of(home).write(|tables| {
        if !archived {
            from_files::let_go(tables, home, id)?;
        }
        let Some(mut place) = tables.place(id)? else { return Ok(()) };
        place.hold = match place.hold.as_deref() {
            None | Some("moving") if archived => Some("archived".into()),
            Some("archived" | "") if !archived => None,
            _ => return Ok(()),
        };
        tables.put_place(&place)
    })
}

pub struct Tables<'a>(&'a Connection);

type Kept<T> = Result<T, sqlite::Error>;

fn place(row: &Row<'_>) -> rusqlite::Result<Place> {
    Ok(Place {
        id: row.get(0)?,
        session: row.get(1)?,
        directory: row.get(2)?,
        hold: row.get(3)?,
        retry: row.get::<_, Option<i64>>(4)?.zip(row.get(5)?),
    })
}

fn wake(row: &Row<'_>) -> rusqlite::Result<Wake> {
    Ok(Wake {
        letters: row.get(0)?,
        name: row.get(1)?,
        due: row.get(2)?,
        repeat: row.get(3)?,
        note: row.get(4)?,
        summary: row.get(5)?,
        made: row.get(6)?,
        sending: row.get(7)?,
    })
}

fn watch(row: &Row<'_>) -> rusqlite::Result<(Watch, String)> {
    let watch = Watch {
        letters: row.get(0)?,
        every: row.get(1)?,
        check: row.get(2)?,
        note: row.get(3)?,
        summary: row.get(4)?,
        next: row.get(5)?,
        reading: Reading::default(),
    };
    Ok((watch, row.get(6)?))
}

fn sent(row: &Row<'_>) -> rusqlite::Result<Sent> {
    Ok(Sent { letters: row.get(0)?, name: row.get(1)?, delivery: row.get(2)?, session: row.get(3)?, made: row.get(4)?, at: row.get(5)? })
}

const WAKE: &str = "SELECT letters, name, due, repeat, note, summary, made, sending FROM wake WHERE place = ?1";
const WATCH: &str = "SELECT letters, every, checks, note, summary, next, reading FROM watch WHERE place = ?1";
const SENT: &str = "SELECT letters, name, delivery, session, made, at FROM sent WHERE place = ?1";

impl Tables<'_> {
    /// Everyone who has some, held or not, the bots first.
    pub fn places(&self) -> Kept<Vec<Place>> {
        let mut query = self.0.prepare_cached("SELECT id, session, directory, hold, retry_at, retry_wait FROM place ORDER BY session IS NOT NULL, id")?;
        let places = query.query_map([], place)?.collect::<Result<_, _>>()?;
        Ok(places)
    }

    pub fn place(&self, id: &str) -> Kept<Option<Place>> {
        Ok(self.0.prepare_cached("SELECT id, session, directory, hold, retry_at, retry_wait FROM place WHERE id = ?1")?.query_row([id], place).optional()?)
    }

    pub fn put_place(&self, place: &Place) -> Kept<()> {
        self.0.prepare_cached(
            "INSERT INTO place (id, session, directory, hold, retry_at, retry_wait) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (id) DO UPDATE SET session = excluded.session, directory = excluded.directory, hold = excluded.hold,
                retry_at = excluded.retry_at, retry_wait = excluded.retry_wait",
        )?.execute(params![place.id, place.session, place.directory, place.hold, place.retry.map(|retry| retry.0), place.retry.map(|retry| retry.1)])?;
        Ok(())
    }

    pub fn put_all(&self, all: &Contents) -> Kept<()> {
        let id = &all.place.id;
        self.put_place(&all.place)?;
        all.wakes.iter().try_for_each(|wake| self.put_wake(id, wake))?;
        all.watches.iter().try_for_each(|watch| self.put_watch(id, watch))?;
        all.sent.iter().try_for_each(|sent| self.put_sent(id, sent))?;
        all.undo.iter().try_for_each(|undo| self.put_undo(id, undo))
    }

    pub fn all(&self, id: &str) -> Kept<Option<Contents>> {
        let Some(place) = self.place(id)? else { return Ok(None) };
        Ok(Some(Contents { place, wakes: self.wakes(id)?, watches: self.watches(id)?, sent: self.sent(id)?, undo: self.undos(id)? }))
    }

    /// Everything of `id`'s goes.
    pub fn remove_place(&self, id: &str) -> Kept<()> {
        self.delete(&["place WHERE id", "wake WHERE place", "watch WHERE place", "sent WHERE place", "undo WHERE place"], id)
    }

    /// `id`'s wake-ups and watches are cancelled.
    pub fn cancel_all(&self, id: &str) -> Kept<()> {
        self.delete(&["wake WHERE place", "watch WHERE place", "undo WHERE place"], id)
    }

    fn delete(&self, tables: &[&str], id: &str) -> Kept<()> {
        for table in tables {
            self.0.prepare_cached(&format!("DELETE FROM {table} = ?1"))?.execute([id])?;
        }
        Ok(())
    }

    /// All that `from` has becomes `to`'s, which there is.
    pub fn hand_over(&self, from: &str, to: &str) -> Kept<()> {
        for table in ["wake", "watch", "sent", "undo"] {
            // (Letters are drawn anew for each: the same ones in both are the same wake-up.)
            self.0.prepare_cached(&format!("UPDATE OR IGNORE {table} SET place = ?2 WHERE place = ?1"))?.execute([from, to])?;
        }
        self.remove_place(from)
    }

    /// `place`'s wake-ups, the soonest first; those that wait for the person last.
    pub fn wakes(&self, place: &str) -> Kept<Vec<Wake>> {
        let mut query = self.0.prepare_cached(&format!("{WAKE} ORDER BY due IS NULL, due, name"))?;
        let wakes = query.query_map([place], wake)?.collect::<Result<_, _>>()?;
        Ok(wakes)
    }

    pub fn wake(&self, place: &str, letters: &str) -> Kept<Option<Wake>> {
        Ok(self.0.prepare_cached(&format!("{WAKE} AND letters = ?2"))?.query_row([place, letters], wake).optional()?)
    }

    pub fn put_wake(&self, place: &str, wake: &Wake) -> Kept<()> {
        attachment_changes::publishing_until_saved(&serde_json::to_vec(wake).map_err(io::Error::other)?);
        self.0.prepare_cached(
            "INSERT OR REPLACE INTO wake (place, letters, name, due, repeat, note, summary, made, sending) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?.execute(params![place, wake.letters, wake.name, wake.due, wake.repeat, wake.note, wake.summary, wake.made, wake.sending])?;
        Ok(())
    }

    /// Whether it was there.
    pub fn remove_wake(&self, place: &str, letters: &str) -> Kept<bool> {
        Ok(self.0.prepare_cached("DELETE FROM wake WHERE place = ?1 AND letters = ?2")?.execute([place, letters])? > 0)
    }

    pub fn watches(&self, place: &str) -> Kept<Vec<Watch>> {
        let mut query = self.0.prepare_cached(&format!("{WATCH} ORDER BY letters"))?;
        let rows = query.query_map([place], watch)?.collect::<Result<Vec<_>, _>>()?;
        rows.into_iter().map(read).collect()
    }

    pub fn watch(&self, place: &str, letters: &str) -> Kept<Option<Watch>> {
        self.0.prepare_cached(&format!("{WATCH} AND letters = ?2"))?.query_row([place, letters], watch).optional()?.map(read).transpose()
    }

    pub fn put_watch(&self, place: &str, watch: &Watch) -> Kept<()> {
        attachment_changes::publishing_until_saved(&serde_json::to_vec(watch).map_err(io::Error::other)?);
        self.0.prepare_cached(
            "INSERT OR REPLACE INTO watch (place, letters, every, checks, note, summary, next, reading) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?.execute(params![
            place, watch.letters, watch.every, watch.check, watch.note, watch.summary, watch.next,
            serde_json::to_string(&watch.reading).map_err(io::Error::other)?,
        ])?;
        Ok(())
    }

    /// Whether it was there.
    pub fn remove_watch(&self, place: &str, letters: &str) -> Kept<bool> {
        Ok(self.0.prepare_cached("DELETE FROM watch WHERE place = ?1 AND letters = ?2")?.execute([place, letters])? > 0)
    }

    /// When the soonest of `place`'s wake-ups is due.
    pub fn next_due(&self, place: &str) -> Kept<Option<i64>> {
        Ok(self.0.prepare_cached("SELECT min(due) FROM wake WHERE place = ?1")?.query_row([place], |row| row.get(0))?)
    }

    /// Earliest wake-up after the round checking the ones already due.
    pub fn next_due_after(&self, place: &str, at: i64) -> Kept<Option<i64>> {
        Ok(self.0.prepare_cached("SELECT min(due) FROM wake WHERE place = ?1 AND due > ?2")?
            .query_row(params![place, at], |row| row.get(0))?)
    }

    /// How many wake-ups and watches `place` has.
    pub fn count(&self, place: &str) -> Kept<(usize, usize)> {
        Ok(self.0.prepare_cached("SELECT (SELECT count(*) FROM wake WHERE place = ?1), (SELECT count(*) FROM watch WHERE place = ?1)")?
            .query_row([place], |row| Ok((row.get(0)?, row.get(1)?)))?)
    }

    /// Whether `letters` name something of `place`'s, or did lately.
    pub fn named(&self, place: &str, letters: &str) -> Kept<bool> {
        Ok(self.wake(place, letters)?.is_some() || self.watch(place, letters)?.is_some() || self.last_sent(place, letters)?.is_some())
    }

    pub fn sent(&self, place: &str) -> Kept<Vec<Sent>> {
        let mut query = self.0.prepare_cached(&format!("{SENT} ORDER BY letters"))?;
        let rows = query.query_map([place], sent)?.collect::<Result<_, _>>()?;
        Ok(rows)
    }

    pub fn last_sent(&self, place: &str, letters: &str) -> Kept<Option<Sent>> {
        Ok(self.0.prepare_cached(&format!("{SENT} AND letters = ?2"))?.query_row([place, letters], sent).optional()?)
    }

    pub fn put_sent(&self, place: &str, sent: &Sent) -> Kept<()> {
        self.0.prepare_cached(
            "INSERT OR REPLACE INTO sent (place, letters, name, delivery, session, made, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?.execute(params![place, sent.letters, sent.name, sent.delivery, sent.session, sent.made, sent.at])?;
        Ok(())
    }

    /// Forgets what went before `before` (ms) and doesn't come back.
    pub fn forget_sent(&self, before: i64) -> Kept<()> {
        self.0.prepare_cached(
            "DELETE FROM sent WHERE at < ?1 AND NOT EXISTS (SELECT 1 FROM wake WHERE wake.place = sent.place AND wake.letters = sent.letters)",
        )?.execute([before])?;
        Ok(())
    }

    pub fn put_undo(&self, place: &str, undo: &Undo) -> Kept<()> {
        let what = serde_json::to_string(&undo.what).map_err(io::Error::other)?;
        attachment_changes::publishing_until_saved(what.as_bytes());
        self.0.prepare_cached("INSERT OR REPLACE INTO undo (place, id, what, at) VALUES (?1, ?2, ?3, ?4)")?.execute(params![place, undo.id, what, undo.at])?;
        self.0.prepare_cached("DELETE FROM undo WHERE at < ?1")?.execute([undo.at - UNDO_KEPT])?;
        self.0.prepare_cached(
            "DELETE FROM undo WHERE place = ?1 AND id NOT IN (SELECT id FROM undo WHERE place = ?1 ORDER BY at DESC, id LIMIT ?2)",
        )?.execute(params![place, UNDO_LIMIT as i64])?;
        Ok(())
    }

    /// The oldest first. (One that can't be read can't be undone.)
    pub fn undos(&self, place: &str) -> Kept<Vec<Undo>> {
        let mut query = self.0.prepare_cached("SELECT id, what, at FROM undo WHERE place = ?1 ORDER BY at, id")?;
        let rows = query.query_map([place], |row| Ok((row.get(0)?, row.get::<_, String>(1)?, row.get(2)?)))?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows.into_iter().filter_map(|(id, what, at)| Some(Undo { id, at, what: serde_json::from_str(&what).ok()? })).collect())
    }

    pub fn forget_undo(&self, place: &str, id: &str) -> Kept<()> {
        self.0.prepare_cached("DELETE FROM undo WHERE place = ?1 AND id = ?2")?.execute([place, id])?;
        Ok(())
    }

    pub fn state(&self, name: &str) -> Kept<Option<String>> {
        Ok(self.0.prepare_cached("SELECT value FROM state WHERE name = ?1")?.query_row([name], |row| row.get(0)).optional()?)
    }

    pub fn put_state(&self, name: &str, value: &str) -> Kept<()> {
        self.0.prepare_cached("INSERT OR REPLACE INTO state (name, value) VALUES (?1, ?2)")?.execute([name, value])?;
        Ok(())
    }
}

fn read((watch, reading): (Watch, String)) -> Kept<Watch> {
    let reading = serde_json::from_str(&reading)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, format!("The watch {} can't be read.", watch.letters)))?;
    Ok(Watch { reading, ..watch })
}

/// A wake-up's name, by which it's delivered.
pub fn name(due: Option<i64>, letters: &str, repeat: Option<&str>) -> String {
    use crate::at_computer::BACK;
    match (due, repeat) {
        (None, _) => format!("{}-{letters}-{BACK}", kuvo_protocol::display_words::WHEN_BACK),
        (Some(due), None) => format!("{due}-{letters}"),
        (Some(due), Some(repeat)) => format!("{due}-{letters}-{repeat}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wake(due: Option<i64>, letters: &str) -> Wake {
        Wake {
            letters: letters.into(), name: name(due, letters, None), due, repeat: None, note: "Look".into(),
            summary: Some("A look".into()), made: 5, sending: None,
        }
    }

    #[test]
    fn all_of_a_place_comes_back_as_it_was_and_goes_whole() {
        let home = tempfile::tempdir().unwrap();
        let database = Database::of(home.path());
        let alert = Alert { id: "a1".into(), sum: "2/1 1".into(), message: "Changed".into(), observation: None, sending: Some("ses_a".into()) };
        let all = Contents {
            place: Place { id: "ses_a".into(), session: Some("ses_a".into()), directory: "/work".into(), hold: Some("archived".into()), retry: Some((9, 60)) },
            wakes: vec![wake(Some(10), "Soon"), wake(Some(20), "Late"), wake(None, "Back")],
            watches: vec![Watch {
                letters: "Wt1".into(), every: "5m".into(), check: "date".into(), note: "Say".into(), summary: None, next: 7,
                reading: Reading { last: Some("2/2 2".into()), streak: 1, alert: Some(alert), ..Reading::default() },
            }],
            sent: vec![Sent { letters: "Gone".into(), name: "1-Gone".into(), delivery: "1-Gone".into(), session: "ses_a".into(), made: 1, at: 2 }],
            undo: vec![Undo { id: "Nt1".into(), at: 3, what: Done::Noted { on: "Back".into(), note: "Too".into() } }],
        };
        let bot = Contents { place: Place { id: "bot_a".into(), ..Place::default() }, ..Contents::default() };
        database.write(|tables| { tables.put_all(&all)?; tables.put_all(&bot) }).unwrap();
        assert_eq!(database.read(|tables| tables.all("ses_a")).unwrap().as_ref(), Some(&all));
        assert_eq!(database.read(|tables| tables.places()).unwrap(), [bot.place.clone(), all.place.clone()], "bots first");
        database.write(|tables| tables.hand_over("ses_a", "bot_a")).unwrap();
        let given = database.read(|tables| tables.all("bot_a")).unwrap().unwrap();
        assert_eq!((given.wakes, given.watches, given.sent, given.undo), (all.wakes, all.watches, all.sent, all.undo));
        assert_eq!(database.read(|tables| tables.all("ses_a")).unwrap(), None);
        database.write(|tables| tables.remove_place("bot_a")).unwrap();
        assert_eq!(Database::saved(home.path(), |tables| tables.places()).unwrap(), Some(vec![]));
    }

    #[test]
    fn what_was_sent_is_forgotten_unless_it_comes_back() {
        let home = tempfile::tempdir().unwrap();
        let database = Database::of(home.path());
        let sent = |letters: &str, at| Sent { letters: letters.into(), name: format!("1-{letters}"), delivery: String::new(), session: String::new(), made: 0, at };
        let kept = database.write(|tables| {
            tables.put_wake("ses_a", &wake(Some(10), "Again"))?;
            for row in [sent("Again", 1), sent("Old", 1), sent("New", 9)] { tables.put_sent("ses_a", &row)?; }
            tables.forget_sent(5)?;
            tables.sent("ses_a")
        }).unwrap();
        assert_eq!(kept, [sent("Again", 1), sent("New", 9)]);
    }

    #[test]
    fn what_its_agent_did_is_kept_for_a_while_and_only_the_last_of_it() {
        let home = tempfile::tempdir().unwrap();
        let database = Database::of(home.path());
        let undo = |at: i64| Undo { id: format!("L{at:012}"), at, what: Done::Canceled(Canceled::Wake(wake(Some(10), "Gone"))) };
        let kept = |from: i64, count: i64| database.write(|tables| {
            for at in from..from + count { tables.put_undo("bot_a", &undo(at))?; }
            tables.undos("bot_a")
        }).unwrap();
        assert_eq!(kept(5, 2), [undo(5), undo(6)]);
        let last = kept(100, UNDO_LIMIT as i64 + 1);
        assert_eq!((last.len(), &last[0]), (UNDO_LIMIT, &undo(101)));
        assert_eq!(kept(UNDO_KEPT + 1_000, 1).len(), 1);
        database.write(|tables| tables.remove_place("bot_a")).unwrap();
        assert_eq!(database.read(|tables| tables.undos("bot_a")).unwrap(), []);
    }

    #[test]
    fn a_name_says_when_and_how_often() {
        assert_eq!(name(Some(1_800_000_000), "Abc", Some("1d@0900")), "1800000000-Abc-1d@0900");
        assert_eq!(name(Some(1_800_000_000), "Abc", None), "1800000000-Abc");
        assert!(crate::at_computer::waited_for_return(&name(None, "Abc", None)));
    }
}
