//! Choose before opening a native conversation. A recovery, rewind or
//! repeated prompt must still use the original native identity.
use super::{Provider, SessionStore, TRANSCRIPT, read_agent, sqlite};
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;
use std::{io, path::Path, time::Duration};

impl SessionStore {
    pub(crate) async fn prefer_fresh(
        &self,
        session: &str,
        provider: &str,
        prompt: &str,
        window: Option<u64>,
        now: u64,
    ) -> io::Result<bool> {
        let provider = Provider::slot(provider);
        let prompt = prompt.to_owned();
        Ok(self
            .mutate_existing_with(session, move |folder| {
                let agent = read_agent(folder)?;
                let slot = &agent.get("threads").unwrap_or(&Value::Null)[&provider];
                let Some(seen) = slot["seen"].as_str() else {
                    return Ok(false);
                };
                if super::undo_rows::read(folder, |undo| undo.place(&provider, &prompt))?.is_some() {
                    return Ok(false);
                }
                let choose = |db: &Connection| {
                    estimate(db, &provider, slot, seen, &prompt, window, now)
                        .map_err(io::Error::other)
                };
                let path = folder.join(TRANSCRIPT);
                if !path.try_exists()? {
                    return choose(&legacy(folder)?);
                }
                let db = sqlite::open_agent_index(&path, Duration::from_secs(1))
                    .map_err(io::Error::other)?;
                choose(&db)
            })
            .await?
            .unwrap_or(false))
    }
}

/// COMPAT(2027-03-11): Older releases kept several agents' slots beside an array transcript. The
/// choice comes before the turn's first write moves it into the database, so read the array into
/// memory as that move would. Nothing is written here: the array stays authoritative.
/// Goes when supported upgrades, restores and rollbacks no longer need the old records.
fn legacy(folder: &Path) -> io::Result<Connection> {
    let mut db = Connection::open_in_memory().map_err(io::Error::other)?;
    db.execute_batch(
        "CREATE TABLE message(position INTEGER PRIMARY KEY, id TEXT, body TEXT NOT NULL, insight TEXT, artifacts TEXT)",
    )
    .map_err(io::Error::other)?;
    let rows = db.transaction().map_err(io::Error::other)?;
    super::super::import_legacy(folder, &rows, None)?;
    rows.commit().map_err(io::Error::other)?;
    Ok(db)
}

fn estimate(
    db: &Connection,
    provider: &str,
    slot: &Value,
    seen: &str,
    prompt: &str,
    window: Option<u64>,
    now: u64,
) -> rusqlite::Result<bool> {
    let Some(position) = super::summary::position(db, seen)? else {
        return Ok(false);
    };
    if super::summary::position(db, prompt)?.is_some() {
        return Ok(false);
    }
    // Bound both queries even for a years-old conversation. No new agent
    // work (including the common next prompt) never warrants rotation.
    let mut changes = db.prepare("SELECT octet_length(body),json_extract(body,'$.model.providerID') FROM message WHERE position>?1 ORDER BY position LIMIT 128")?;
    let mut rows = changes.query([position])?;
    let mut bytes = 0u64;
    let mut replies = 0;
    while let Some(row) = rows.next()? {
        bytes += row.get::<_, u64>(0)?.min(16000);
        if row
            .get::<_, Option<String>>(1)?
            .is_some_and(|id| Provider::slot(&id) != provider)
        {
            replies += 1;
        }
    }
    if replies == 0 || (bytes < 16000 && replies < 8) {
        return Ok(false);
    }
    // Existing conversations have no per-slot context reading. Recover
    // the last step's usage, never a total over all steps or providers.
    let body: Option<String> = db.query_row(
        "SELECT body FROM (SELECT body FROM message WHERE position<=?1 ORDER BY position DESC LIMIT 64)
         WHERE json_extract(body,'$.type') IN ('assistant','compaction') LIMIT 1",
        [position], |row| row.get(0)).optional()?;
    let previous: Value = body
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let matching = previous["model"]["providerID"]
        .as_str()
        .is_some_and(|id| Provider::slot(id) == provider);
    let tokens = if matching {
        &previous["tokens"]
    } else {
        &Value::Null
    };
    let read = tokens["cache"]["read"].as_u64().unwrap_or_default();
    let measured = [
        &tokens["input"],
        &tokens["output"],
        &tokens["reasoning"],
        &tokens["cache"]["write"],
    ]
    .iter()
    .filter_map(|v| v.as_u64())
    .fold(read, u64::saturating_add);
    let last = &slot["lastContext"];
    let context = if last["at"] == seen && previous["type"] != "compaction" {
        &last["context"]
    } else {
        &Value::Null
    };
    let used = context["used"].as_u64().unwrap_or(measured);
    let window = window
        .or_else(|| context["window"].as_u64())
        .filter(|w| *w > 0)
        .unwrap_or(128000);
    // Reserve a quarter for tools and output. Allow for instructions,
    // memory and roughly 4k tokens of portable history on a fresh start.
    let fresh = 12000;
    let warm = matching
        && previous["time"]["completed"]
            .as_u64()
            .is_some_and(|t| now.saturating_sub(t) < 3_600_000);
    let uncached = if warm {
        used.saturating_sub(read.min(used))
    } else {
        used
    };
    Ok(used.saturating_add(fresh) > window.saturating_mul(3) / 4
        || uncached > fresh * 2
        || (used == 0 && (bytes >= 128000 || replies >= 48)))
}
