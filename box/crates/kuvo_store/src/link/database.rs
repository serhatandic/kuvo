//! One commit for the setup, including the main and the keys it selects.
//! A small receipt outside SQLite distinguishes an older, otherwise intact
//! database from the last one saved. A crash may leave it one commit behind.
use super::replica;
use crate::{files, kuvo_updates, sqlite};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, io, path::Path};

mod choices;

pub const FILE: &str = "run/setup.db";
pub const RECEIPT: &str = "run/setup.head";
pub struct Setup;
pub type Database = sqlite::Database<Setup>;

impl sqlite::Schema for Setup {
    const FILE: &'static str = FILE;
    const FAMILY: &'static str = "Link state";
    // A receipt, a sequence number and a signature each touch a separate
    // page. Keep those pages small even when the setup has years of history.
    const PAGE_SIZE: Option<u32> = Some(512);
    const STEPS: &'static [sqlite::Step] = &[
        |db| {
            db.execute_batch(
                "CREATE TABLE field (name TEXT PRIMARY KEY, json TEXT NOT NULL) WITHOUT ROWID;
                 CREATE TABLE shared (kind TEXT PRIMARY KEY, json TEXT NOT NULL) WITHOUT ROWID;
                 CREATE TABLE outcome (operation TEXT PRIMARY KEY, json TEXT NOT NULL) WITHOUT ROWID;
                 CREATE TABLE leader (term TEXT PRIMARY KEY, json TEXT NOT NULL) WITHOUT ROWID;
                 CREATE TABLE piece (id INTEGER PRIMARY KEY, digest BLOB UNIQUE NOT NULL, bytes BLOB NOT NULL);
                 CREATE TABLE replica (id INTEGER PRIMARY KEY CHECK(id=1), envelope TEXT NOT NULL, pieces TEXT NOT NULL);
                 CREATE TABLE state (id INTEGER PRIMARY KEY CHECK(id=1), brought BLOB, prior BLOB,
                                     revision BLOB NOT NULL, confirmed INTEGER NOT NULL);"
            )
        },
        |db| {
            db.execute_batch(
                "CREATE TABLE choice (id TEXT PRIMARY KEY, json TEXT NOT NULL) WITHOUT ROWID;
                 CREATE TABLE edit (id TEXT PRIMARY KEY, json TEXT NOT NULL) WITHOUT ROWID;",
            )
        },
        |db| {
            db.execute_batch(
                "CREATE TABLE separated (kind TEXT PRIMARY KEY, json TEXT NOT NULL) WITHOUT ROWID;",
            )
        },
    ];
    type Tables<'a> = &'a Connection;
    fn tables(db: &Connection) -> &Connection {
        db
    }
}

type Record = Map<String, Value>;
type Digest32 = [u8; 32];
type Group = BTreeMap<String, String>;
const FIELDS: usize = 4;
const EDITS: usize = 5;
const SEPARATED: usize = 6;
const COLUMNS: [(&str, &str, &str); 7] = [
    ("field", "name", ""),
    ("shared", "kind", "shared"),
    ("outcome", "operation", "sharedOutcomes"),
    ("leader", "term", "leadership"),
    ("choice", "id", ""),
    ("edit", "id", ""),
    ("separated", "kind", ""),
];

#[derive(Default, PartialEq)]
struct Rows {
    groups: [Group; COLUMNS.len()],
    replica: Option<Value>,
}

fn invalid(why: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("The saved setup database {why}. Kuvo left it in place."),
    )
}

impl Rows {
    fn split(record: &Record, previous: &Self) -> Self {
        let mut rows = Self::default();
        let mut tables = choices::Tables::new(&previous.groups[FIELDS], &previous.groups[EDITS]);
        for (key, value) in record {
            if key == "setupReplica" {
                rows.replica = Some(value.clone());
            } else if let Some(i) = COLUMNS
                .iter()
                .position(|&(_, _, name)| !name.is_empty() && key == name)
                && let Some(map) = value.as_object()
            {
                // Preserve the distinction between absent and present but empty.
                rows.groups[0].insert(key.clone(), "{}".into());
                for (name, item) in map {
                    let json = if key == "shared"
                        && let Some(header) = tables.as_mut().and_then(|t| t.split(name, item))
                    {
                        // Only says so: no edit after the first writes it again.
                        rows.groups[SEPARATED].insert(name.clone(), "{}".into());
                        header
                    } else {
                        item.to_string()
                    };
                    rows.groups[i].insert(name.clone(), json);
                }
            } else {
                rows.groups[0].insert(key.clone(), value.to_string());
            }
        }
        if let Some(tables) = tables {
            (rows.groups[FIELDS], rows.groups[EDITS]) = tables.finish();
        }
        rows
    }

    fn join(&self, small: bool) -> io::Result<Record> {
        let mut record = Record::new();
        for (key, json) in &self.groups[0] {
            if small && COLUMNS[1..FIELDS].iter().any(|&(_, _, name)| name == key) {
                continue;
            }
            record.insert(key.clone(), serde_json::from_str(json)?);
        }
        if small {
            record.insert("formatVersion".into(), Value::from(2));
        } else {
            for (group, &(_, _, name)) in self.groups.iter().zip(&COLUMNS[..FIELDS]).skip(1) {
                if group.is_empty() {
                    continue;
                }
                let target = record
                    .get_mut(name)
                    .and_then(Value::as_object_mut)
                    .ok_or_else(|| invalid("is missing fields"))?;
                for (key, json) in group {
                    target.insert(key.clone(), serde_json::from_str(json)?);
                }
            }
            // Schema 2 separated only the choices, and had no list of it.
            let kinds: Vec<&str> = match self.groups[SEPARATED].is_empty() {
                true if self.has_choices() => vec!["setupChoices"],
                _ => self.groups[SEPARATED].keys().map(String::as_str).collect(),
            };
            for kind in kinds {
                let entry = record
                    .get_mut("shared")
                    .and_then(|map| map.get_mut(kind))
                    .ok_or_else(|| invalid("is missing a separated setting"))?;
                choices::join(kind, entry, &self.groups[FIELDS], &self.groups[EDITS])?;
            }
            if let Some(value) = &self.replica {
                record.insert("setupReplica".into(), value.clone());
            }
        }
        Ok(record)
    }

    fn has_choices(&self) -> bool {
        !self.groups[FIELDS].is_empty() || !self.groups[EDITS].is_empty()
    }

    fn load(db: &Connection) -> io::Result<Self> {
        let mut rows = Self::default();
        // A read-only look before admission must not upgrade the database.
        let version: u32 = db
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(sqlite::Error::from)?;
        let columns = match version {
            1 => &COLUMNS[..FIELDS],
            2 => &COLUMNS[..SEPARATED],
            _ => &COLUMNS[..],
        };
        for (group, &(table, key, _)) in rows.groups.iter_mut().zip(columns) {
            let mut query = db
                .prepare(&format!("SELECT {key},json FROM {table}"))
                .map_err(sqlite::Error::from)?;
            let fields = query
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(sqlite::Error::from)?;
            *group = fields
                .collect::<rusqlite::Result<_>>()
                .map_err(sqlite::Error::from)?;
        }
        rows.replica = replica::read(db)?;
        Ok(rows)
    }

    fn change(&self, db: &Connection, before: &Self) -> rusqlite::Result<()> {
        for ((old, new), &(table, column, _)) in
            before.groups.iter().zip(&self.groups).zip(&COLUMNS)
        {
            if old == new {
                continue;
            }
            let mut drop = db.prepare_cached(&format!("DELETE FROM {table} WHERE {column}=?1"))?;
            for key in old.keys().filter(|key| !new.contains_key(*key)) {
                drop.execute([key])?;
            }
            let mut put = db.prepare_cached(&format!(
                "INSERT INTO {table} VALUES(?1,?2) ON CONFLICT({column}) DO UPDATE SET json=excluded.json"
            ))?;
            for (key, json) in new {
                if old.get(key) != Some(json) {
                    put.execute([key, json])?;
                }
            }
        }
        if self.replica != before.replica {
            replica::replace(db, self.replica.as_ref())?;
        }
        Ok(())
    }

    // The forwarding cache has its own integrity check. Losing it must not
    // invalidate the membership, accepted values or receipts.
    fn revision(
        &self,
        prior: Option<Digest32>,
        confirmed: bool,
        brought: Option<Digest32>,
    ) -> Digest32 {
        let mut hash = Sha256::new();
        hash.update([confirmed as u8]);
        hash.update(prior.unwrap_or_default());
        hash.update(brought.unwrap_or_default());
        // Include extra groups only when present so the earlier revisions
        // still verify on a read-only inspection.
        let groups = if !self.groups[SEPARATED].is_empty() {
            &self.groups[..]
        } else if self.has_choices() {
            &self.groups[..SEPARATED]
        } else {
            &self.groups[..FIELDS]
        };
        for group in groups {
            hash.update((group.len() as u64).to_le_bytes());
            for (name, json) in group {
                for text in [name, json] {
                    hash.update((text.len() as u64).to_le_bytes());
                    hash.update(text.as_bytes());
                }
            }
        }
        hash.finalize().into()
    }
}

#[derive(Default)]
struct Saved {
    rows: Rows,
    confirmed: bool,
    revision: Option<Digest32>,
    prior: Option<Digest32>,
    brought: Option<Digest32>,
    damaged_mirror: bool,
}

// Don't set aside a newer schema or a database that's busy, out of space
// or temporarily inaccessible. Invalid state columns can fail before the
// row digest can be checked.
fn damaged(error: &io::Error) -> bool {
    if error.kind() == io::ErrorKind::InvalidData {
        return true;
    }
    let Some(sqlite::Error::Sql(source)) = error.get_ref().and_then(|e| e.downcast_ref()) else {
        return false;
    };
    matches!(
        source,
        rusqlite::Error::InvalidColumnType(..)
            | rusqlite::Error::FromSqlConversionFailure(..)
            | rusqlite::Error::IntegralValueOutOfRange(..)
    ) || matches!(source, rusqlite::Error::SqliteFailure(_, Some(why)) if why.starts_with("no such table:"))
}

// With the link lock held. Move the database last so a cut never attaches
// a previous journal to a newly imported database.
fn set_aside(home: &Path) -> io::Result<()> {
    Database::of(home).while_closed(|| {
        let run = home.join("run");
        let kept = tempfile::Builder::new()
            .prefix("setup-damaged-")
            .tempdir_in(&run)?
            .keep();
        for name in [
            "setup.db-shm",
            "setup.db-wal",
            "setup.db-journal",
            "setup.db",
        ] {
            let path = run.join(name);
            if path.try_exists()? {
                files::replace_synced(&path, &kept.join(name))?;
            }
        }
        Ok(())
    })
}

impl Saved {
    fn load(db: &Connection) -> io::Result<Self> {
        let state = db
            .query_row(
                "SELECT confirmed,revision,prior,brought FROM state WHERE id=1",
                [],
                |row| {
                    Ok(Self {
                        confirmed: row.get(0)?,
                        revision: Some(row.get(1)?),
                        prior: row.get(2)?,
                        brought: row.get(3)?,
                        ..Self::default()
                    })
                },
            )
            .optional()
            .map_err(sqlite::Error::from)?;
        let mut kept = state.unwrap_or_default();
        kept.rows = Rows::load(db)?;
        if let Some(rev) = kept.revision {
            if rev != kept.rows.revision(kept.prior, kept.confirmed, kept.brought) {
                return Err(invalid("is damaged"));
            }
        } else if kept.rows != Rows::default() {
            return Err(invalid("has no record of its last change"));
        }
        Ok(kept)
    }

    fn get(home: &Path) -> io::Result<Self> {
        let receipt = home.join(RECEIPT);
        let read_head = || {
            files::read_record(&receipt, |bytes| {
                bytes
                    .try_into()
                    .map_err(|_| invalid("has a damaged receipt"))
            })
        };
        let mut head: Option<Digest32> = read_head()?;
        for _ in 0..3 {
            let kept = match Database::saved::<_, io::Error>(home, |db| Self::load(db)) {
                Ok(saved) => saved.unwrap_or_default(),
                // Publication of the receipt precedes every subsequent
                // confirmed commit. Without one, the complete v1 file is
                // still current. Inspection must leave both files alone.
                Err(error) if head.is_none() && damaged(&error) => {
                    let mirror = Self {
                        damaged_mirror: true,
                        ..Self::default()
                    };
                    earlier(&home.join(super::PATH), &mirror)?;
                    if read_head()?.is_some() {
                        return Err(error);
                    }
                    return Ok(mirror);
                }
                Err(error) => return Err(error),
            };
            if !kept.confirmed {
                if head.is_some() {
                    return Err(invalid("is missing or too old"));
                }
                // An empty database can be a migration interrupted before
                // its first commit. Only the complete earlier file can
                // establish what belongs there.
                if kept.revision.is_none()
                    && !home.join(super::PATH).try_exists()?
                    && [FILE, "run/setup.db-wal", "run/setup.db-shm"]
                        .iter()
                        .any(|name| home.join(name).try_exists().unwrap_or(true))
                {
                    return Err(invalid("has no saved setup"));
                }
            } else if kept.revision != head && kept.prior != head {
                // A reader may have spanned several commits. Only retry when
                // publication actually advanced during this read.
                let now = read_head()?;
                if now != head {
                    head = now;
                    continue;
                }
                return Err(invalid("is missing or too old"));
            }
            return Ok(kept);
        }
        Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "The saved setup changed while reading it",
        ))
    }

    fn publish(&self, home: &Path) -> io::Result<()> {
        if !self.confirmed {
            return Ok(());
        }
        let receipt = home.join(RECEIPT);
        let revision = self.revision.ok_or_else(|| invalid("has no revision"))?;
        if files::read(&receipt)?.as_deref() != Some(&revision) {
            files::write_atomic(&receipt, &revision)?;
            #[cfg(test)]
            super::tests::cut("receipt");
        }
        let path = home.join(super::PATH);
        let bytes = serde_json::to_vec(&self.rows.join(true)?)?;
        if files::read(&path)?.as_ref() != Some(&bytes) {
            files::write_atomic(&path, &bytes)?;
            #[cfg(test)]
            super::tests::cut("projection");
        }
        Ok(())
    }

    fn save(
        self,
        home: &Path,
        record: &Record,
        brought: Option<Digest32>,
        confirmed: bool,
    ) -> io::Result<Self> {
        let rows = Rows::split(record, &self.rows);
        let brought = if confirmed { None } else { brought };
        if !self.damaged_mirror
            && self.rows == rows
            && self.confirmed == confirmed
            && self.brought == brought
        {
            return Ok(self);
        }
        let prior = self.confirmed.then_some(self.revision).flatten();

        if self.damaged_mirror {
            set_aside(home)?;
        }
        let revision = rows.revision(prior, confirmed, brought);
        Database::of(home).write::<_, io::Error>(|db| {
            let current: Option<Digest32> = db
                .query_row("SELECT revision FROM state WHERE id=1", [], |r| r.get(0))
                .optional()
                .map_err(sqlite::Error::from)?;
            if current != self.revision {
                return Err(invalid("changed while saving"));
            }
            rows.change(db, &self.rows).map_err(sqlite::Error::from)?;
            db.execute(
                "INSERT OR REPLACE INTO state VALUES(1,?1,?2,?3,?4)",
                params![brought, prior, revision, confirmed],
            )
            .map_err(sqlite::Error::from)?;
            Ok(())
        })?;
        // A FULL commit waits for the write-ahead log once, in SQLite.
        kuvo_os::files::note_wait(&home.join(FILE));
        Ok(Self {
            rows,
            confirmed,
            revision: Some(revision),
            prior,
            brought,
            damaged_mirror: false,
        })
    }
}

fn earlier(path: &Path, saved: &Saved) -> io::Result<Option<(Record, Digest32)>> {
    let old = files::read_record(path, |bytes| {
        let record: Record = serde_json::from_slice(bytes)?;
        if record
            .get("formatVersion")
            .is_some_and(|v| v.as_u64() == Some(2))
        {
            return Err(invalid("is missing or too old for the saved link"));
        }
        if saved.damaged_mirror
            && (record.get("formatVersion").and_then(Value::as_u64) != Some(1)
                || !["key", "keyNow"].iter().any(|k| {
                    record
                        .get(*k)
                        .and_then(Value::as_str)
                        .is_some_and(|key| !key.is_empty())
                }))
        {
            return Err(invalid("has no complete trial file"));
        }
        Ok((record, Sha256::digest(bytes).into()))
    })?;
    if (saved.revision.is_some() || saved.damaged_mirror) && old.is_none() {
        return Err(invalid("is missing its trial file"));
    }
    Ok(old)
}

pub(super) fn read(path: &Path) -> io::Result<Option<Record>> {
    let home = files::parent(files::parent(path)?)?;
    let saved = Saved::get(home)?;
    if saved.confirmed {
        return saved.rows.join(false).map(Some);
    }
    Ok(earlier(path, &saved)?.map(|(record, _)| record))
}

/// Finish a confirmed commit before the Mac Helper selects an identity.
/// A trial still belongs entirely to the earlier file.
pub fn repair(home: &Path) -> io::Result<()> {
    Saved::get(home)?.publish(home)
}

/// Called with the link lock after validation. Nothing is created for a home
/// that doesn't have a setup yet.
pub fn prepare(home: &Path) -> io::Result<()> {
    let saved = Saved::get(home)?;
    if saved.confirmed {
        return saved.publish(home);
    }
    let Some((record, digest)) = earlier(&home.join(super::PATH), &saved)? else {
        return Ok(());
    };
    saved
        .save(home, &record, Some(digest), !kuvo_updates::on_trial(home))?
        .publish(home)
}

pub(super) fn write(path: &Path, record: &Record) -> io::Result<()> {
    let home = files::parent(files::parent(path)?)?;
    let saved = Saved::get(home)?;
    // A failed second write must never turn an accepted edit into a
    // refusal. Return the committed record to the owner. The next open
    // or save finishes the publication under this same lock.
    let publication = if !saved.confirmed {
        // Staged homes still belong to their original layout until the
        // setup owner opens them. A trial file is always authoritative.
        earlier(path, &saved)?;
        let bytes = serde_json::to_vec(record)?;
        if let Err(error) = files::write_atomic(path, &bytes) {
            // Directory sync may have failed after replacement. Under the
            // link lock we can tell exactly which record is now visible.
            if files::read(path)?.as_ref() != Some(&bytes) {
                return Err(error);
            }
            eprintln!("syncing the saved setup: {error}");
        }
        #[cfg(test)]
        super::tests::cut("earlier");
        if saved.revision.is_none() && !saved.damaged_mirror {
            return Ok(());
        }
        saved.save(
            home,
            record,
            Some(Sha256::digest(&bytes).into()),
            !kuvo_updates::on_trial(home),
        )
    } else {
        // Finish any interrupted publication before advancing another step.
        saved.publish(home)?;
        let brought = saved.brought;
        Ok(saved.save(home, record, brought, true)?)
    };
    if let Err(error) = publication.and_then(|committed| committed.publish(home)) {
        eprintln!("publishing the committed setup: {error}");
    }
    Ok(())
}

/// Puts a saved setup back as schema 2 kept it: only the choices are
/// separated, and nothing lists that.
#[cfg(test)]
pub(super) fn as_schema_2(home: &Path) {
    let mut saved = Saved::get(home).unwrap();
    let separated = std::mem::take(&mut saved.rows.groups[SEPARATED]);
    assert!(separated.keys().eq(["setupChoices"]));
    let revision = saved.rows.revision(saved.prior, true, saved.brought);
    let db = Connection::open(home.join(FILE)).unwrap();
    db.execute("UPDATE state SET revision=?1", [revision])
        .unwrap();
    db.execute_batch("DROP TABLE separated; PRAGMA user_version=2")
        .unwrap();
    files::write_atomic(&home.join(RECEIPT), &revision).unwrap();
}
