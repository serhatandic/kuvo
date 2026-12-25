//! What was already done, so that asked again it isn't done again: one row for each message offered,
//! each tool call and each answer taken in, by its kind and ID. A row is begun before anything is
//! done, and answered after it. IDs and digests stay for good; answers can go once nobody asks for
//! them again.
//!
//! Each of these is part of its caller's transaction (`Messages::change`).

use crate::{attachment_changes, sqlite::Error};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use std::io;

pub mod old_files;
pub mod old_receipts;

/// An agent's tool call, by its key.
pub const TOOL: &str = "tool";
/// What another computer asked to have done here, by its call's ID. Its digest is who asked, its
/// answer what's sent back until that computer has it.
pub const CALL: &str = "call";
/// The answers this computer's own calls got, by the call's ID.
pub const ANSWERED: &str = "call-answer";
/// The message a late answer is told in, by its call's ID.
pub const TOLD: &str = "told";

/// A change of one of this computer's records, named by its operation.
pub const OWNER: &str = "owner";
/// A Vault tool's call, by its conversation and operation. Its answer has every value masked.
pub const VAULT: &str = "vault";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    /// What was asked. None: its ID alone tells it.
    pub digest: Option<String>,
    /// How far it got, until it's answered.
    pub progress: Option<Value>,
    /// None while its outcome isn't known, or once the answer was let go (`at` is set then).
    pub answer: Option<Value>,
    /// When it was answered.
    pub at: Option<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Claim {
    /// Not known here before: it's begun now, for this caller to do.
    New,
    /// Begun or answered earlier.
    Known(Row),
    /// The ID is another request's.
    Other,
}

fn text(value: &Value) -> Result<String, Error> {
    Ok(serde_json::to_string(value).map_err(io::Error::other)?)
}

pub fn find(db: &Connection, kind: &str, id: &str) -> Result<Option<Row>, Error> {
    old_files::check(db, kind)?;
    if old_receipts::KINDS.contains(&kind) {
        old_receipts::take(db, kind, id)?;
    }
    let found = db
        .prepare_cached("SELECT digest, progress, answer, at FROM done WHERE kind = ?1 AND id = ?2")?
        .query_row([kind, id], |row| Ok((row.get(0)?, row.get::<_, Option<String>>(1)?, row.get::<_, Option<String>>(2)?, row.get(3)?)))
        .optional()?;
    let parsed = |json: Option<String>| {
        json.map(|json| serde_json::from_str(&json)).transpose()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Kuvo's record of something it already did can't be read."))
    };
    found
        .map(|(digest, progress, answer, at)| Ok(Row { digest, progress: parsed(progress)?, answer: parsed(answer)?, at }))
        .transpose()
}

/// Begins `id` unless it's known.
pub fn claim(db: &Connection, kind: &str, id: &str, digest: Option<&str>) -> Result<Claim, Error> {
    match find(db, kind, id)? {
        Some(known) if known.digest.is_some() && digest.is_some() && known.digest.as_deref() != digest => Ok(Claim::Other),
        Some(known) => Ok(Claim::Known(known)),
        None => {
            db.prepare_cached("INSERT INTO done (kind, id, digest) VALUES (?1, ?2, ?3)")?.execute(params![kind, id, digest])?;
            old_files::keep(db, kind, id)?;
            Ok(Claim::New)
        }
    }
}

/// Why something wasn't begun, for who asked for it: its claim couldn't be saved.
pub fn not_begun(error: &io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::StorageFull => "the computer's disk is full. Ask again once there's room on it.",
        io::ErrorKind::WouldBlock => "Kuvo's records were busy. Ask again in a moment.",
        _ => "Kuvo couldn't save that it was asked for, so it might have been done twice. Ask again in a moment, and tell the user if it stays like this.",
    }
}

/// Begins `id` with how far it is, unless it's known.
pub fn begin(db: &Connection, kind: &str, id: &str, digest: Option<&str>, progress: &Value) -> Result<(), Error> {
    let progress = text(progress)?;
    attachment_changes::publishing_until_saved(progress.as_bytes());
    db.prepare_cached("INSERT OR IGNORE INTO done (kind, id, digest, progress) VALUES (?1, ?2, ?3, ?4)")?.execute(params![kind, id, digest, progress])?;
    Ok(())
}

/// How far one that's begun got. One already answered stays as it is.
pub fn progress(db: &Connection, kind: &str, id: &str, progress: &Value) -> Result<(), Error> {
    db.prepare_cached("UPDATE done SET progress = ?3 WHERE kind = ?1 AND id = ?2 AND at IS NULL")?.execute(params![kind, id, text(progress)?])?;
    old_files::keep(db, kind, id)
}

pub fn answer(db: &Connection, kind: &str, id: &str, digest: Option<&str>, answer: &Value, at: i64) -> Result<(), Error> {
    db.prepare_cached(
        "INSERT INTO done (kind, id, digest, answer, at) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (kind, id) DO UPDATE SET progress = NULL, answer = excluded.answer, at = excluded.at",
    )?.execute(params![kind, id, digest, text(answer)?, at])?;
    old_files::keep(db, kind, id)
}

/// Takes a row out, as nothing was done: its ID can be used again.
pub fn forget(db: &Connection, kind: &str, id: &str) -> Result<(), Error> {
    db.prepare_cached("DELETE FROM done WHERE kind = ?1 AND id = ?2")?.execute([kind, id])?;
    Ok(())
}

/// Lets go of the answer to one that nobody asks for again. That it was answered stays.
pub fn let_answer_go(db: &Connection, kind: &str, id: &str) -> Result<(), Error> {
    db.prepare_cached("UPDATE done SET answer = NULL WHERE kind = ?1 AND id = ?2")?.execute([kind, id])?;
    old_files::keep(db, kind, id)
}

/// A kind's answers that are still here, by ID.
pub fn answers(db: &Connection, kind: &str) -> Result<Vec<(String, Value)>, Error> {
    old_files::check(db, kind)?;
    let mut query = db.prepare_cached("SELECT id, answer FROM done WHERE kind = ?1 AND at IS NOT NULL AND answer IS NOT NULL ORDER BY at, id")?;
    let rows = query.query_map([kind], |row| Ok((row.get(0)?, row.get::<_, String>(1)?)))?.collect::<Result<Vec<_>, _>>()?;
    // (One that can't be read isn't sent again. It doesn't keep the others from it.)
    Ok(rows.into_iter().filter_map(|(id, answer)| Some((id, serde_json::from_str(&answer).ok()?))).collect())
}

/// Lets go of a kind's answers from before `before`. Asked again later still, its ID is known.
pub fn let_answers_go(db: &Connection, kind: &str, before: i64) -> Result<(), Error> {
    db.prepare_cached("UPDATE done SET answer = NULL WHERE kind = ?1 AND at < ?2 AND answer IS NOT NULL")?.execute(params![kind, before])?;
    Ok(())
}
