//! COMPAT(2027-03-11): 0.7.2 and beta.1 come here through the bridge (0.8.0-beta.49), which keeps
//! what waits for a conversation in `run/queues.json`, with what each message goes with in
//! `run/waiting/`. Both are taken in as the database is opened, and go once the update can't be
//! gone back from. Where it did go back, they're taken in again as the next one is tried: a message
//! that's known here by its ID, waiting or gone, isn't taken twice.
//! Goes when no supported upgrade comes through the bridge.

use super::{line::{self as rows, Message, Of, State}, set_state, state};
use crate::{files, message_origin, sqlite::Error};
use rusqlite::Connection;
use serde_json::{Map, Value, json};
use std::{io, path::Path};

const INDEX: &str = "queues.json";
const WAITING: &str = "waiting";
/// The trial they were last taken in for; empty where it was none.
const TAKEN_FOR: &str = "queue-files-trial";

fn unreadable(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Error {
    io::Error::new(io::ErrorKind::InvalidData, error).into()
}

/// Whether they're there, or what's left of them where Kuvo ended while they went.
pub(super) fn take_in(db: &Connection, run: &Path, trial: Option<&str>) -> Result<bool, Error> {
    let Some(bytes) = files::read(&run.join(INDEX))? else {
        // (Without the index nothing in the folder waits.)
        return Ok(state(db, TAKEN_FOR)?.is_some() || run.join(WAITING).try_exists()?);
    };
    if state(db, TAKEN_FOR)?.is_some_and(|taken| trial.is_none_or(|trial| taken == trial)) {
        return Ok(true);
    }
    let queues: Map<String, Value> = serde_json::from_slice(&bytes).map_err(unreadable)?;
    for (session, mut queue) in queues {
        let Some(fields) = queue.as_object_mut() else { return Err(unreadable("A queue can't be read.")) };
        let waiting = fields.shift_remove("waiting");
        for gone in ["formatVersion", "handoff", "handoffSettled", "handoffPids", "inboxMoved"] {
            fields.shift_remove(gone);
        }
        let mut messages = rows::messages(db, Of::Queue, &session)?;
        let here = messages.len();
        for row in waiting.as_ref().and_then(Value::as_array).into_iter().flatten() {
            let message = read(run, row)?;
            if !rows::known(db, &session, &message.id)? {
                messages.push(message);
            }
        }
        if messages.len() > here {
            rows::set_messages(db, Of::Queue, &session, &messages, &[])?;
        }
        if rows::whole(db, Of::Queue, &session)?.is_none() {
            rows::set_whole(db, Of::Queue, &session, Some(&queue.to_string()))?;
        }
    }
    set_state(db, TAKEN_FOR, trial.unwrap_or_default())?;
    Ok(true)
}

fn read(run: &Path, row: &Value) -> Result<Message, Error> {
    let id = row["id"].as_str().filter(|id| id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'));
    let id = id.ok_or_else(|| unreadable("A waiting message has no ID."))?;
    let file = match row["payloadRevision"].as_u64() {
        Some(revision) => format!("{id}.{revision}.json"),
        None => format!("{id}.json"),
    };
    let saved = files::read(&run.join(WAITING).join(file))?.map(|bytes| serde_json::from_slice::<Value>(&bytes)).transpose().map_err(unreadable)?;
    let mut prompt = saved.unwrap_or_else(|| {
        eprintln!("What the waiting message {id} goes with is missing: only its words go.");
        json!({ "id": id, "text": row["text"], "delivery": "queue" })
    });
    let fields = prompt.as_object_mut().ok_or_else(|| unreadable("A waiting message can't be read."))?;
    fields.shift_remove("formatVersion");
    // (Saved before messages were marked: it's marked now, by what its row and its text say.)
    if message_origin::persons_mark(fields.get("metadata")).is_none() {
        let text = fields.get("text").and_then(Value::as_str).unwrap_or_default();
        let person = row["from"].as_str().is_none_or(|from| from == "Your answer") && message_origin::from_person(text, fields.get("metadata"));
        let mut metadata = match fields.shift_remove("metadata") {
            Some(Value::Object(metadata)) => Some(metadata),
            _ => None,
        };
        message_origin::mark_person(&mut metadata, person);
        fields.extend(metadata.map(|metadata| ("metadata".to_owned(), Value::Object(metadata))));
    }
    let mut shown = row.clone();
    shown.as_object_mut().map(|shown| shown.shift_remove("payloadRevision"));
    Ok(Message { id: id.to_owned(), state: State::Kept, input: json!({ "shown": shown, "message": prompt }).to_string() })
}

/// Whatever was in them is here.
pub(super) fn take_out(db: &Connection, run: &Path) -> Result<(), Error> {
    files::remove_file_synced(&run.join(INDEX))?;
    files::remove_tree_synced(&run.join(WAITING))?;
    db.execute("DELETE FROM state WHERE name = ?1", [TAKEN_FOR])?;
    Ok(())
}
