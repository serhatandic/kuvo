//! COMPAT(0.8.1): what 0.7.2 and the betas of 0.8.0 kept: the whole list in `lists/sessions.json`,
//! and from beta 1 on what changed since it in `lists/sessions-v1.sqlite`. Read while there's no
//! list of today's, for which sessions stopped on an error, and left as it is until the update is
//! confirmed. Goes with `old_files.rs`.
use super::{BUSY, Error};
use rusqlite::OptionalExtension;
use serde_json::Value;
use std::{collections::BTreeMap, path::Path, time::UNIX_EPOCH};

const LIST: &str = "lists/sessions.json";
const CHANGES: &str = "lists/sessions-v1.sqlite";

/// Tells the old list apart from one an earlier Kuvo writes after an update went back to it.
pub(super) fn stamp(run: &Path) -> Option<String> {
    let file = std::fs::metadata(run.join(LIST)).ok()?;
    let at = file.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(format!("{} {}", at.as_nanos(), file.len()))
}

pub(super) fn read<T>(run: &Path, decode: impl Fn(Value) -> Option<T>, strict: bool) -> Result<Option<T>, Error> {
    let path = run.join(LIST);
    let Some(list) = crate::files::read_state::<Value>(&path)? else { return Ok(None) };
    let changed = match changed(run, &list) {
        Ok(changed) => changed,
        Err(error) if strict && error.temporary() => return Err(error),
        Err(_) => None,
    };
    Ok(match changed {
        // (What changed since may not read: the list before it does.)
        Some(changed) => match decode(changed) {
            None => decode(list),
            read => read,
        },
        None => decode(list),
    })
}

fn changed(run: &Path, list: &Value) -> Result<Option<Value>, Error> {
    let path = run.join(CHANGES);
    match path.symlink_metadata() {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let mut db = crate::sqlite::open_index(&path, BUSY)?;
    let tx = db.transaction()?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version != 1 {
        return Ok(None);
    }
    let seed = tx.query_row("SELECT base,facts FROM seed WHERE id=1", [], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    }).optional()?;
    let Some((base, facts)) = seed else { return Ok(None) };
    let (Some(sessions), true) = (
        list["sessions"].as_object(),
        serde_json::json!([list["epoch"], list["started"], list["seq"]]).to_string() == base,
    ) else { return Ok(None) };
    let mut sessions: BTreeMap<_, _> = sessions.clone().into_iter().collect();
    let mut statement = tx.prepare("SELECT id,facts FROM rows")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        match row.get::<_, Option<String>>(1)? {
            Some(facts) => { sessions.insert(id, serde_json::from_str(&facts)?); }
            None => { sessions.remove(&id); }
        }
    }
    let mut list: Value = serde_json::from_str(&facts)?;
    list["sessions"] = Value::Object(sessions.into_iter().collect());
    Ok(Some(list))
}
