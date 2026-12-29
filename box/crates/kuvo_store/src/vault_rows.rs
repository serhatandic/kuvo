//! The Vault's own records on this computer (`box/vault/vault.db`): a row for each item and each
//! permission, never a password. One change writes its rows, not everything that's kept.
//!
//! What's kept of a kind counts only as its `Head` says: a number that goes up with every change
//! and what all rows come to (`row_groups`), signed by the Vault with its key. A row changed, added,
//! taken away or put back from outside is told by that, as is a file that lost something.
//!
//! `pending` holds the change that's under way, sealed by the Vault, for as long as a part of it is
//! outside this file (a password, the Keychain, what's told of it).

use crate::{
    files,
    row_groups::{self, Counted, GROUPS, Group},
    sqlite,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, config::DbConfig, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
pub use sqlite::Error;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

pub const FILE: &str = "box/vault/vault.db";
pub const FAMILY: &str = "Vault records";
const BUSY: Duration = Duration::from_secs(3);
const DOMAIN: &[u8] = b"kuvo vault records v1\0";
/// How far apart new rows are put, so one can go between two without moving any.
const APART: i64 = 1 << 20;

const STEPS: &[sqlite::Step] = &[|connection| {
    connection.execute_batch(
        "CREATE TABLE row (
            kind INTEGER NOT NULL, part INTEGER NOT NULL, id TEXT NOT NULL,
            place INTEGER NOT NULL, json TEXT NOT NULL,
            PRIMARY KEY (kind, part, id)) WITHOUT ROWID;
         CREATE TABLE part (
            kind INTEGER NOT NULL, part INTEGER NOT NULL, digest BLOB NOT NULL, rows INTEGER NOT NULL,
            PRIMARY KEY (kind, part)) WITHOUT ROWID;
         CREATE TABLE head (kind INTEGER PRIMARY KEY, number INTEGER NOT NULL, digest TEXT NOT NULL, signature TEXT NOT NULL);
         CREATE TABLE pending (one INTEGER PRIMARY KEY CHECK (one = 1), sealed TEXT NOT NULL);",
    )
}];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Items = 1,
    Grants = 2,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    pub number: u64,
    /// SHA-256 of all rows, in hex.
    pub digest: String,
    pub signature: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub id: String,
    /// Its place among the others: they're in the order of these.
    pub place: i64,
    pub json: String,
}

impl Row {
    fn digest(&self) -> row_groups::Digest {
        Sha256::new().chain_update(self.place.to_be_bytes()).chain_update(&self.json).finalize().into()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub rows: Vec<Row>,
    pub gone: Vec<String>,
}

impl Change {
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.gone.is_empty()
    }

    /// What makes `old` (in its order) into `new`, each with its ID, in this order. Rows that stay
    /// where they are among the others aren't touched.
    pub fn between(old: &[Row], new: Vec<(String, String)>) -> Self {
        let before: HashMap<&str, &Row> = old.iter().map(|row| (row.id.as_str(), row)).collect();
        let mut seen = HashSet::new();
        // (Two of one ID are both kept: nothing of the person's is dropped for it.)
        let new: Vec<(String, String)> = new.into_iter().map(|(mut id, json)| {
            while !seen.insert(id.clone()) {
                id.push('#');
            }
            (id, json)
        }).collect();
        let places = placed(&new.iter().map(|(id, _)| before.get(id.as_str()).map(|row| row.place)).collect::<Vec<_>>());
        let gone = old.iter().filter(|row| !seen.contains(&row.id)).map(|row| row.id.clone()).collect();
        let rows = new.into_iter().zip(places).map(|((id, json), place)| Row { id, place, json })
            .filter(|row| before.get(row.id.as_str()) != Some(&row)).collect();
        Self { rows, gone }
    }
}

/// A place for each, in order. Those that have one keep it wherever that's possible.
fn placed(had: &[Option<i64>]) -> Vec<i64> {
    let stay = longest_in_order(had);
    let mut places: Vec<i64> = Vec::with_capacity(had.len());
    let mut at = 0;
    while at < had.len() {
        if let Some(place) = had[at].filter(|_| stay.contains(&at)) {
            places.push(place);
            at += 1;
            continue;
        }
        let before = places.last().copied().unwrap_or(0);
        let next = (at..had.len()).find(|n| stay.contains(n)).unwrap_or(had.len());
        let count = (next - at) as i64;
        let step = match had.get(next).copied().flatten() {
            Some(after) => (after - before) / (count + 1),
            None => APART.min((i64::MAX - before) / (count + 1)),
        };
        if step <= 0 {
            // (No room left between two: all are put anew.)
            return (1..=had.len() as i64).map(|n| n * APART).collect();
        }
        places.extend((1..=count).map(|n| before + n * step));
        at = next;
    }
    places
}

/// Which of these are in order already, as many as can be.
fn longest_in_order(had: &[Option<i64>]) -> BTreeSet<usize> {
    let mut ends: Vec<usize> = Vec::new();
    let mut before = vec![None; had.len()];
    for (n, place) in had.iter().enumerate() {
        let Some(place) = place.filter(|place| *place > 0) else { continue };
        let length = ends.partition_point(|end| had[*end] < Some(place));
        before[n] = length.checked_sub(1).map(|last| ends[last]);
        match ends.get_mut(length) {
            Some(end) => *end = n,
            None => ends.push(n),
        }
    }
    let mut stay = BTreeSet::new();
    let mut last = ends.last().copied();
    while let Some(n) = last {
        stay.insert(n);
        last = before[n];
    }
    stay
}

/// Everything kept of a kind, in its order, as its head says it is.
#[derive(Debug)]
pub struct Kept {
    pub head: Head,
    pub rows: Vec<Row>,
}

/// A kind's change in a commit: from the head it's made for to the next number.
pub struct Next<'a> {
    pub kind: Kind,
    /// Number and digest. None: there's nothing of this kind yet.
    pub before: Option<(u64, &'a str)>,
    pub number: u64,
    pub change: &'a Change,
}

/// Whether this says the file lost something or was changed from outside: not that it can't be
/// read now, nor that a newer Kuvo wrote it.
pub fn is_damage(error: &Error) -> bool {
    match error {
        Error::Sql(source) | Error::Open { source, .. } => {
            sqlite::is_damaged(source)
                || matches!(source, rusqlite::Error::FromSqlConversionFailure(..) | rusqlite::Error::InvalidColumnType(..) | rusqlite::Error::IntegralValueOutOfRange(..))
                // (A table that isn't there.)
                || matches!(source, rusqlite::Error::SqliteFailure(error, _) | rusqlite::Error::SqlInputError { error, .. } if error.code == rusqlite::ErrorCode::Unknown && error.extended_code == 1)
        }
        Error::ReadLease(error) => error.kind() == io::ErrorKind::InvalidData,
        _ => false,
    }
}

fn is_full(error: &Error) -> bool {
    matches!(error, Error::Sql(source) if source.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull))
}

fn damaged(what: &str) -> Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("The Vault's records have {what}.")).into()
}

/// The file on the disk, whatever its name is now.
type Identity = (u64, u128);

pub struct VaultRows {
    path: PathBuf,
    kept: Mutex<Option<(Identity, Connection)>>,
    /// The log still has something that was taken away.
    leftovers: AtomicBool,
}

fn archives(folder: &Path) -> io::Result<Vec<(u64, PathBuf)>> {
    let mut all = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let number = match name {
            "damaged" => 1,
            _ => {
                let Some(n) = name.strip_prefix("damaged-").and_then(|s| s.parse::<u64>().ok()) else { continue };
                if n < 2 || name != format!("damaged-{n}") { continue }
                n
            }
        };
        if entry.file_type()?.is_dir() {
            all.push((number, entry.path()));
        }
    }
    all.sort_unstable_by_key(|(n, _)| *n);
    Ok(all)
}

fn metadata_only(folder: &Path) -> Result<bool, Error> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() { return Ok(false) }
        match entry.file_name().to_str() {
            Some("vault.db" | "vault.db-shm") => (),
            Some("vault.db-wal" | "vault.db-journal") if entry.metadata()?.len() == 0 => (),
            _ => return Ok(false),
        }
    }
    let Ok(mut uri) = url::Url::from_file_path(folder.join("vault.db")) else { return Ok(false) };
    uri.set_query(Some("immutable=1"));
    let db = sqlite::open_immutable_index(uri.as_str(), BUSY)?;
    let version: usize = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let check: String = db.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    Ok(version == STEPS.len() && check == "ok" &&
        db.query_row("SELECT NOT EXISTS(SELECT 1 FROM pending)", [], |row| row.get::<_, bool>(0))?)
}

impl VaultRows {
    pub fn of(home: &Path) -> Self {
        Self { path: home.join(FILE), kept: Mutex::new(None), leftovers: AtomicBool::new(false) }
    }

    pub fn rebuilding(home: &Path) -> Self {
        let mut staged = Self::of(home);
        staged.path.set_file_name("rebuilding.db");
        staged
    }

    /// A complete replacement must be durable before moving the damaged
    /// database. The new file is self-contained, including any redo record.
    pub fn seal_rebuild(&self) -> Result<(), Error> {
        if self.with(false, |db| Ok(sqlite::empty_log(db)?))? != Some(true) {
            return Err(io::Error::from(io::ErrorKind::WouldBlock).into());
        }
        *self.kept.lock().unwrap_or_else(PoisonError::into_inner) = None;
        files::seal_state(&self.path)?;
        Ok(())
    }

    pub fn publish_rebuild(&self, staged: Self) -> Result<(), Error> {
        if self.path.try_exists()? {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
        }
        files::replace_synced(&staged.path, &self.path)?;
        Ok(())
    }

    /// Only on a confirmed rebuild, with the Vault writer lock held. Move the database
    /// first. A retry after a stop can then finish moving its side files before SQLite
    /// is allowed to create a new database with the old name.
    pub fn set_aside(&self) -> Result<(), Error> {
        crate::fence::check()?;
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, old)) = kept.take() {
            old.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
        }
        let folder = files::parent(&self.path)?;
        let saving = folder.join("setting-aside");
        files::private_folder(&saving)?;
        for name in ["vault.db", "vault.db-wal", "vault.db-shm", "vault.db-journal"] {
            let from = folder.join(name);
            if from.try_exists()? {
                let to = saving.join(name);
                if to.try_exists()? {
                    return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
                }
                files::replace_synced(&from, &to)?;
            }
        }
        if std::fs::read_dir(&saving)?.next().is_none() {
            std::fs::remove_dir(&saving)?;
            return Ok(());
        }
        let damaged = match archives(folder)?.last() {
            None => folder.join("damaged"),
            Some((number, _)) => {
                let next = number.checked_add(1).ok_or_else(|| io::Error::from(io::ErrorKind::AlreadyExists))?;
                folder.join(format!("damaged-{next}"))
            }
        };
        if damaged.try_exists()? {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
        }
        files::replace_synced(&saving, &damaged)?;
        self.leftovers.store(false, Ordering::Release);
        Ok(())
    }

    /// Once on a later start under the writer lock, never during a rebuild.
    /// Unreadable records and journals might hold a password's only copy.
    pub fn retire_archives(&self) -> io::Result<()> {
        let folder = files::parent(&self.path)?;
        if !self.path.try_exists()? || folder.join("rebuilding.db").try_exists()? || folder.join("setting-aside").try_exists()? {
            return Ok(());
        }
        let mut old = archives(folder)?;
        old.pop(); // Always keep the newest.
        for (_, path) in old {
            if !metadata_only(&path).unwrap_or(false) {
                continue;
            }
            crate::fence::check()?;
            for name in ["vault.db-wal", "vault.db-shm", "vault.db-journal", "vault.db"] {
                files::remove_file_synced(&path.join(name))?;
            }
            std::fs::remove_dir(path)?;
        }
        Ok(())
    }

    /// Also whether it's empty: nothing was ever kept in it, or all of it is lost.
    fn identity(&self) -> io::Result<Option<(Identity, bool)>> {
        Ok(files::file_stamp(&self.path)?.map(|stamp| ((stamp.device, stamp.file), stamp.size == 0)))
    }

    /// None: there's no file, or an empty one. It's only made where `make` says so.
    fn with<T>(&self, make: bool, using: impl FnOnce(&mut Connection) -> Result<T, Error>) -> Result<Option<T>, Error> {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        let here = self.identity()?;
        if let Some((_, old)) = kept.take_if(|(open, _)| here.is_none_or(|(here, _)| *open != here)) {
            // (Another file has its name now: closing this one mustn't touch that one's log.)
            old.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
        }
        if kept.is_none() {
            if !make && here.is_none_or(|(_, empty)| empty) {
                return Ok(None);
            }
            files::private_folder(files::parent(&self.path)?)?;
            let connection = sqlite::open_wal(&self.path, BUSY, FAMILY, STEPS)?;
            // What a removed item was called doesn't stay behind, nor a log as large as an import.
            connection.query_row("PRAGMA secure_delete=ON", [], |_| Ok(()))?;
            connection.query_row("PRAGMA journal_size_limit=1048576", [], |_| Ok(()))?;
            let (identity, _) = self.identity()?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
            *kept = Some((identity, connection));
        }
        let done = using(&mut kept.as_mut().expect("just opened").1);
        // (After anything unexpected the next use opens it afresh. A full disk only takes the change
        // back: to open it again would need room, and what's there can be read all along.)
        if done.as_ref().is_err_and(|error| !is_full(error)) {
            *kept = None;
        }
        done.map(Some)
    }

    pub fn head(&self, kind: Kind) -> Result<Option<Head>, Error> {
        self.with(false, |connection| head(connection, kind)).map(Option::flatten)
    }

    /// All of a kind, checked against its head: rows that don't come to it are refused as damage.
    /// Whether the head itself is the Vault's own is for its key to say. None: nothing is kept.
    pub fn read(&self, kind: Kind) -> Result<Option<Kept>, Error> {
        self.with(false, |connection| {
            let transaction = connection.transaction()?;
            let Some(head) = head(&transaction, kind)? else {
                let rows: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM row WHERE kind = ?1)", [kind as u8], |row| row.get(0))?;
                return if rows { Err(damaged("rows nothing speaks for")) } else { Ok(None) };
            };
            let mut groups = vec![Group::default(); GROUPS];
            let mut rows = Vec::new();
            let mut query = transaction.prepare_cached("SELECT part, id, place, json FROM row WHERE kind = ?1 ORDER BY part, id")?;
            let mut found = query.query([kind as u8])?;
            while let Some(row) = found.next()? {
                let (part, row) = (row.get::<_, u8>(0)?, Row { id: row.get(1)?, place: row.get(2)?, json: row.get(3)? });
                if part != row_groups::group_of(&row.id) {
                    return Err(damaged("a row in another's place"));
                }
                groups[usize::from(part)].row(&row.id, &row.digest());
                rows.push(row);
            }
            let groups: Vec<Counted> = groups.into_iter().map(Group::counted).collect();
            if groups != parts(&transaction, kind)? || row_groups::all(DOMAIN, &groups).1 != head.digest {
                return Err(damaged("other rows than were kept"));
            }
            rows.sort_by_key(|row| row.place);
            Ok(Some(Kept { head, rows }))
        }).map(Option::flatten)
    }

    /// Whether any of these is there.
    pub fn has<'a>(&self, kind: Kind, ids: impl IntoIterator<Item = &'a str>) -> Result<bool, Error> {
        self.with(false, |connection| {
            let mut query = connection.prepare_cached("SELECT 1 FROM row WHERE kind = ?1 AND part = ?2 AND id = ?3")?;
            for id in ids {
                if query.exists(params![kind as u8, row_groups::group_of(id), id])? {
                    return Ok(true);
                }
            }
            Ok(false)
        }).map(Option::unwrap_or_default)
    }

    /// The change that's under way.
    pub fn pending(&self) -> Result<Option<String>, Error> {
        self.with(false, |connection| {
            Ok(connection.prepare_cached("SELECT sealed FROM pending")?.query_row([], |row| row.get(0)).optional()?)
        }).map(Option::flatten)
    }

    /// Keeps these changes and what's still under way after them, all of it or nothing. `sign`
    /// gives a head's signature.
    pub fn commit(&self, next: &[Next], pending: Option<&str>, sign: impl Fn(Kind, u64, &str) -> String) -> Result<(), Error> {
        self.with(true, |connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for next in next {
                let here = head(&transaction, next.kind)?;
                if here.as_ref().map(|head| (head.number, head.digest.as_str())) != next.before {
                    return Err(damaged("changed meanwhile"));
                }
                let digest = apply(&transaction, next.kind, next.change)?;
                transaction.execute("INSERT INTO head (kind, number, digest, signature) VALUES (?1, ?2, ?3, ?4)
                    ON CONFLICT (kind) DO UPDATE SET number = excluded.number, digest = excluded.digest, signature = excluded.signature",
                    params![next.kind as u8, next.number, digest, sign(next.kind, next.number, &digest)])?;
            }
            match pending {
                Some(sealed) => transaction.execute("INSERT INTO pending (one, sealed) VALUES (1, ?1) ON CONFLICT (one) DO UPDATE SET sealed = excluded.sealed", [sealed])?,
                None => transaction.execute("DELETE FROM pending", [])?,
            };
            crate::fence::check()?;
            #[cfg(debug_assertions)]
            sqlite::stop_for_test(FILE, "before-commit");
            transaction.commit()?;
            #[cfg(debug_assertions)]
            sqlite::stop_for_test(FILE, "after-commit");
            Ok(())
        }).map(|_| ())
    }

    /// The change under way is done. This doesn't wait for the disk: where the power goes before
    /// it's there, the change is found under way once more, and doing it again changes nothing.
    pub fn done(&self) -> Result<(), Error> {
        self.with(false, |connection| {
            crate::fence::check()?;
            connection.pragma_update(None, "synchronous", "NORMAL")?;
            let done = connection.execute("DELETE FROM pending", []);
            // (Also where that failed: the next change is one the disk must have.)
            connection.pragma_update(None, "synchronous", "FULL")?;
            Ok(done.map(drop)?)
        }).map(|_| ())?;
        if self.leftovers.load(Ordering::Relaxed) {
            self.forget();
        }
        Ok(())
    }

    /// Nothing that was taken away stays in the log: neither a name nor a sealed password. Where
    /// that can't be done now, it's done with a later change. (In the file itself it's written over
    /// as it goes: `secure_delete`.)
    pub fn forget(&self) {
        let forgot = self.with(false, |connection| Ok(sqlite::empty_log(connection)?));
        self.leftovers.store(!matches!(forgot, Ok(Some(true) | None)), Ordering::Relaxed);
    }

    /// Lets go of all of it, for what's kept elsewhere to be taken in from the start.
    pub fn clear(&self) -> Result<(), Error> {
        self.with(false, |connection| {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            transaction.execute_batch("DELETE FROM row; DELETE FROM part; DELETE FROM head; DELETE FROM pending")?;
            crate::fence::check()?;
            Ok(transaction.commit()?)
        }).map(|_| ())
    }

    /// No more than this many pages, as a disk without room.
    #[doc(hidden)]
    pub fn full_for_test(&self, full: bool) -> Result<(), Error> {
        self.with(true, |connection| {
            let pages: i64 = connection.query_row("PRAGMA page_count", [], |row| row.get(0))?;
            connection.query_row(&format!("PRAGMA max_page_count={}", if full { pages } else { 1 << 30 }), [], |_| Ok(()))?;
            Ok(())
        }).map(|_| ())
    }
}

fn head(connection: &Connection, kind: Kind) -> Result<Option<Head>, Error> {
    Ok(connection.prepare_cached("SELECT number, digest, signature FROM head WHERE kind = ?1")?
        .query_row([kind as u8], |row| Ok(Head { number: row.get(0)?, digest: row.get(1)?, signature: row.get(2)? })).optional()?)
}

/// Each group's digest and rows, as they were last counted.
fn parts(connection: &Connection, kind: Kind) -> Result<Vec<Counted>, Error> {
    let mut parts = row_groups::none();
    let mut query = connection.prepare_cached("SELECT part, digest, rows FROM part WHERE kind = ?1")?;
    let mut rows = query.query([kind as u8])?;
    while let Some(row) = rows.next()? {
        let digest = row.get::<_, Vec<u8>>(1)?.try_into().map_err(|_| damaged("an unreadable digest"))?;
        parts[usize::from(row.get::<_, u8>(0)?)] = (digest, row.get(2)?);
    }
    Ok(parts)
}

/// Puts the rows in, counts the groups they're in again, and answers what all come to.
fn apply(connection: &Connection, kind: Kind, change: &Change) -> Result<String, Error> {
    let mut touched = BTreeSet::new();
    let mut take = connection.prepare_cached("DELETE FROM row WHERE kind = ?1 AND part = ?2 AND id = ?3")?;
    for id in &change.gone {
        let part = row_groups::group_of(id);
        take.execute(params![kind as u8, part, id])?;
        touched.insert(part);
    }
    let mut put = connection.prepare_cached("INSERT INTO row (kind, part, id, place, json) VALUES (?1, ?2, ?3, ?4, ?5)
        ON CONFLICT (kind, part, id) DO UPDATE SET place = excluded.place, json = excluded.json")?;
    for row in &change.rows {
        let part = row_groups::group_of(&row.id);
        put.execute(params![kind as u8, part, row.id, row.place, row.json])?;
        touched.insert(part);
    }
    let mut query = connection.prepare_cached("SELECT id, place, json FROM row WHERE kind = ?1 AND part = ?2 ORDER BY id")?;
    let mut keep = connection.prepare_cached("INSERT INTO part (kind, part, digest, rows) VALUES (?1, ?2, ?3, ?4)
        ON CONFLICT (kind, part) DO UPDATE SET digest = excluded.digest, rows = excluded.rows")?;
    for part in touched {
        let mut group = Group::default();
        for row in query.query_map(params![kind as u8, part], |row| Ok(Row { id: row.get(0)?, place: row.get(1)?, json: row.get(2)? }))? {
            let row = row?;
            group.row(&row.id, &row.digest());
        }
        let (digest, rows) = group.counted();
        keep.execute(params![kind as u8, part, digest.as_slice(), rows])?;
    }
    Ok(row_groups::all(DOMAIN, &parts(connection, kind)?).1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rebuild_can_stop_between_moving_the_database_and_its_log() {
        let home = tempfile::tempdir().unwrap();
        let db = VaultRows::of(home.path());
        let folder = db.path.parent().unwrap();
        let saving = folder.join("setting-aside");
        files::private_folder(&saving).unwrap();
        std::fs::write(saving.join("vault.db"), b"first").unwrap();
        for name in ["vault.db-wal", "vault.db-shm", "vault.db-journal"] {
            std::fs::write(folder.join(name), name).unwrap();
        }
        db.set_aside().unwrap();
        std::fs::write(&db.path, b"second").unwrap();
        db.set_aside().unwrap();
        let first = folder.join("damaged");
        assert_eq!(std::fs::read(first.join("vault.db")).unwrap(), b"first");
        for name in ["vault.db-wal", "vault.db-shm", "vault.db-journal"] {
            assert_eq!(std::fs::read_to_string(first.join(name)).unwrap(), name);
            assert!(!folder.join(name).exists());
        }
        assert_eq!(std::fs::read(folder.join("damaged-2/vault.db")).unwrap(), b"second");
    }

    #[test]
    fn a_later_start_retires_only_older_proven_metadata() {
        let home = tempfile::tempdir().unwrap();
        let db = VaultRows::of(home.path());
        let folder = db.path.parent().unwrap();
        for n in 1..=5 {
            keep(&db, Kind::Items, vec![named(n)]);
            if n == 2 {
                db.commit(&[], Some("only copy of a stopped change"), sign).unwrap();
            }
            db.seal_rebuild().unwrap();
            db.set_aside().unwrap();
        }
        std::fs::write(folder.join("damaged-3/vault.db"), b"unknown").unwrap();
        std::fs::write(folder.join("damaged-4/vault.db-wal"), b"unknown").unwrap();
        assert!(folder.join("damaged/vault.db").exists());
        db.retire_archives().unwrap();
        assert!(folder.join("damaged/vault.db").exists(), "still rebuilding");
        keep(&db, Kind::Items, vec![named(6)]);
        db.retire_archives().unwrap();
        assert!(!folder.join("damaged").exists());
        for n in 2..=5 {
            assert!(folder.join(format!("damaged-{n}/vault.db")).exists());
        }
        db.set_aside().unwrap();
        assert!(folder.join("damaged-6/vault.db").exists());
    }

    fn sign(_: Kind, number: u64, digest: &str) -> String {
        format!("{number}:{digest}")
    }

    fn named(n: usize) -> (String, String) {
        (format!("v_{n:010}"), format!(r#"{{"id":"v_{n:010}","name":"Login {n}"}}"#))
    }

    /// Makes the kind hold these, as its next number.
    fn keep(rows: &VaultRows, kind: Kind, new: Vec<(String, String)>) -> Change {
        let kept = rows.read(kind).unwrap();
        let (old, before) = kept.as_ref().map_or((&[][..], None), |kept| (&kept.rows[..], Some((kept.head.number, kept.head.digest.as_str()))));
        let change = Change::between(old, new);
        rows.commit(&[Next { kind, before, number: before.map_or(1, |(number, _)| number + 1), change: &change }], None, sign).unwrap();
        change
    }

    fn all(rows: &VaultRows, kind: Kind) -> Vec<String> {
        rows.read(kind).unwrap().unwrap().rows.into_iter().map(|row| row.id).collect()
    }

    #[test]
    fn a_change_is_only_the_rows_it_changes_and_the_order_stays() {
        let row = |id: &str, place| Row { id: id.into(), place, json: "{}".into() };
        let new = |ids: &[&str]| ids.iter().map(|id| ((*id).to_owned(), "{}".to_owned())).collect::<Vec<_>>();
        let first = Change::between(&[], new(&["a", "b", "c", "d"]));
        assert_eq!(first.rows, [row("a", APART), row("b", 2 * APART), row("c", 3 * APART), row("d", 4 * APART)]);
        let old = first.rows;
        assert!(Change::between(&old, new(&["a", "b", "c", "d"])).is_empty());
        assert_eq!(Change::between(&old, new(&["a", "c", "d", "b"])).rows, [row("b", 5 * APART)]);
        assert_eq!(Change::between(&old, new(&["d", "a", "b", "c"])).rows, [row("d", APART / 2)]);
        assert_eq!(Change::between(&old, new(&["a", "x", "b", "d"])), Change { rows: vec![row("x", APART + APART / 2)], gone: vec!["c".into()] });
        assert_eq!(Change::between(&old, new(&["a", "b", "b", "c", "d"])).rows, [row("b#", 2 * APART + APART / 2)], "both are kept");
        // Until there's no room between two.
        let mut kept = old;
        let mut whole = 0;
        for n in 0..40 {
            let mut ids: Vec<String> = kept.iter().map(|row| row.id.clone()).collect();
            ids.insert(1, format!("n{n}"));
            let change = Change::between(&kept, ids.iter().map(|id| (id.clone(), "{}".into())).collect());
            whole += usize::from(change.rows.len() > 1);
            for row in change.rows {
                kept.retain(|old| old.id != row.id);
                kept.push(row);
            }
            kept.sort_by_key(|row| row.place);
            assert_eq!(kept.iter().map(|row| row.id.clone()).collect::<Vec<_>>(), ids);
        }
        assert!((1..=3).contains(&whole), "{whole}");
    }

    #[test]
    fn what_is_kept_is_read_back_and_a_change_from_outside_is_told() {
        let home = tempfile::tempdir().unwrap();
        let rows = VaultRows::of(home.path());
        assert!(rows.read(Kind::Items).unwrap().is_none() && !home.path().join(FILE).exists(), "reading makes nothing");
        keep(&rows, Kind::Items, (0..600).map(named).collect());
        keep(&rows, Kind::Grants, (0..600).map(named).collect());
        let change = keep(&rows, Kind::Items, (1..601).map(named).collect());
        assert_eq!((change.rows.len(), change.gone.len()), (1, 1));
        assert_eq!(all(&rows, Kind::Items), (1..601).map(|n| named(n).0).collect::<Vec<_>>());
        assert_eq!(rows.head(Kind::Items).unwrap().unwrap().number, 2);
        drop(rows);

        let outside = |sql: &str| {
            let db = Connection::open(home.path().join(FILE)).unwrap();
            db.execute_batch(sql).unwrap();
        };
        let rows = VaultRows::of(home.path());
        for (change, back) in [
            ("UPDATE row SET json = '{}' WHERE id = 'v_0000000007' AND kind = 1", "UPDATE row SET json = '{\"id\":\"v_0000000007\",\"name\":\"Login 7\"}' WHERE id = 'v_0000000007' AND kind = 1"),
            ("CREATE TABLE other AS SELECT * FROM row WHERE id = 'v_0000000007'; DELETE FROM row WHERE id = 'v_0000000007'", "INSERT INTO row SELECT * FROM other; DROP TABLE other"),
            ("UPDATE row SET place = place + 1 WHERE id = 'v_0000000007'", "UPDATE row SET place = place - 1 WHERE id = 'v_0000000007'"),
            ("ALTER TABLE row RENAME TO other", "ALTER TABLE other RENAME TO row"),
            ("CREATE TABLE other AS SELECT * FROM head; DELETE FROM head", "INSERT INTO head SELECT * FROM other; DROP TABLE other"),
        ] {
            outside(change);
            let error = rows.read(Kind::Items).unwrap_err();
            assert!(is_damage(&error), "{change}: {error}");
            outside(back);
            assert_eq!(all(&rows, Kind::Items).len(), 600, "{back}");
        }
        // One that's no database, and one that's gone, are never an empty one.
        drop(rows);
        let bytes = std::fs::read(home.path().join(FILE)).unwrap();
        std::fs::write(home.path().join(FILE), b"not a database, but some other words that are here").unwrap();
        let rows = VaultRows::of(home.path());
        assert!(is_damage(&rows.read(Kind::Items).unwrap_err()));
        assert!(is_damage(&rows.pending().unwrap_err()));
        std::fs::write(home.path().join(FILE), bytes).unwrap();
        assert_eq!(all(&rows, Kind::Items).len(), 600);
    }

    #[test]
    fn a_file_put_in_its_place_while_its_open_is_the_one_that_counts() {
        if cfg!(windows) {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        for (home, count) in [(&home, 3), (&other, 5)] {
            keep(&VaultRows::of(home.path()), Kind::Items, (0..count).map(named).collect());
        }
        let rows = VaultRows::of(home.path());
        keep(&rows, Kind::Items, (0..4).map(named).collect());
        for end in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(home.path().join(format!("{FILE}{end}")));
        }
        std::fs::rename(other.path().join(FILE), home.path().join(FILE)).unwrap();
        assert_eq!(all(&rows, Kind::Items).len(), 5);
        keep(&rows, Kind::Items, (0..6).map(named).collect());
        drop(rows);
        assert_eq!(all(&VaultRows::of(home.path()), Kind::Items).len(), 6);
    }

    /// With 2,000 items and as many permissions, what one change writes is a few pages.
    #[test]
    fn one_change_writes_a_few_pages_of_a_long_list() {
        let home = tempfile::tempdir().unwrap();
        let rows = VaultRows::of(home.path());
        let long = |n: usize, name: &str| (named(n).0, format!(r#"{{"id":"v_{n:010}","name":"{name}","filler":"{}"}}"#, "x".repeat(380)));
        let mut items: Vec<_> = (0..2_000).map(|n| long(n, "Login")).collect();
        keep(&rows, Kind::Items, items.clone());
        keep(&rows, Kind::Grants, items.clone());
        let written = |change: &dyn Fn()| {
            rows.with(false, |db| Ok(sqlite::empty_log(db)?)).unwrap();
            change();
            std::fs::metadata(home.path().join(format!("{FILE}-wal"))).unwrap().len()
        };
        items[700] = long(700, "Other");
        let renamed = written(&|| { keep(&rows, Kind::Items, items.clone()); });
        assert!(renamed <= 6 * 4_120, "{renamed}");
        let under_way = written(&|| rows.commit(&[], Some(&"x".repeat(2_000)), sign).unwrap());
        assert!(under_way <= 3 * 4_120, "{under_way}");
        let done = written(&|| rows.done().unwrap());
        assert!(done <= 3 * 4_120, "{done}");
        assert!(rows.pending().unwrap().is_none());
    }

    #[test]
    fn a_disk_without_room_changes_nothing() {
        let home = tempfile::tempdir().unwrap();
        let rows = VaultRows::of(home.path());
        keep(&rows, Kind::Items, (0..50).map(named).collect());
        rows.full_for_test(true).unwrap();
        let kept = rows.read(Kind::Items).unwrap().unwrap();
        let change = Change::between(&kept.rows, (0..900).map(named).collect());
        let next = [Next { kind: Kind::Items, before: Some((1, &kept.head.digest)), number: 2, change: &change }];
        let error = rows.commit(&next, None, sign).unwrap_err();
        assert!(error.full() && !is_damage(&error), "{error}");
        assert_eq!(all(&rows, Kind::Items).len(), 50, "what's there can be read while it's full");
        rows.full_for_test(false).unwrap();
        rows.commit(&next, None, sign).unwrap();
        assert_eq!(all(&rows, Kind::Items).len(), 900);
        let again = rows.commit(&next, None, sign).unwrap_err();
        assert!(is_damage(&again), "a change made for another head isn't put in: {again}");
    }
}
