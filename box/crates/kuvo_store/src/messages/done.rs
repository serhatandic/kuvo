//! What was already done, so that asked again it isn't done again: one row for each message offered,
//! each tool call and each answer taken in, by its kind and ID. A row is begun before anything is
//! done, and answered after it, and goes a month later: what's older than that isn't done (`age`).
//!
//! Each of these is part of its caller's transaction (`Messages::change`).

use super::{Messages, set_state, state};
use crate::{age, attachment_changes, now_ms, sqlite::Error};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use std::{io, path::Path, time::Duration};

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
/// A message as the composer has it, by its conversation and ID.
pub const DRAFT: &str = "draft";
/// A message as its conversation gets it, by both too.
pub const SEND: &str = "send";
const KINDS: [&str; 8] = [TOOL, CALL, ANSWERED, TOLD, OWNER, VAULT, DRAFT, SEND];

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
    /// It isn't known here, and by when it was asked for it isn't done: why (`refusal`).
    Refused(&'static str),
}

/// When something was asked for, which says how long its row is needed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Made {
    At(i64),
    /// It can't come again a month later: nobody asks by then.
    Lately,
    /// Its ID doesn't say. It's done where it isn't known, so its row stays, or it could be done
    /// again. Only what an earlier Kuvo or another program names comes without.
    Unknown,
}

impl Made {
    /// Of what's named by an operation's or a message's ID.
    pub fn of(id: &str) -> Self {
        age::made(id, now_ms()).map_or(Self::Unknown, Self::At)
    }

    fn ends(self) -> i64 {
        if self == Self::Unknown { NEVER } else { age::ends(now_ms()) }
    }
}

/// (The largest whole number JavaScript holds: a larger one can't be read there.)
const NEVER: i64 = (1 << 53) - 1;

/// Until when a repair may have lost rows (`messages::damaged`).
const DAMAGED: &str = "damaged";
/// Until when rows were forgotten (`end`).
const FORGOTTEN: &str = "forgotten";

/// One of those times. One that's still to come is of a clock that was wrong: from here on it's now,
/// or nothing new would be done until then.
fn passed(db: &Connection, name: &str, now: i64) -> Result<Option<i64>, Error> {
    let at = state(db, name)?.and_then(|at| at.parse().ok());
    if at.is_some_and(|at: i64| at > now) {
        set_state(db, name, &now.to_string())?;
        return Ok(Some(now));
    }
    Ok(at)
}

/// Whether what was asked for at `made` and isn't known here may have been done, and forgotten
/// before its time: in a repair, or by a clock that ran ahead.
pub fn lost(db: &Connection, made: i64, now: i64) -> Result<bool, Error> {
    let until = passed(db, DAMAGED, now)?.max(passed(db, FORGOTTEN, now)?);
    Ok(age::lost(Some(made), until, now))
}

/// Why what isn't known here isn't done, by when it was `made`: it may have been done and be
/// forgotten. None: it's new.
pub fn refusal(db: &Connection, kind: &str, made: Made) -> Result<Option<&'static str>, Error> {
    let now = now_ms();
    match made {
        Made::Lately => Ok(None),
        Made::At(at) => Ok(match age::refusal(at, now) {
            None if lost(db, at, now)? => Some(age::LOST),
            why => why,
        }),
        // (Its row is never forgotten: only a repair loses it.)
        Made::Unknown => {
            let repaired = passed(db, DAMAGED, now)?;
            if ![TOOL, VAULT].contains(&kind) {
                return Ok(age::lost(None, repaired, now).then_some(age::LOST));
            }
            // An agent's program that runs since before an update names its calls without a time.
            // It sends one again for some eighty seconds after a restart: later, it's another.
            Ok(repaired.is_some_and(|at| now - at < HOUR.as_millis() as i64).then_some(age::LOST_FOR_NOW))
        }
    }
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

/// Begins `id` unless it's known, or refused by when it was `made`.
pub fn claim(db: &Connection, kind: &str, id: &str, digest: Option<&str>, made: Made) -> Result<Claim, Error> {
    match find(db, kind, id)? {
        Some(known) if known.digest.is_some() && digest.is_some() && known.digest.as_deref() != digest => Ok(Claim::Other),
        Some(known) => Ok(Claim::Known(known)),
        None => {
            if let Some(why) = refusal(db, kind, made)? {
                return Ok(Claim::Refused(why));
            }
            db.prepare_cached("INSERT INTO done (kind, id, digest, ends) VALUES (?1, ?2, ?3, ?4)")?.execute(params![kind, id, digest, made.ends()])?;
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
pub fn begin(db: &Connection, kind: &str, id: &str, digest: Option<&str>, progress: &Value, made: Made) -> Result<(), Error> {
    let progress = text(progress)?;
    attachment_changes::publishing_until_saved(progress.as_bytes());
    db.prepare_cached("INSERT OR IGNORE INTO done (kind, id, digest, progress, ends) VALUES (?1, ?2, ?3, ?4, ?5)")?
        .execute(params![kind, id, digest, progress, made.ends()])?;
    Ok(())
}

/// How far one that's begun got. One already answered stays as it is.
pub fn progress(db: &Connection, kind: &str, id: &str, progress: &Value) -> Result<(), Error> {
    db.prepare_cached("UPDATE done SET progress = ?3 WHERE kind = ?1 AND id = ?2 AND at IS NULL")?.execute(params![kind, id, text(progress)?])?;
    old_files::keep(db, kind, id)
}

/// Answered at `at`. `made` is for one that wasn't begun.
pub fn answer(db: &Connection, kind: &str, id: &str, digest: Option<&str>, answer: &Value, at: i64, made: Made) -> Result<(), Error> {
    db.prepare_cached(
        "INSERT INTO done (kind, id, digest, answer, at, ends) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (kind, id) DO UPDATE SET progress = NULL, answer = excluded.answer, at = excluded.at",
    )?.execute(params![kind, id, digest, text(answer)?, at, made.ends()])?;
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

/// Forgets all that was begun, and answered, so long ago that it isn't done again. How many.
pub fn end(db: &Connection, now: i64) -> Result<usize, Error> {
    let kinds = KINDS.map(|kind| format!("'{kind}'")).join(", ");
    let kept = age::ends(0);
    // (One brought along from a beta's files has none yet. A call says when it was made; the IDs of
    // the others don't.)
    db.execute(
        "UPDATE done SET ends = CASE WHEN kind IN (?1, ?2, ?3) THEN ?4 ELSE coalesce(at, ?5) + ?6 END WHERE ends IS NULL",
        params![TOOL, OWNER, VAULT, NEVER, now, kept],
    )?;
    // Of what stays only its words go: nobody waits for those by then.
    db.execute(
        "UPDATE done SET answer = NULL WHERE kind IN (?1, ?2, ?3) AND ends = ?4 AND at < ?5 AND answer IS NOT NULL",
        params![TOOL, OWNER, VAULT, NEVER, now - kept],
    )?;
    let over = format!("FROM done WHERE kind IN ({kinds}) AND ends < ?1 AND coalesce(at, 0) < ?2");
    let last: Option<i64> = db.query_row(&format!("SELECT max(ends) {over}"), [now, now - kept], |row| row.get(0))?;
    let Some(last) = last else { return Ok(0) };
    // Where the clock runs ahead, these aren't old, and once it's right they'd be done again. So it's
    // kept until when they were begun, and a day more, as the clock of who asked can be ahead too.
    // (With a clock that's right that's more than 30 days ago, which is refused anyway.)
    let until = passed(db, FORGOTTEN, now)?.max(Some(last - age::KEPT));
    set_state(db, FORGOTTEN, &until.unwrap_or_default().to_string())?;
    Ok(db.execute(&format!("DELETE {over}"), [now, now - kept])?)
}

const HOUR: Duration = Duration::from_secs(3600);

/// Forgets them once a day, and first an hour after the start: what an earlier run left to ask
/// again has been asked by then, however long the computer was off.
pub async fn keep_ending(home: &Path) {
    let messages = Messages::of(home);
    let mut wait = HOUR;
    loop {
        tokio::time::sleep(wait).await;
        // (While an update is on trial the betas' files are still there, and would bring them back.)
        let ended = match messages.on_trial() {
            Ok(true) => {
                wait = HOUR;
                continue;
            }
            Ok(false) => messages.change(|db| end(db, now_ms())).await.map(drop),
            Err(error) => Err(error),
        };
        if let Err(error) = ended {
            eprintln!("What was done more than a month ago can't be forgotten yet: {error}");
        }
        wait = 24 * HOUR;
    }
}
