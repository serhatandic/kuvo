//! The session list as it was last known, for the next start: `run/lists/sessions-v2.sqlite` keeps
//! a row for each session, and what's said of the list itself in one small one. The running Kuvo
//! alone writes it, and only the rows that changed.
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use std::{collections::HashSet, path::Path, time::Duration};

mod old;

const FILE: &str = "lists/sessions-v2.sqlite";
const BUSY: Duration = Duration::from_secs(3);

fn scheme(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("
        CREATE TABLE list (id INTEGER PRIMARY KEY CHECK(id=1), facts TEXT NOT NULL, old TEXT);
        CREATE TABLE sessions (id TEXT PRIMARY KEY, facts TEXT NOT NULL);
    ")
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Open(#[from] crate::sqlite::Error),
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

impl Error {
    fn sql(&self) -> Option<&rusqlite::Error> {
        match self {
            Self::Open(
                crate::sqlite::Error::Open { source, .. } | crate::sqlite::Error::Sql(source),
            )
            | Self::Sql(source) => Some(source),
            _ => None,
        }
    }

    fn temporary(&self) -> bool {
        if let Self::Io(error) | Self::Open(crate::sqlite::Error::ReadLease(error)) = self {
            return error.kind() != std::io::ErrorKind::NotFound;
        }
        matches!(self.sql(), Some(rusqlite::Error::SqliteFailure(code, _)) if matches!(
            code.code,
            rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked |
            rusqlite::ErrorCode::SystemIoFailure | rusqlite::ErrorCode::PermissionDenied |
            rusqlite::ErrorCode::CannotOpen | rusqlite::ErrorCode::ReadOnly |
            rusqlite::ErrorCode::FileLockingProtocolFailed | rusqlite::ErrorCode::OperationInterrupted |
            rusqlite::ErrorCode::OutOfMemory | rusqlite::ErrorCode::DiskFull
        ))
    }

    fn corrupt(&self) -> bool {
        matches!(self.sql(), Some(rusqlite::Error::SqliteFailure(code, _)) if matches!(
            code.code, rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase
        ))
    }
}

/// Best-effort read for cached display, including if the current writer is busy.
pub fn read<T>(run: &Path, decode: impl Fn(Value) -> Option<T>) -> Option<T> {
    read_seed(run, decode, false).ok().flatten()
}

/// As `read`, for the start: what can't be read for now is an error, as the list written next
/// would lose which sessions stopped on an error, which nothing else says.
pub fn read_authoritative<T>(
    run: &Path,
    decode: impl Fn(Value) -> Option<T>,
) -> Result<Option<T>, Error> {
    read_seed(run, decode, true)
}

fn read_seed<T>(
    run: &Path,
    decode: impl Fn(Value) -> Option<T>,
    strict: bool,
) -> Result<Option<T>, Error> {
    match kept(run) {
        Ok(Some(list)) => {
            if let Some(list) = decode(list) {
                return Ok(Some(list));
            }
        }
        Ok(None) => {}
        Err(error) if strict && error.temporary() => return Err(error),
        Err(_) => {}
    }
    old::read(run, decode, strict)
}

/// The list the database holds: none where there's no such list, or an earlier Kuvo that an update
/// went back to has kept its own since.
fn kept(run: &Path) -> Result<Option<Value>, Error> {
    let path = run.join(FILE);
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
    let list = tx
        .query_row("SELECT facts,old FROM list WHERE id=1", [], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })
        .optional()?;
    let Some((facts, old)) = list else { return Ok(None) };
    if old::stamp(run).is_some_and(|now| Some(now) != old) {
        return Ok(None);
    }
    let mut list: Value = serde_json::from_str(&facts)?;
    let mut sessions = serde_json::Map::new();
    let mut statement = tx.prepare("SELECT id,facts FROM sessions ORDER BY id")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        sessions.insert(row.get(0)?, serde_json::from_str(&row.get::<_, String>(1)?)?);
    }
    list["sessions"] = Value::Object(sessions);
    Ok(Some(list))
}

/// Whether today's database holds the list, and not only what an earlier Kuvo kept.
pub(crate) fn taken_in(run: &Path) -> Result<bool, Error> {
    Ok(kept(run)?.is_some())
}

/// A damaged database is set aside, whole, and a new one begun.
fn quarantine(path: &Path) -> std::io::Result<()> {
    let folder = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let saved = folder.join("sessions-corrupt");
    crate::files::remove_tree_synced(&saved)?;
    crate::files::create_private_dirs(&saved)?;
    for suffix in ["-wal", "-shm", ""] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        let file = std::path::PathBuf::from(name);
        let target = saved.join(file.file_name().ok_or(std::io::ErrorKind::InvalidInput)?);
        match std::fs::rename(&file, target) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    crate::files::sync_parent(path)?;
    Ok(())
}

/// Only the running Kuvo's list holds one.
pub struct Writer {
    db: Connection,
    path: std::path::PathBuf,
    /// What an earlier Kuvo's list was as this one was begun.
    old: Option<String>,
}

impl Writer {
    pub fn open(run: &Path) -> Result<Self, Error> {
        crate::files::create_private_dirs(&run.join("lists"))?;
        let path = run.join(FILE);
        let open =
            || crate::sqlite::open_wal(&path, BUSY, "session seed", &[scheme]).map_err(Error::from);
        let db = match open() {
            Err(error) if error.corrupt() => {
                quarantine(&path)?;
                open()?
            }
            other => other?,
        };
        Ok(Self { db, path, old: old::stamp(run) })
    }

    /// Lets go of a database that couldn't be written. Damage can show only then, and not as it's opened.
    pub fn abandon(self, error: &Error) {
        let known_corrupt = error.corrupt();
        let path = self.path.clone();
        drop(self);
        if known_corrupt {
            let _ = quarantine(&path);
        }
    }

    /// The whole list, of which only what isn't there already is written.
    pub fn all(&mut self, facts: &Value, rows: impl IntoIterator<Item = (String, String)>) -> Result<(), Error> {
        self.db.pragma_update(None, "synchronous", "FULL")?;
        let tx = self.db.transaction()?;
        let mut gone: HashSet<String> = tx.prepare("SELECT id FROM sessions")?
            .query_map([], |row| row.get(0))?.collect::<Result<_, _>>()?;
        for (id, facts) in rows {
            gone.remove(&id);
            keep(&tx, &id, Some(&facts))?;
        }
        for id in gone {
            keep(&tx, &id, None)?;
        }
        list(&tx, facts, self.old.as_deref())?;
        Ok(tx.commit()?)
    }

    /// The sessions that changed, and those that are gone.
    pub fn update(
        &mut self,
        facts: &Value,
        rows: impl IntoIterator<Item = (String, Option<String>)>,
        stops_changed: bool,
    ) -> Result<(), Error> {
        // A display row can be discovered again. Losing even the removal of an error
        // stop would change what runs on restart, so seal either change with its rows.
        self.db.pragma_update(None, "synchronous", if stops_changed { "FULL" } else { "NORMAL" })?;
        let tx = self.db.transaction()?;
        for (id, facts) in rows {
            keep(&tx, &id, facts.as_deref())?;
        }
        list(&tx, facts, self.old.as_deref())?;
        Ok(tx.commit()?)
    }
}

fn keep(db: &Connection, id: &str, facts: Option<&str>) -> rusqlite::Result<()> {
    match facts {
        Some(facts) => db.prepare_cached("INSERT INTO sessions VALUES (?1,?2) ON CONFLICT(id) DO UPDATE SET facts=excluded.facts WHERE facts<>excluded.facts")?
            .execute(params![id, facts])?,
        None => db.prepare_cached("DELETE FROM sessions WHERE id=?1")?.execute([id])?,
    };
    Ok(())
}

fn list(db: &Connection, facts: &Value, old: Option<&str>) -> rusqlite::Result<()> {
    db.prepare_cached("INSERT INTO list VALUES (1,?1,?2) ON CONFLICT(id) DO UPDATE SET facts=excluded.facts,old=excluded.old WHERE facts<>excluded.facts OR old IS NOT excluded.old")?
        .execute(params![facts.to_string(), old])?;
    Ok(())
}
