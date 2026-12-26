use super::invalid;
use crate::{Error, entries, metadata};
use kuvo_store::sqlite;
use rusqlite::Connection;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

/// COMPAT(2027-03-11): What the released Macs' engines leave: 2.0.31 (Kuvo Code 0.5.0 and 0.5.1) and 2.0.32 (0.5.2
/// to 0.7.2, 0.8.0-beta.1) make the same 50 migrations and the same schema.
/// Goes once no supported upgrade, repair or rollback can reach this older installation.
const OLD: (u64, &str) = (50, "20261010180456_project_time_archived");
/// Historical 2.2.6 database schema, not a required OpenCode version.
pub(super) const PINNED: (u64, &str) = (59, "20261030054400_job");

pub(super) fn check_marker_path(source_box: &Path) -> Result<(), Error> {
    let _ = kuvo_store::layout::inspect(&kuvo_store::home::Home::new(source_box.into())?)?;
    Ok(())
}

pub(super) fn databases(data: &Path) -> Result<Vec<PathBuf>, Error> {
    for folder in [data.to_owned(), data.join("opencode")] {
        if metadata(&folder)?.is_some_and(|meta| !meta.is_dir()) {
            return Err(invalid("The staged engine data path must be a directory."));
        }
    }
    let mut databases = Vec::new();
    for entry in entries(&data.join("opencode"))? {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let is_db = name.starts_with("opencode") && name.ends_with(".db");
        let is_companion = name.starts_with("opencode")
            && (name.ends_with(".db-shm") || name.ends_with(".db-wal"));
        if !(is_db || is_companion) {
            continue;
        }
        if !entry.file_type()?.is_file() {
            return Err(invalid(
                "The staged database and its journals must be regular files.",
            ));
        }
        if is_db {
            databases.push(entry.path());
        }
    }
    databases.sort();
    Ok(databases)
}

/// Probe the historical schema without letting SQLite open the app's live
/// database or create sidecars beside it.
pub(super) fn admit_schema(source: &Path, work: &Path) -> Result<(), Error> {
    let databases = databases(&source.join("opencode/data"))?;
    if databases.is_empty() {
        return Ok(());
    }
    let scratch = tempfile::Builder::new()
        .prefix("plan-database-")
        .tempdir_in(work)?;
    for original in databases {
        let name = original.file_name().expect("database entry has a name");
        let clone = scratch.path().join(name);
        let read_mark = || -> Result<Option<String>, Error> {
            super::bounded::clone(&original, &clone, false)?;
            for suffix in ["-wal", "-shm"] {
                let with_suffix = |path: &Path| {
                    let mut sidecar = OsString::from(path);
                    sidecar.push(suffix);
                    PathBuf::from(sidecar)
                };
                let from = with_suffix(&original);
                if metadata(&from)?.is_some() {
                    super::bounded::clone(&from, &with_suffix(&clone), false)?;
                }
            }
            let db = sqlite::open_index(&clone, Duration::from_secs(3))?;
            let has_migration: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'migration')",
                [],
                |row| row.get(0),
            )?;
            if !has_migration {
                let has_tables: bool = db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table')",
                    [],
                    |row| row.get(0),
                )?;
                return Ok(has_tables.then(|| "unknown".into()));
            }
            match schema(&db)? {
                Some((n, last)) if (n, last.as_str()) != OLD && (n, last.as_str()) != PINNED => {
                    let last = if last.is_empty() { "null" } else { &last };
                    Ok(Some(format!("{n} {last}")))
                }
                _ => Ok(None),
            }
        };
        let mark = read_mark().map_err(|error| {
            if error.timed_out() {
                return error;
            }
            invalid(&format!(
                "Your sessions couldn't be read ({error}). Try again."
            ))
        })?;
        if let Some(mark) = mark {
            return Err(invalid(&format!(
                "Kuvo can’t move sessions saved by that version ({mark}). Nothing was changed. Update Kuvo if a newer version is out, then try again."
            )));
        }
    }
    Ok(())
}

pub(super) fn migrate(data: &Path) -> Result<u64, Error> {
    let mut due = None;
    for file in databases(data)? {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let db = sqlite::open_index(&file, Duration::from_secs(3))?;
        match schema(&db)?.as_ref().map(|(n, last)| (*n, last.as_str())) {
            None | Some(PINNED) => {}
            Some(OLD) if name == "opencode.db" => {
                due = Some((file, counts(&db)?));
            }
            Some(other) => {
                return Err(invalid(&format!(
                    "The staged engine database {name} has unsupported migrations ({other:?})."
                )));
            }
        }
    }

    let Some((file, before)) = due else {
        return Ok(0);
    };
    let mut db = sqlite::open_for_move(&file, Duration::from_secs(3))?;
    let transaction = db.transaction()?;
    transaction.execute_batch(include_str!("engine_50_to_59.sql"))?;
    transaction.commit()?;
    db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
    if schema(&db)?.as_ref().map(|(n, last)| (*n, last.as_str())) != Some(PINNED) {
        return Err(invalid(
            "The pinned engine did not bring the staged database up to date.",
        ));
    }
    let after = counts(&db)?;
    for (table, before_count) in &before {
        if after
            .get(table)
            .is_some_and(|current| current < before_count)
        {
            return Err(invalid(&format!(
                "The engine migration lost rows from {table}."
            )));
        }
    }
    Ok(if after.contains_key("session_pending") {
        0
    } else {
        before.get("session_pending").copied().unwrap_or(0)
    })
}

pub(super) fn schema(db: &Connection) -> Result<Option<(u64, String)>, rusqlite::Error> {
    let count: u64 = db.query_row(
        "SELECT count(*) FROM sqlite_schema WHERE type = 'table'",
        [],
        |row| row.get(0),
    )?;
    if count == 0 {
        return Ok(None);
    }
    db.query_row("SELECT count(*), max(id) FROM migration", [], |row| {
        Ok(Some((
            row.get(0)?,
            row.get::<_, Option<String>>(1)?.unwrap_or_default(),
        )))
    })
}

fn counts(db: &Connection) -> Result<BTreeMap<String, u64>, rusqlite::Error> {
    let mut tables = db.prepare("SELECT name FROM sqlite_schema WHERE type = 'table'")?;
    tables
        .query_map([], |row| row.get::<_, String>(0))?
        .map(|name| {
            let name = name?;
            let quoted = name.replace('"', "\"\"");
            let count = db.query_row(&format!("SELECT count(*) FROM \"{quoted}\""), [], |r| {
                r.get(0)
            })?;
            Ok((name, count))
        })
        .collect()
}
