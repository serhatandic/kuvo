//! COMPAT(2027-03-11): 0.7.2 and beta.1 come here through the bridge (0.8.0-beta.49), which keeps
//! these settings in files, those it brings along from the Mac app among them. They're brought in
//! once, as this version first starts, and stay as they were.
//! Goes when no supported upgrade comes through the bridge.

use std::{io, path::{Path, PathBuf}};

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Map, Value, json};

use super::{AGENT_UPDATES, APPROVAL, BROWSER, WORK, replace, rows};
use crate::{new_sessions, sqlite};

/// What each area's file said when it was brought in, by the area's name.
const BROUGHT: &str = "brought";

type Fields = Map<String, Value>;
type Read = fn(&[u8]) -> io::Result<Fields>;

/// Each area's file, and what it says.
const FILES: [(&str, &str, Read); 4] = [
    (APPROVAL, "box/approval.json", |bytes| new_sessions::checked_approvals(serde_json::from_slice(bytes)?)),
    (WORK, "box/work.json", |bytes| Ok(serde_json::from_slice(bytes)?)),
    (AGENT_UPDATES, "box/agents-update-themselves.json", |bytes| Ok(Map::from_iter([("themselves".to_owned(), json!(serde_json::from_slice::<bool>(bytes)?))]))),
    (BROWSER, "browser/settings.json", |bytes| Ok(serde_json::from_slice(bytes)?)),
];

/// What a home's file says of an area. One that can't be read is an error, never nothing chosen.
pub(super) fn read(home: &Path, area: &str) -> io::Result<Fields> {
    let Some((_, name, said)) = FILES.iter().find(|(name, ..)| *name == area) else { return Ok(Map::new()) };
    let file = home.join(name);
    let read = crate::files::read(&file).and_then(|bytes| bytes.map_or_else(|| Ok(Map::new()), |bytes| said(&bytes)));
    read.map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {error}", file.display())))
}

/// The file to put right, where an area's can't be read.
pub(super) fn unread(home: &Path, area: &str) -> Option<PathBuf> {
    read(home, area).err()?;
    FILES.iter().find(|(name, ..)| *name == area).map(|(_, file, _)| home.join(file))
}

/// What an area's file said when it was brought in.
fn brought(db: &Connection, area: &str) -> Result<Option<Value>, sqlite::Error> {
    let said: Option<String> = db.prepare_cached("SELECT json FROM setting WHERE area = ?1 AND name = ?2")?.query_row([BROUGHT, area], |row| row.get(0)).optional()?;
    Ok(said.map(|said| serde_json::from_str(&said).unwrap_or_default()))
}

/// Whether an area is still read from its file: that couldn't be read when it was to be brought in.
pub(super) fn waits(db: &Connection, area: &str) -> Result<bool, sqlite::Error> {
    Ok(FILES.iter().any(|(name, ..)| *name == area) && brought(db, area)?.is_none())
}

/// Brings an area in, unless it was.
pub(super) fn bring(db: &Connection, home: &Path, area: &str) -> Result<(), sqlite::Error> {
    if waits(db, area)? { keep(db, area, &read(home, area)?) } else { Ok(()) }
}

fn keep(db: &Connection, area: &str, said: &Fields) -> Result<(), sqlite::Error> {
    replace(db, area, &rows(db, area)?, said)?;
    let said = Value::Object(said.clone()).to_string();
    db.execute("INSERT OR REPLACE INTO setting (area, name, json) VALUES (?1, ?2, ?3)", [BROUGHT, area, &said])?;
    Ok(())
}

/// Brings in every area that wasn't yet. While an update is tried, also one whose file says
/// something else since: an earlier try went back to the bridge, and it was chosen there. (The
/// betas kept a digest there instead: what they brought in holds.)
pub(super) fn bring_all(db: &Connection, home: &Path, on_trial: bool) -> Result<(), sqlite::Error> {
    for (area, ..) in FILES {
        let before = brought(db, area)?;
        if before.as_ref().is_some_and(|before| !on_trial || !before.is_object()) {
            continue;
        }
        match read(home, area) {
            Ok(said) if before == Some(Value::Object(said.clone())) => {}
            Ok(said) => keep(db, area, &said)?,
            Err(error) => eprintln!("Kuvo could not read what was chosen here: {error}"),
        }
    }
    Ok(())
}

/// Notes every area as brought in, with nothing taken from its file as it is now.
pub(super) fn pass_over(db: &Connection, home: &Path) -> Result<(), sqlite::Error> {
    for (area, ..) in FILES {
        let said = read(home, area).unwrap_or_default();
        db.execute("INSERT OR REPLACE INTO setting (area, name, json) VALUES (?1, ?2, ?3)", [BROUGHT, area, &Value::Object(said).to_string()])?;
    }
    Ok(())
}
