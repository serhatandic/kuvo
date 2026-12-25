//! Each conversation's line: the messages that wait in it and those that left it, one row each,
//! and what holds for the whole of it. What a message or a line says is its owner's JSON.
//!
//! Each of these is part of its caller's transaction (`Messages::change`).

use crate::{attachment_changes, sqlite::Error};
use rusqlite::{Connection, OptionalExtension, params};
use std::{collections::HashMap, io};

/// Where a message is. One that left the line keeps only its ID here.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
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

const STATES: [(State, &str); 5] = [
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

/// What's in the conversation's line, in its order.
pub fn messages(db: &Connection, session: &str) -> Result<Vec<Message>, Error> {
    Ok(placed(db, session)?.into_iter().map(|(_, message)| message).collect())
}

fn placed(db: &Connection, session: &str) -> Result<Vec<(i64, Message)>, Error> {
    let mut query = db.prepare_cached("SELECT place, id, state, input FROM message WHERE session = ?1 AND place IS NOT NULL ORDER BY place")?;
    let mut rows = query.query([session])?;
    let mut messages = Vec::new();
    while let Some(row) = rows.next()? {
        let state = State::read(row.get_ref(2)?.as_str().map_err(rusqlite::Error::from)?)?;
        messages.push((row.get(0)?, Message { id: row.get(1)?, state, input: row.get(3)? }));
    }
    Ok(messages)
}

/// Makes `messages` what's in the conversation's line, in their order. Those no longer in it left
/// it: as `sent` says, or taken out. Only rows that differ are written.
pub fn set_messages(db: &Connection, session: &str, messages: &[Message], sent: &[String]) -> Result<(), Error> {
    let mut before: HashMap<String, (i64, Message)> =
        placed(db, session)?.into_iter().map(|(place, message)| (message.id.clone(), (place, message))).collect();
    // (Kept places stay, so a line that only moves up isn't written again.)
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
        db.prepare_cached(
            "INSERT INTO message (session, id, state, place, input, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (session, id) DO UPDATE SET state = excluded.state, place = excluded.place, input = excluded.input",
        )?.execute(params![session, message.id, message.state.name(), place, message.input, crate::now_ms()])?;
    }
    for id in before.into_keys() {
        leave(db, session, &id, if sent.contains(&id) { State::Sent } else { State::Gone })?;
    }
    Ok(())
}

fn leave(db: &Connection, session: &str, id: &str, state: State) -> Result<(), Error> {
    db.prepare_cached("UPDATE message SET state = ?3, place = NULL, input = NULL, sent = ?4 WHERE session = ?1 AND id = ?2")?
        .execute(params![session, id, state.name(), crate::now_ms()])?;
    Ok(())
}

/// What waits anywhere, as saved, where `wanted` says so.
pub fn inputs(db: &Connection, wanted: impl Fn(&[u8]) -> bool) -> Result<Vec<String>, Error> {
    let mut query = db.prepare("SELECT input FROM message WHERE input IS NOT NULL")?;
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

/// Whether the conversation's line has or ever had this message.
pub fn known(db: &Connection, session: &str, id: &str) -> Result<bool, Error> {
    Ok(db.prepare_cached("SELECT 1 FROM message WHERE session = ?1 AND id = ?2")?.exists([session, id])?)
}

/// Notes a message that was in the line before this database had it.
pub fn note(db: &Connection, session: &str, id: &str) -> Result<(), Error> {
    db.prepare_cached("INSERT OR IGNORE INTO message (session, id, state, at) VALUES (?1, ?2, 'gone', ?3)")?
        .execute(params![session, id, crate::now_ms()])?;
    Ok(())
}

/// What holds for the whole line.
pub fn line(db: &Connection, session: &str) -> Result<Option<String>, Error> {
    Ok(db.prepare_cached("SELECT json FROM line WHERE session = ?1")?.query_row([session], |row| row.get(0)).optional()?)
}

pub fn lines(db: &Connection) -> Result<Vec<(String, String)>, Error> {
    Ok(db.prepare_cached("SELECT session, json FROM line")?.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<_, _>>()?)
}

pub fn set_line(db: &Connection, session: &str, json: &str) -> Result<(), Error> {
    db.prepare_cached("INSERT INTO line (session, json) VALUES (?1, ?2) ON CONFLICT (session) DO UPDATE SET json = excluded.json WHERE json != excluded.json")?
        .execute([session, json])?;
    Ok(())
}

/// The conversation goes, and all that's known of its messages with it.
pub fn forget(db: &Connection, session: &str) -> Result<(), Error> {
    for table in ["message", "line"] {
        db.execute(&format!("DELETE FROM {table} WHERE session = ?1"), [session])?;
    }
    Ok(())
}
