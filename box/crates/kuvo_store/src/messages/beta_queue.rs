//! BETA ONLY: goes, with what calls it, before 0.8.0 is out. No release has kept the box's queue
//! in files. The betas had it in `run/queues.json`, with what each message goes with in
//! `run/waiting/`. Both are taken in as the database is opened. While an update is on trial they're
//! written just after each change is saved, before it's answered, so the beta it may go back to
//! finds what waits here. What that one then changed is taken in as the next update is tried: in
//! between only this Kuvo ran, and what's saved here holds. After the trial they go.

use super::{
    line::{self as rows, Message, Of, State},
    set_state, state,
};
use crate::{files, message_origin, sqlite::Error};
use rusqlite::Connection;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{io, path::Path};

const INDEX: &str = "queues.json";
const WAITING: &str = "waiting";
/// The digest of the index as it was last written here, after `BEHIND` where what's here is newer.
const FILED: &str = "queue-files";
const BEHIND: char = '+';
/// The trial they were last taken in for.
const TAKEN_FOR: &str = "queue-files-trial";

fn unreadable(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> Error {
    io::Error::new(io::ErrorKind::InvalidData, error).into()
}

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub(super) fn take_in(db: &Connection, run: &Path, trial: Option<&str>) -> Result<(), Error> {
    let filed = state(db, FILED)?;
    let another = trial.is_some() && state(db, TAKEN_FOR)?.as_deref() != trial;
    if let Some(trial) = trial {
        set_state(db, TAKEN_FOR, trial)?;
    }
    if filed.is_some() && !another {
        return Ok(());
    }
    let Some(bytes) = files::read(&run.join(INDEX))? else {
        // (Removed after the last trial, and not all was told yet that it is.)
        return if filed.is_some() { set_state(db, FILED, &BEHIND.to_string()) } else { Ok(()) };
    };
    let behind = filed.as_deref().is_some_and(is_behind);
    if filed.as_deref().is_some_and(|filed| filed.trim_start_matches(BEHIND) == digest(&bytes)) {
        return Ok(());
    }
    let queues: Map<String, Value> = serde_json::from_slice(&bytes).map_err(unreadable)?;
    if filed.is_some() {
        // (That beta knew all that waited here: what it has no more, it sent, or it was taken out.)
        for (session, _) in rows::wholes(db, Of::Queue)?.into_iter().filter(|(session, _)| !queues.contains_key(session)) {
            drop_unfiled(db, &session, &[])?;
            rows::set_messages(db, Of::Queue, &session, &[], &[])?;
            rows::set_whole(db, Of::Queue, &session, None)?;
        }
    }
    for (session, mut queue) in queues {
        let Some(fields) = queue.as_object_mut() else { return Err(unreadable("A queue can't be read.")) };
        let waiting = fields.shift_remove("waiting");
        for gone in ["formatVersion", "handoff", "handoffSettled", "handoffPids", "inboxMoved"] {
            fields.shift_remove(gone);
        }
        let here = rows::messages(db, Of::Queue, &session)?;
        let mut messages = Vec::new();
        for row in waiting.as_ref().and_then(Value::as_array).into_iter().flatten() {
            let message = read(run, row)?;
            // (One known that isn't in the queue here left it, where the files are behind.)
            let taken = if filed.is_some() { !behind || here.iter().any(|kept| kept.id == message.id) } else { false };
            if taken || !rows::known(db, &session, &message.id)? {
                messages.push(message);
            }
        }
        if filed.is_none() {
            messages.splice(0..0, here);
        } else {
            drop_unfiled(db, &session, &messages)?;
        }
        rows::set_messages(db, Of::Queue, &session, &messages, &[])?;
        rows::set_whole(db, Of::Queue, &session, Some(&queue.to_string()))?;
    }
    set_state(db, FILED, &digest(&bytes))
}

fn is_behind(filed: &str) -> bool {
    filed.starts_with(BEHIND)
}

/// Forgets what waits here and isn't in the files. The beta sent it, which its conversation says,
/// or has it in the line, which that one's file says; or Kuvo ended before it was answered.
fn drop_unfiled(db: &Connection, session: &str, filed: &[Message]) -> Result<(), Error> {
    for message in rows::messages(db, Of::Queue, session)? {
        if !filed.iter().any(|filed| filed.id == message.id) {
            rows::drop_message(db, session, &message.id)?;
        }
    }
    Ok(())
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

type Prompts = Vec<(String, Value)>;

/// What the index would be, and what each message goes with.
fn told(db: &Connection) -> Result<(Vec<u8>, Prompts), Error> {
    let mut queues = Map::new();
    let mut prompts = Vec::new();
    for (session, queue) in rows::wholes(db, Of::Queue)? {
        let mut queue: Value = serde_json::from_str(&queue).map_err(unreadable)?;
        let mut waiting = Vec::new();
        for message in rows::messages(db, Of::Queue, &session)? {
            let mut kept: Value = serde_json::from_str(&message.input).map_err(unreadable)?;
            waiting.push(kept["shown"].take());
            let mut prompt = kept["message"].take();
            prompt["formatVersion"] = json!(1);
            prompts.push((message.id, prompt));
        }
        if !waiting.is_empty() {
            queue["waiting"] = json!(waiting);
        }
        queue["formatVersion"] = json!(1);
        queues.insert(session, queue);
    }
    Ok((serde_json::to_vec(&queues).map_err(unreadable)?, prompts))
}

/// Part of a change, which the files don't have yet.
pub(super) fn note(db: &Connection) -> Result<(), Error> {
    let filed = state(db, FILED)?.unwrap_or_default();
    if is_behind(&filed) || filed == digest(&told(db)?.0) {
        return Ok(());
    }
    set_state(db, FILED, &format!("{BEHIND}{filed}"))
}

/// Writes the files where they're behind. A conversation whose line's file is behind too (`kept.rs`
/// marks it) keeps what they say of it: a message that went to its line would be in neither.
pub(super) fn file(db: &Connection, run: &Path) -> Result<(), Error> {
    if !state(db, FILED)?.as_deref().is_some_and(is_behind) {
        return Ok(());
    }
    let waits: Vec<_> = rows::wholes(db, Of::Line)?.into_iter().filter(|(_, line)| line.contains(r#""behind":true"#)).map(|(id, _)| id).collect();
    #[cfg(debug_assertions)]
    crate::test_stop::at("queue-kept");
    let (mut bytes, prompts) = told(db)?;
    if !waits.is_empty() {
        let mut queues: Map<String, Value> = serde_json::from_slice(&bytes).map_err(unreadable)?;
        let filed: Map<String, Value> = files::read(&run.join(INDEX))?.map(|bytes| serde_json::from_slice(&bytes)).transpose().map_err(unreadable)?.unwrap_or_default();
        for session in &waits {
            match filed.get(session) {
                Some(queue) => queues.insert(session.clone(), queue.clone()),
                None => queues.shift_remove(session),
            };
        }
        bytes = serde_json::to_vec(&queues).map_err(unreadable)?;
    }
    for (id, prompt) in prompts {
        let (path, bytes) = (run.join(WAITING).join(format!("{id}.json")), serde_json::to_vec(&prompt).map_err(unreadable)?);
        if files::read(&path)?.as_deref() != Some(&bytes) {
            files::write_atomic(&path, &bytes)?;
        }
    }
    files::write_atomic(&run.join(INDEX), &bytes)?;
    #[cfg(debug_assertions)]
    crate::test_stop::at("queue-filed");
    let behind = if waits.is_empty() { "" } else { "+" };
    set_state(db, FILED, &format!("{behind}{}", digest(&bytes)))
}

/// No update is on trial: whatever was in them is here.
pub(super) fn take_out(db: &Connection, run: &Path) -> Result<(), Error> {
    // A migration receipt stays until BOTH removals are durable. Even when
    // their names are gone it may still be a retry of an interrupted removal.
    let absent = |name: &str| run.join(name).symlink_metadata()
        .is_err_and(|error| error.kind() == io::ErrorKind::NotFound);
    if state(db, FILED)?.is_none() && state(db, TAKEN_FOR)?.is_none()
        && absent(INDEX) && absent(WAITING)
    {
        return Ok(());
    }
    files::remove_file_synced(&run.join(INDEX))?;
    files::remove_tree_synced(&run.join(WAITING))?;
    db.execute("DELETE FROM state WHERE name IN (?1, ?2)", [FILED, TAKEN_FOR])?;
    Ok(())
}

#[test]
fn only_a_finished_queue_migration_can_skip_the_removal_barriers() {
    let run = tempfile::tempdir().unwrap();
    let db = Connection::open_in_memory().unwrap();
    super::STEPS[0](&db).unwrap();
    let index = run.path().join(INDEX);
    std::fs::write(&index, b"{}").unwrap();
    take_in(&db, run.path(), None).unwrap();
    // The last process removed the name but never confirmed the deletion.
    std::fs::remove_file(&index).unwrap();
    files::DIRECTORY_SYNCS.set(0);
    take_out(&db, run.path()).unwrap();
    assert!(files::DIRECTORY_SYNCS.get() > 0);
    assert!(state(&db, FILED).unwrap().is_none());

    files::DIRECTORY_SYNCS.set(0);
    take_in(&db, run.path(), None).unwrap();
    take_out(&db, run.path()).unwrap();
    assert_eq!(files::DIRECTORY_SYNCS.get(), 0);
}
