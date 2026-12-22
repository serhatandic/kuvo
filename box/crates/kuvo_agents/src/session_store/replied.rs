//! A conversation another agent started is that agent's: a turn of it draws the person only when
//! it answered them. Noted in its header as each turn ends (`time.replied`), for their dot and
//! their notification alike.

use super::{FORMAT, SessionHeader, TRANSCRIPT};
use kuvo_store::{files, message_origin::persons_word, sqlite};
use serde_json::{Value, json};
use std::{io, path::Path, time::Duration};

/// Note the turn `rows` end, where it holds a word of the person's. `rows` are written already.
pub(super) fn note(folder: &Path, header: SessionHeader, rows: &[Value]) -> io::Result<()> {
    let started = header.fields.get("metadata")
        .and_then(|metadata| metadata["kuvo"]["startedBy"].as_str())
        .is_some_and(|starter| !starter.is_empty());
    let Some(end) = rows.iter().rev().find(|row| row["type"] == "idle").filter(|_| started) else {
        return Ok(());
    };
    let (Some(id), Some(at)) = (end["id"].as_str(), end["time"]["created"].as_u64()) else {
        return Ok(());
    };
    let noted = header.fields.get("time").and_then(|time| time["replied"].as_u64());
    // (An earlier turn saved again takes nothing back.)
    if noted.is_some_and(|noted| noted >= at) || !holds_the_persons_word(folder, id)? {
        return Ok(());
    }
    let mut fields = header.into_fields();
    let time = fields.entry("time").or_insert_with(|| json!({}));
    if let Some(time) = time.as_object_mut() {
        time.insert("replied".into(), at.into());
    }
    files::write_atomic(&folder.join("session.json"), &serde_json::to_vec(&FORMAT.encode(fields))?)
}

/// Whether the turn that ends with the row `end` holds a message of the person's.
fn holds_the_persons_word(folder: &Path, end: &str) -> io::Result<bool> {
    let db = sqlite::open_agent_index(&folder.join(TRANSCRIPT), Duration::from_secs(1))
        .map_err(io::Error::other)?;
    // (Back to where the turn before ended, reading only the user rows' bodies.)
    let mut query = db
        .prepare(
            "SELECT json_extract(body, '$.type') = 'idle', CASE WHEN json_extract(body, '$.type') = 'user' THEN body END
             FROM message WHERE position < (SELECT position FROM message WHERE id = ?1 ORDER BY position DESC LIMIT 1)
             ORDER BY position DESC",
        )
        .map_err(io::Error::other)?;
    let mut rows = query.query([end]).map_err(io::Error::other)?;
    while let Some(row) = rows.next().map_err(io::Error::other)? {
        if row.get::<_, Option<bool>>(0).map_err(io::Error::other)? == Some(true) {
            break;
        }
        let user: Option<String> = row.get(1).map_err(io::Error::other)?;
        if let Some(user) = user
            && persons_word(&serde_json::from_str(&user)?)
        {
            return Ok(true);
        }
    }
    Ok(false)
}
