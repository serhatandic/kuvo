//! Each conversation's messages, one row each: those that wait in the box's queue, those in its
//! agent's line and those that left; and what holds for the whole of the queue and of the line.
//! What a message, a queue or a line says is its owner's JSON.
//!
//! A message is in one place. One that joins the line leaves the queue with the same change.
//!
//! Each of these is part of its caller's transaction (`Messages::change`).

use crate::{attachment_changes, sqlite::Error};
use rusqlite::{Connection, OptionalExtension, params};
use std::{collections::HashMap, io};

/// Where a message is. One that left the line keeps only its ID here.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    /// In the box's queue: its agent's line hasn't got it.
    Kept,
    /// In its agent's line.
    Waiting,
    /// Out of the line for the turn it begins, whose agent isn't known to have it yet.
    Starting,
    /// Taken by a turn that never read it: given again to the next one.
    Unread,
    /// Its conversation has it.
    Sent,
    /// Taken out.
    Gone,
}

const STATES: [(State, &str); 6] = [
    (State::Kept, "kept"),
    (State::Waiting, "waiting"),
    (State::Starting, "starting"),
    (State::Unread, "unread"),
    (State::Sent, "sent"),
    (State::Gone, "gone"),
];

impl State {
    fn name(self) -> &'static str {
        STATES.iter().find(|(state, _)| *state == self).expect("each state has a name").1
    }

    fn read(name: &str) -> Result<Self, Error> {
        STATES.iter().find(|(_, known)| *known == name).map(|(state, _)| *state).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, format!("A waiting message has an unknown state ({name}).")).into()
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub id: String,
    pub state: State,
    pub input: String,
}

/// Which of a conversation's messages.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Of {
    /// The box's queue.
    Queue,
    /// Its agent's line.
    Line,
}

impl Of {
    fn column(self) -> &'static str {
        match self {
            Self::Queue => "queue",
            Self::Line => "line",
        }
    }
}

/// Only lines an agent may need to take up at startup. `message_place` leaves
/// out the delivery history, however long it is.
pub fn waiting_sessions(db: &Connection) -> Result<Vec<String>, Error> {
    let mut query = db.prepare(
        "SELECT DISTINCT session FROM message
         WHERE place IS NOT NULL AND state IN ('starting', 'waiting')",
    )?;
    Ok(query.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
}

/// What's there, in its order.
pub fn messages(db: &Connection, of: Of, session: &str) -> Result<Vec<Message>, Error> {
    Ok(placed(db, of, session)?.into_iter().map(|(_, message)| message).collect())
}

fn placed(db: &Connection, of: Of, session: &str) -> Result<Vec<(i64, Message)>, Error> {
    let mut query = db.prepare_cached(
        "SELECT place, id, state, input FROM message
         WHERE session = ?1 AND place IS NOT NULL AND (state = 'kept') = ?2 ORDER BY place",
    )?;
    let mut rows = query.query(params![session, of == Of::Queue])?;
    let mut messages = Vec::new();
    while let Some(row) = rows.next()? {
        let state = State::read(row.get_ref(2)?.as_str().map_err(rusqlite::Error::from)?)?;
        messages.push((row.get(0)?, Message { id: row.get(1)?, state, input: row.get(3)? }));
    }
    Ok(messages)
}

/// Makes `messages` what's there, in their order. Those no longer there left: as `sent` says, or
/// taken out. Only rows that differ are written.
pub fn set_messages(db: &Connection, of: Of, session: &str, messages: &[Message], sent: &[String]) -> Result<(), Error> {
    set_messages_at(db, of, session, messages, sent, Some(crate::now_ms()))
}

/// Only new rows take this time. When importing a file, use the time
/// in the old message ID where it has one. Zero means unknown.
pub fn set_messages_at(db: &Connection, of: Of, session: &str, messages: &[Message], sent: &[String], arrived: Option<i64>) -> Result<(), Error> {
    let mut before: HashMap<String, (i64, Message)> =
        placed(db, of, session)?.into_iter().map(|(place, message)| (message.id.clone(), (place, message))).collect();
    // (Places stay, so a line that only moves up isn't written again.)
    let first = messages.iter().find_map(|message| before.get(&message.id)).map_or(0, |(place, _)| *place);
    let fresh = messages.iter().take_while(|message| !before.contains_key(&message.id)).count();
    let mut next = first - i64::try_from(fresh).unwrap_or(0);
    for message in messages {
        let kept = before.remove(&message.id);
        let place = kept.as_ref().map_or(next, |(place, _)| (*place).max(next));
        next = place + 1;
        if kept.is_some_and(|(at, kept)| at == place && kept == *message) {
            continue;
        }
        attachment_changes::publishing_until_saved(message.input.as_bytes());
        let at = arrived.or_else(|| crate::age::made(&message.id, crate::now_ms())).unwrap_or(0);
        db.prepare_cached(
            "INSERT INTO message (session, id, state, place, input, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (session, id) DO UPDATE SET state = excluded.state, place = excluded.place, input = excluded.input",
        )?.execute(params![session, message.id, message.state.name(), place, message.input, at])?;
    }
    for id in before.into_keys() {
        leave(db, session, &id, if sent.contains(&id) { State::Sent } else { State::Gone })?;
    }
    Ok(())
}

/// The original arrival time survives edits, reordering and handoffs.
pub fn waiting_since(db: &Connection, session: &str, id: &str) -> Result<Option<u64>, Error> {
    let mut query = db.prepare_cached("SELECT at FROM message WHERE session = ?1 AND id = ?2 AND place IS NOT NULL AND at > 0")?;
    Ok(query.query_row([session, id], |row| row.get(0)).optional()?)
}

fn leave(db: &Connection, session: &str, id: &str, state: State) -> Result<(), Error> {
    db.prepare_cached("UPDATE message SET state = ?3, place = NULL, input = NULL, sent = ?4 WHERE session = ?1 AND id = ?2")?
        .execute(params![session, id, state.name(), crate::now_ms()])?;
    Ok(())
}

/// Forgets a message that nobody was told is here: sent again, it's taken as new.
pub(super) fn drop_message(db: &Connection, session: &str, id: &str) -> Result<(), Error> {
    db.prepare_cached("DELETE FROM message WHERE session = ?1 AND id = ?2")?.execute([session, id])?;
    Ok(())
}

/// What waits or was begun anywhere, as saved, where `wanted` says so.
pub fn inputs(db: &Connection, wanted: impl Fn(&[u8]) -> bool) -> Result<Vec<String>, Error> {
    let mut query = db.prepare("SELECT input FROM message WHERE input IS NOT NULL UNION ALL SELECT progress FROM done WHERE progress IS NOT NULL")?;
    let mut rows = query.query([])?;
    let mut inputs = Vec::new();
    while let Some(row) = rows.next()? {
        let input = row.get_ref(0)?.as_str().map_err(rusqlite::Error::from)?;
        if wanted(input.as_bytes()) {
            inputs.push(input.to_owned());
        }
    }
    Ok(inputs)
}

/// Whether anything waits in any conversation, or left its line for a turn that may give it back.
pub fn any(db: &Connection) -> Result<bool, Error> {
    Ok(db.prepare("SELECT 1 FROM message WHERE place IS NOT NULL")?.exists([])?)
}

/// Whether the conversation has or ever had this message, in its queue or its line.
pub fn known(db: &Connection, session: &str, id: &str) -> Result<bool, Error> {
    Ok(db.prepare_cached("SELECT 1 FROM message WHERE session = ?1 AND id = ?2")?.exists([session, id])?)
}

/// Whether the message waits in the agent's line, or left it for a turn that may give it back.
pub fn in_line(db: &Connection, session: &str, id: &str) -> Result<bool, Error> {
    Ok(db.prepare_cached("SELECT 1 FROM message WHERE session = ?1 AND id = ?2 AND place IS NOT NULL AND state != 'kept'")?.exists([session, id])?)
}

/// Notes a message that was in the line before this database had it.
pub fn note(db: &Connection, session: &str, id: &str) -> Result<(), Error> {
    db.prepare_cached("INSERT OR IGNORE INTO message (session, id, state, at) VALUES (?1, ?2, 'gone', ?3)")?
        .execute(params![session, id, crate::now_ms()])?;
    Ok(())
}

/// What holds for the whole of it.
pub fn whole(db: &Connection, of: Of, session: &str) -> Result<Option<String>, Error> {
    let mut query = db.prepare_cached(&format!("SELECT {} FROM line WHERE session = ?1", of.column()))?;
    Ok(query.query_row([session], |row| row.get(0)).optional()?.flatten())
}

pub fn wholes(db: &Connection, of: Of) -> Result<Vec<(String, String)>, Error> {
    let column = of.column();
    let mut query = db.prepare_cached(&format!("SELECT session, {column} FROM line WHERE {column} IS NOT NULL ORDER BY session"))?;
    Ok(query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<_, _>>()?)
}

pub fn set_whole(db: &Connection, of: Of, session: &str, json: Option<&str>) -> Result<(), Error> {
    let column = of.column();
    // Most handoffs change only a message. Inserting a pair of NULLs and
    // deleting it again dirties a page even when there was no row to clear.
    let Some(json) = json else {
        let other = match of { Of::Queue => Of::Line, Of::Line => Of::Queue }.column();
        db.prepare_cached(&format!("DELETE FROM line WHERE session = ?1 AND {other} IS NULL"))?
            .execute([session])?;
        db.prepare_cached(&format!("UPDATE line SET {column} = NULL WHERE session = ?1 AND {column} IS NOT NULL"))?
            .execute([session])?;
        return Ok(());
    };
    db.prepare_cached(&format!(
        "INSERT INTO line (session, {column}) VALUES (?1, ?2)
         ON CONFLICT (session) DO UPDATE SET {column} = excluded.{column} WHERE {column} IS NOT excluded.{column}",
    ))?.execute(params![session, json])?;
    Ok(())
}

#[test]
fn an_empty_line_does_not_dirty_a_page_on_each_handoff() {
    let home = tempfile::tempdir().unwrap();
    let db = crate::sqlite::open_wal(&home.path().join(super::FILE), super::BUSY, super::FAMILY, super::STEPS).unwrap();
    let set = |which, json| set_whole(&db, which, "session", json).unwrap();
    let changes = db.total_changes();
    set(Of::Line, None);
    set(Of::Queue, None);
    assert_eq!(db.total_changes(), changes);
    set(Of::Queue, Some("paused"));
    set(Of::Line, Some("waiting"));
    set(Of::Line, None);
    assert_eq!(whole(&db, Of::Queue, "session").unwrap().as_deref(), Some("paused"));
    set(Of::Line, None);
    set(Of::Queue, Some("paused"));
    set(Of::Queue, None);
    assert_eq!(db.total_changes(), changes + 4);
    assert_eq!(db.query_row("SELECT count(*) FROM line", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
}

/// The conversation goes, and all that's known of its messages with it.
pub fn forget(db: &Connection, session: &str) -> Result<(), Error> {
    for table in ["message", "line"] {
        db.execute(&format!("DELETE FROM {table} WHERE session = ?1"), [session])?;
    }
    Ok(())
}
