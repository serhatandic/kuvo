//! The session list's restart seed: the whole list as one JSON file, and in v1 the rows that
//! changed since that was written, in one transactional index. A start goes on with both.
//! A newer writer of the file alone (a version before 0.8.0-beta.103, after a rollback)
//! invalidates the index.
//! COMPAT(2027-03-11): while an update is on trial the file is also kept whole for the version
//! it may go back to, which reads nothing else.
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path, time::Duration};

const LEGACY: &str = "lists/sessions.json";
const OVERLAY: &str = "lists/sessions-v1.sqlite";
const BUSY: Duration = Duration::from_secs(3);
/// Once this many rows more than the list has changed (most of them gone), it's written whole again.
const APART: usize = 1_000;

fn scheme(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("
        CREATE TABLE seed (id INTEGER PRIMARY KEY CHECK(id=1), base TEXT NOT NULL, facts TEXT NOT NULL);
        CREATE TABLE rows (id TEXT PRIMARY KEY, facts TEXT);
    ")
}

fn identity(value: &Value) -> String {
    // The resident stamps each run uniquely and increments the revision on
    // every publication. Old writers don't carry the same run stamp.
    serde_json::json!([value["epoch"], value["started"], value["seq"]]).to_string()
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

/// The authoritative startup must not discard good deltas on a transient
/// read failure: a subsequent successful reset would lose kept error stops.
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
    let path = run.join(LEGACY);
    let Some(mut legacy) = crate::files::read_state::<Value>(&path)? else {
        return Ok(None);
    };
    let update = match overlay(run, &legacy) {
        Ok(update) => update,
        Err(error) if strict && error.temporary() => return Err(error),
        Err(_) => None,
    };
    // Decode the whole overlay before taking ownership of the baseline rows:
    // a broken overlay leaves the older complete record untouched.
    if let Some(mut update) = update {
        let Some(sessions) = legacy.get_mut("sessions").and_then(Value::as_object_mut) else {
            return Ok(decode(legacy));
        };
        let mut sessions: BTreeMap<_, _> = std::mem::take(sessions).into_iter().collect();
        for (id, facts) in update.rows {
            match facts {
                Some(facts) => {
                    sessions.insert(id, facts);
                }
                None => {
                    sessions.remove(&id);
                }
            }
        }
        // The resident's full snapshots write sessions in ID order.
        update.metadata.insert(
            "sessions".into(),
            Value::Object(sessions.into_iter().collect()),
        );
        if let Some(decoded) = decode(Value::Object(update.metadata)) {
            return Ok(Some(decoded));
        }
        // Syntactically valid JSON can still be an unreadable row for the
        // caller. Fall back to the complete baseline in that case as well.
        return Ok(crate::files::read_state::<Value>(&path)?.and_then(decode));
    }
    Ok(decode(legacy))
}

struct Overlay {
    metadata: serde_json::Map<String, Value>,
    rows: BTreeMap<String, Option<Value>>,
}

fn overlay(run: &Path, legacy: &Value) -> Result<Option<Overlay>, Error> {
    let path = run.join(OVERLAY);
    match path.symlink_metadata() {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    changes(&mut crate::sqlite::open_index(&path, BUSY)?, legacy)
}

/// What changed since the file was written. None: the index is of another one.
fn changes(db: &mut Connection, legacy: &Value) -> Result<Option<Overlay>, Error> {
    let tx = db.transaction()?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version != 1 {
        return Ok(None);
    }
    let Some((base, facts)) = tx
        .query_row("SELECT base,facts FROM seed WHERE id=1", [], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .optional()?
    else {
        return Ok(None);
    };
    if identity(legacy) != base || !legacy["sessions"].is_object() {
        return Ok(None);
    }
    let metadata = serde_json::from_str(&facts)?;
    let mut changed = BTreeMap::new();
    let mut statement = tx.prepare("SELECT id,facts FROM rows")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let facts = row
            .get::<_, Option<String>>(1)?
            .map(|facts| serde_json::from_str(&facts))
            .transpose()?;
        changed.insert(id, facts);
    }
    Ok(Some(Overlay {
        metadata,
        rows: changed,
    }))
}

/// Do not let a permanently broken disposable overlay turn every subsequent
/// checkpoint back into a whole-list write. Retain the damaged files together
/// for inspection; a recent legacy baseline can still seed a new index.
fn quarantine(path: &Path) -> std::io::Result<()> {
    let folder = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    let saved = tempfile::Builder::new()
        .prefix("sessions-corrupt-")
        .tempdir_in(folder)?
        .keep();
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

/// Only the resident's list checkpoint holds a writer.
pub struct Writer {
    db: Connection,
    path: std::path::PathBuf,
    /// The file the rows in the index are changes of.
    base: Option<crate::files::FileStamp>,
    /// Whether that file alone is the whole list.
    whole: bool,
}

#[test]
fn a_cut_display_index_leaves_the_rollback_list_readable() {
    let base = serde_json::json!({"epoch":1,"sessions":{"ses_a":{"title":"before"}}});
    for damage in [None, Some(""), Some("SQLite format 3")] {
        let home = tempfile::tempdir().unwrap();
        let run = home.path();
        let mut writer = Writer::open(run).unwrap();
        writer.reset(run, &base, &base).unwrap();
        drop(writer);
        let file = run.join(OVERLAY);
        match damage {
            None => std::fs::remove_file(&file).unwrap(),
            Some(bytes) => std::fs::write(&file, bytes).unwrap(),
        }
        assert_eq!(read_authoritative(run, Some).unwrap().as_ref(), Some(&base));
        let mut writer = Writer::open(run).unwrap();
        writer.reset(run, &base, &base).unwrap();
        assert!(writer.legacy_is_current(run));
        writer.update(&base, [("ses_a".into(), Some(r#"{"title":"after"}"#.into()))], false).unwrap();
        assert!(!writer.legacy_is_current(run));
        assert_eq!(read_authoritative(run, Some).unwrap().unwrap()["sessions"]["ses_a"]["title"], "after");
        let sync: i64 = writer.db.pragma_query_value(None, "synchronous", |r| r.get(0)).unwrap();
        assert_eq!(sync, 1, "only a display row changed");
        writer.reset(run, &base, &base).unwrap();
        assert!(writer.legacy_is_current(run));
        let sync: i64 = writer.db.pragma_query_value(None, "synchronous", |r| r.get(0)).unwrap();
        assert_eq!(sync, 2, "a new rollback baseline after a display save");
        writer.update(&base, [("ses_a".into(), None)], true).unwrap();
        assert!(!writer.legacy_is_current(run));
        let sync: i64 = writer.db.pragma_query_value(None, "synchronous", |r| r.get(0)).unwrap();
        assert_eq!(sync, 2, "changed a retained stop");
    }
}

impl Writer {
    pub fn open(run: &Path) -> Result<Self, Error> {
        crate::files::create_private_dirs(&run.join("lists"))?;
        let path = run.join(OVERLAY);
        let open =
            || crate::sqlite::open_wal(&path, BUSY, "session seed", &[scheme]).map_err(Error::from);
        let db = match open() {
            Err(error) if error.corrupt() => {
                quarantine(&path)?;
                open()?
            }
            other => other?,
        };
        Ok(Self { db, path, base: None, whole: false })
    }

    /// Goes on with what's there: every row as it's kept, for only those that differ to be
    /// written. None: there's no list to go on with, or too much of it changed since.
    pub fn resume(&mut self, run: &Path) -> Result<Option<BTreeMap<String, Value>>, Error> {
        let path = run.join(LEGACY);
        let stamp = crate::files::file_stamp(&path)?;
        let Some(mut legacy) = crate::files::read_state::<Value>(&path)? else { return Ok(None) };
        let Some(changed) = changes(&mut self.db, &legacy)? else { return Ok(None) };
        let Some(sessions) = legacy.get_mut("sessions").and_then(Value::as_object_mut) else { return Ok(None) };
        let mut sessions: BTreeMap<_, _> = std::mem::take(sessions).into_iter().collect();
        let count = changed.rows.len();
        for (id, facts) in changed.rows {
            match facts {
                Some(facts) => sessions.insert(id, facts),
                None => sessions.remove(&id),
            };
        }
        if count > sessions.len() + APART {
            return Ok(None);
        }
        (self.base, self.whole) = (stamp, false);
        Ok(Some(sessions))
    }

    /// Whether the file is still the one the index has the changes of.
    pub fn has_base(&self, run: &Path) -> bool {
        self.base.as_ref().is_some_and(|saved| {
            crate::files::file_stamp(&run.join(LEGACY)).ok().flatten().as_ref() == Some(saved)
        })
    }

    pub fn legacy_is_current(&self, run: &Path) -> bool {
        self.whole && self.has_base(run)
    }

    /// The caller falls back to a whole seed when a transaction fails. A
    /// damaged page can first be discovered during that transaction, not at
    /// open. Close the connection before retiring known-corrupt files.
    pub fn abandon(self, error: &Error) {
        let known_corrupt = error.corrupt();
        let path = self.path.clone();
        drop(self);
        if known_corrupt {
            let _ = quarantine(&path);
        }
    }

    /// Writes the whole list anew. If stopped between the two files, the file alone is complete
    /// and its identity rejects the changes of the one before.
    pub fn reset(
        &mut self,
        run: &Path,
        snapshot: &impl serde::Serialize,
        facts: &Value,
    ) -> Result<(), Error> {
        (self.base, self.whole) = (None, false);
        let path = run.join(LEGACY);
        crate::files::write_atomic(&path, &serde_json::to_vec(snapshot)?)?;
        self.db.pragma_update(None, "synchronous", "FULL")?;
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM rows", [])?;
        tx.execute(
            "INSERT OR REPLACE INTO seed VALUES (1,?1,?2)",
            params![identity(facts), facts.to_string()],
        )?;
        tx.commit()?;
        (self.base, self.whole) = (crate::files::file_stamp(&path).ok().flatten(), true);
        Ok(())
    }

    /// Each record is either a changed row or a tombstone; untouched rows
    /// aren't serialized, written or replayed.
    pub fn update(
        &mut self,
        facts: &Value,
        rows: impl IntoIterator<Item = (String, Option<String>)>,
        stops_changed: bool,
    ) -> Result<(), Error> {
        self.whole = false;
        // A display row can be discovered again. Losing even the removal of an error
        // stop would change what runs on restart, so seal either change with its rows.
        self.db.pragma_update(None, "synchronous", if stops_changed { "FULL" } else { "NORMAL" })?;
        let tx = self.db.transaction()?;
        tx.execute("UPDATE seed SET facts=?1 WHERE id=1", [facts.to_string()])?;
        {
            let mut write = tx.prepare_cached("INSERT OR REPLACE INTO rows VALUES (?1,?2)")?;
            for (id, facts) in rows {
                write.execute(params![id, facts])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}
