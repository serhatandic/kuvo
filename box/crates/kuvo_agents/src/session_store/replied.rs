//! What a turn that ends means for the person. A conversation another agent started is that
//! agent's: a turn of it draws them only when it answered them (`time.replied`). A turn a group
//! chat gave is the group's, and never draws them by itself: where a conversation has those, its
//! last other turn is noted (`time.news`). Noted in its header as each turn ends, for their dot
//! and their notification alike.

use super::{FORMAT, SessionHeader, TRANSCRIPT};
use kuvo_store::{files, message_origin::{goes_on, groups_word, persons_word}, sqlite};
use serde_json::{Value, json};
use std::{io, path::Path, time::Duration};

/// Note the turn `rows` end. `rows` are written already.
pub(super) fn note(folder: &Path, header: SessionHeader, rows: &[Value]) -> io::Result<()> {
    let started = header.fields.get("metadata")
        .and_then(|metadata| metadata["kuvo"]["startedBy"].as_str())
        .is_some_and(|starter| !starter.is_empty());
    let Some(end) = rows.iter().rev().find(|row| row["type"] == "idle") else {
        return Ok(());
    };
    let (Some(id), Some(at)) = (end["id"].as_str(), end["time"]["created"].as_u64()) else {
        return Ok(());
    };
    let field = if started { "replied" } else { "news" };
    let noted = header.fields.get("time").and_then(|time| time[field].as_u64());
    // (An earlier turn saved again takes nothing back.)
    if noted.is_some_and(|noted| noted >= at) {
        return Ok(());
    }
    let turn = turn(folder, id)?;
    let at = if started {
        turn.persons.then_some(at)
    } else if turn.groups && end["outcome"] != "failed" {
        noted.is_none().then_some(turn.before)
    } else {
        // (Without a group's turn yet, where it last ended says it.)
        noted.map(|_| at)
    };
    let Some(at) = at else { return Ok(()) };
    let mut fields = header.into_fields();
    let time = fields.entry("time").or_insert_with(|| json!({}));
    if let Some(time) = time.as_object_mut() {
        time.insert(field.into(), at.into());
    }
    files::write_atomic(&folder.join("session.json"), &serde_json::to_vec(&FORMAT.encode(fields))?)
}

#[derive(Default)]
struct Turn {
    /// It holds a message of the person's.
    persons: bool,
    /// A group chat gave it, and nobody else wrote in it.
    groups: bool,
    /// Where the turn before it ended; 0 for none.
    before: u64,
}

/// The turn that ends with the row `end`. One that went on after a usage limit is read back to
/// where it began.
fn turn(folder: &Path, end: &str) -> io::Result<Turn> {
    let db = sqlite::open_agent_index(&folder.join(TRANSCRIPT), Duration::from_secs(1))
        .map_err(io::Error::other)?;
    // (Reading only the bodies of the user rows and ends.)
    let mut query = db
        .prepare(
            "SELECT CASE WHEN json_extract(body, '$.type') IN ('user', 'idle') THEN body END
             FROM message WHERE position < (SELECT position FROM message WHERE id = ?1 ORDER BY position DESC LIMIT 1)
             ORDER BY position DESC",
        )
        .map_err(io::Error::other)?;
    let mut rows = query.query([end]).map_err(io::Error::other)?;
    let (mut turn, mut others, mut went_on) = (Turn::default(), false, false);
    while let Some(row) = rows.next().map_err(io::Error::other)? {
        let Some(body) = row.get::<_, Option<String>>(0).map_err(io::Error::other)? else {
            continue;
        };
        let row: Value = serde_json::from_str(&body)?;
        if row["type"] == "idle" {
            if went_on && row["outcome"] == "failed" {
                went_on = false;
                continue;
            }
            turn.before = row["time"]["created"].as_u64().unwrap_or_default();
            break;
        }
        went_on = goes_on(&row);
        turn.persons |= persons_word(&row);
        turn.groups |= groups_word(&row);
        others |= !went_on && !groups_word(&row);
    }
    turn.groups &= !others;
    Ok(turn)
}
