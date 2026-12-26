//! The Vault's list as this computer keeps it (`box/vault/lists`, a file for each setup): a row per login with who may use
//! it, never a password. The setup's main signs a small `Head` over all rows; a change is staged here
//! first and counts only once the signed head is the one it comes to (`settle`), so the list is always
//! one its main signed, whole, whoever its rows came from and wherever this is stopped.
//!
//! A removal is a row too, so the head covers it: a row that's merely missing says nothing about
//! its login, and never costs a password.
//!
//! A head is made from the digests of 256 groups of rows (by a hash of the row's ID), so a change
//! reads one group, and two computers find what differs by comparing groups.

use crate::{row_groups::{self, Counted, GROUPS, Group, hex}, sqlite};
pub use sqlite::Error;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    time::Duration,
};

pub const FOLDER: &str = "box/vault/lists";
pub const FAMILY: &str = "Vault list";
/// What a list that can't be read any more is called.
const ASIDE: &str = "damaged";
const BUSY: Duration = Duration::from_secs(3);
/// The removals always kept, and how many days every one is: a computer that was away for longer
/// can't tell a removed login from a lost one, and keeps its password unused.
const REMOVALS: i64 = 1_000;
const REMOVAL_DAYS: u64 = 90;
/// The row that says up to which number removals may have been let go of.
const LET_GO: &str = "removals";
/// The row that says where a new main went on from, and what was gone back from: the last ones.
const BRANCHES: &str = "branches";
const BRANCHES_KEPT: usize = 50;
const DOMAIN: &[u8] = b"kuvo vault list v1\0";

const STEPS: &[fn(&Connection) -> rusqlite::Result<()>] = &[|connection| {
    connection.execute_batch(
        "CREATE TABLE row (
            part INTEGER NOT NULL, id TEXT NOT NULL, json TEXT NOT NULL, digest BLOB NOT NULL,
            epoch INTEGER, seq INTEGER, day INTEGER,
            PRIMARY KEY (part, id)) WITHOUT ROWID;
         CREATE INDEX removal ON row (epoch, seq, id) WHERE epoch IS NOT NULL;
         CREATE TABLE part (part INTEGER PRIMARY KEY, digest BLOB NOT NULL, rows INTEGER NOT NULL);
         CREATE TABLE next (id TEXT PRIMARY KEY, json TEXT) WITHOUT ROWID;
         CREATE TABLE missing (id TEXT PRIMARY KEY, json TEXT NOT NULL, listed INTEGER NOT NULL, epoch INTEGER NOT NULL, seq INTEGER NOT NULL) WITHOUT ROWID;
         CREATE TABLE state (name TEXT PRIMARY KEY, json TEXT NOT NULL) WITHOUT ROWID;",
    )
}];

/// A list's number: in which main's turn it was signed (the relay's term), and the change it's after. Each is
/// higher than the one before, also a new main's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct At(pub u64, pub u64);

impl At {
    pub fn next(self, epoch: u64) -> Self {
        Self(epoch.max(self.0), self.1 + 1)
    }
}

/// What the main signs of its list: its number, its rows, and what they come to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    pub at: At,
    pub count: u64,
    /// SHA-256, in hex.
    pub digest: String,
}

/// A row: its text is the same on every computer (the caller's canonical JSON).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Row {
    pub id: String,
    pub json: String,
}

impl Row {
    /// What's left of a login the person removed, on this day (since 1970).
    pub fn removal(id: &str, at: At, day: u64) -> Self {
        Self { id: id.into(), json: format!(r#"{{"on":{day},"removed":[{},{}]}}"#, at.0, at.1) }
    }

    /// The same where an old main removed it as `made`, which the list only takes now, as `at`.
    pub fn late_removal(id: &str, made: At, at: At, day: u64) -> Self {
        if made >= at {
            return Self::removal(id, at, day);
        }
        Self { id: id.into(), json: format!(r#"{{"made":[{},{}],"on":{day},"removed":[{},{}]}}"#, made.0, made.1, at.0, at.1) }
    }

    /// The same with the moment it was removed (in milliseconds): two changes in the turn of one main
    /// are told apart by that where it was put back to an earlier day in between.
    pub fn timed(mut self, time: Option<u64>) -> Self {
        if let Some(time) = time {
            self.json.truncate(self.json.len() - 1);
            self.json += &format!(r#","time":{time}}}"#);
        }
        self
    }

    fn let_go(at: At) -> Self {
        Self { id: LET_GO.into(), json: format!(r#"{{"before":[{},{}]}}"#, at.0, at.1) }
    }
}

/// The number of the change that made the login of this row what it is, or removed it: of two rows
/// of one login the higher is the later, whenever the list took them.
pub fn made(json: &str) -> At {
    #[derive(Deserialize)]
    struct Made {
        made: Option<At>,
        removed: Option<At>,
        at: Option<At>,
    }
    serde_json::from_str::<Made>(json).ok().and_then(|row| row.made.or(row.removed).or(row.at)).unwrap_or_default()
}

/// When the list took the removal of the login of this row, and on which day. None: it wasn't.
pub fn removal(json: &str) -> Option<(At, u64)> {
    #[derive(Deserialize)]
    struct Removal {
        removed: At,
        #[serde(default)]
        on: u64,
    }
    json.contains(r#""removed":["#).then(|| serde_json::from_str::<Removal>(json).ok()).flatten().map(|row| (row.removed, row.on))
}

/// When the login of this row was removed, where that was kept.
pub fn removal_time(json: &str) -> Option<u64> {
    #[derive(Deserialize)]
    struct Removal {
        time: u64,
    }
    removal(json)?;
    serde_json::from_str::<Removal>(json).ok().map(|row| row.time)
}

/// What the list here once said and its main doesn't know of: its row as it was, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Missing {
    pub row: Row,
    pub why: Why,
    /// Whether the list it was in was the last one signed before that, as far as this computer or
    /// the main knows: nothing came after it that nobody has the rows of.
    pub last: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The list has no such login any more, and nobody removed it: it goes to the main again.
    Lost,
    /// The same, but so long ago that a removal may have been let go of: kept, and not used.
    Unknown,
    /// A change made after this number, where another main went on from.
    Since(At),
}

/// One of the last changes, as the signed head carries it along: the change itself where it's
/// small, else only the groups it touched (none said: any).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recent {
    pub at: At,
    pub after: At,
    pub change: Option<Change>,
    pub groups: Option<BTreeSet<u8>>,
}

/// The changes from the list at `here` to the one at `signed`, where all are among the last ones.
fn between(recent: &[Recent], here: At, signed: At) -> Option<Vec<&Recent>> {
    let (mut at, mut found) = (here, Vec::new());
    for next in recent {
        if at != signed && next.after == at {
            at = next.at;
            found.push(next);
        }
    }
    (at == signed).then_some(found)
}

/// What takes the list from `here` to `signed`, where the head carries all of it.
pub fn carried(recent: &[Recent], here: At, signed: At) -> Option<Change> {
    let mut all: BTreeMap<&str, Option<&str>> = BTreeMap::new();
    for change in between(recent, here, signed)?.into_iter().map(|recent| recent.change.as_ref()) {
        let change = change?;
        all.extend(change.rows.iter().map(|row| (row.id.as_str(), Some(row.json.as_str()))));
        all.extend(change.gone.iter().map(|id| (id.as_str(), None)));
    }
    let mut made = Change::default();
    for (id, json) in all {
        match json {
            Some(json) => made.rows.push(Row { id: id.into(), json: json.into() }),
            None => made.gone.push(id.into()),
        }
    }
    Some(made)
}

/// The groups whose rows changed from `here` to `signed`. None: it can't be told which.
pub fn changed_groups(recent: &[Recent], here: At, signed: At) -> Option<BTreeSet<u8>> {
    let mut all = BTreeSet::new();
    for recent in between(recent, here, signed)? {
        match (&recent.change, &recent.groups) {
            (Some(change), _) => all.extend(change.groups()),
            (None, Some(groups)) => all.extend(groups),
            (None, None) => return None,
        }
    }
    Some(all)
}

/// Rows put in or changed (a removal is one), and the IDs of those that are no longer kept.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Change {
    pub rows: Vec<Row>,
    pub gone: Vec<String>,
}

impl Change {
    pub fn groups(&self) -> BTreeSet<u8> {
        self.rows.iter().map(|row| &row.id).chain(&self.gone).map(|id| part_of(id)).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.gone.is_empty()
    }
}

/// Where the list here stands against the head its main signed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settled {
    /// It's that very list.
    Here,
    /// What was staged was that list, and is the list now.
    Took,
    /// Rows are missing: the last list its main signed that was whole is still the one here.
    Behind,
    /// That head is older than one already seen, and changes nothing.
    Older,
}

fn error_is_damage(error: &Error) -> bool {
    match error {
        Error::Sql(source) | Error::Open { source, .. } => sqlite::is_damaged(source),
        Error::ReadLease(error) => error.kind() == io::ErrorKind::InvalidData,
        _ => false,
    }
}

fn damaged(what: &str) -> Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("The Vault's list has an unreadable {what}.")).into()
}

pub use row_groups::group_of as part_of;

fn blob(bytes: Vec<u8>) -> Result<[u8; 32], Error> {
    bytes.try_into().map_err(|_| damaged("digest"))
}

pub fn file(home: &Path, setup: &str) -> std::path::PathBuf {
    home.join(FOLDER).join(format!("{}.db", hex(&Sha256::digest(setup)[..16])))
}

pub struct VaultList {
    connection: Connection,
}

impl VaultList {
    /// The list of this setup. (Another one's numbers say nothing about it.)
    pub fn open(home: &Path, setup: &str) -> Result<Self, Error> {
        let path = file(home, setup);
        if !path.try_exists()? {
            // (An empty file is a new database. SQLite gives the files beside it the same access.)
            crate::files::write_secret(&path, b"")?;
        }
        let connection = sqlite::open_wal(&path, BUSY, FAMILY, STEPS)?;
        connection.query_row("PRAGMA secure_delete=ON", [], |_| Ok(()))?;
        Ok(Self { connection })
    }

    /// The list, whole or known for what it is (`mend`), and whether some of it was lost. A file
    /// that can't be read any more is put aside: its rows are asked for as a new computer's are.
    pub fn open_mended(home: &Path, setup: &str) -> Result<(Self, bool), Error> {
        let mended = || Self::open(home, setup).and_then(|mut list| list.mend().map(|lost| (list, lost)));
        match mended() {
            Err(error) if error_is_damage(&error) => {
                let path = file(home, setup);
                std::fs::rename(&path, path.with_extension(ASIDE))?;
                sqlite::remove_derived(&path)?;
                mended().map(|(list, _)| (list, true))
            }
            opened => opened,
        }
    }

    /// Removes the lists of every other setup: this computer isn't in those any more.
    pub fn forget_others(home: &Path, setup: Option<&str>) -> io::Result<()> {
        let kept = setup.map(|setup| file(home, setup)).and_then(|path| Some(path.file_stem()?.to_owned()));
        let entries = match std::fs::read_dir(home.join(FOLDER)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            entries => entries?,
        };
        for entry in entries {
            let path = entry?.path();
            if path.file_stem() != kept.as_deref() {
                match std::fs::remove_file(&path) {
                    Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// The list here. None: this computer never had one.
    pub fn head(&self) -> Result<Option<Head>, Error> {
        state(&self.connection, "head")
    }

    /// The change that waits for its head to be signed.
    pub fn staged(&self) -> Result<Option<Head>, Error> {
        state(&self.connection, "next")
    }

    pub fn get(&self, id: &str) -> Result<Option<String>, Error> {
        Ok(self.connection.prepare_cached("SELECT json FROM row WHERE part = ?1 AND id = ?2")?
            .query_row(params![part_of(id), id], |row| row.get(0)).optional()?)
    }

    pub fn rows(&self) -> Result<Vec<Row>, Error> {
        let mut query = self.connection.prepare_cached("SELECT id, json FROM row")?;
        Ok(query.query_map([], |row| Ok(Row { id: row.get(0)?, json: row.get(1)? }))?.collect::<Result<_, _>>()?)
    }

    /// Each group's digest, as another computer compares them with its own.
    pub fn parts(&self) -> Result<Vec<[u8; 32]>, Error> {
        parts(&self.connection).map(|parts| parts.into_iter().map(|(digest, _)| digest).collect())
    }

    /// The rows of these groups.
    pub fn rows_in(&self, wanted: &BTreeSet<u8>) -> Result<Vec<Row>, Error> {
        let mut query = self.connection.prepare_cached("SELECT id, json FROM row WHERE part = ?1")?;
        let mut rows = Vec::new();
        for part in wanted {
            for row in query.query_map([part], |row| Ok(Row { id: row.get(0)?, json: row.get(1)? }))? {
                rows.push(row?);
            }
        }
        Ok(rows)
    }

    /// The change that makes these groups hold exactly `rows`. None: one is of another group.
    pub fn change_to(&self, whole: &BTreeSet<u8>, rows: Vec<Row>) -> Result<Option<Change>, Error> {
        let mut here: BTreeMap<String, String> = self.rows_in(whole)?.into_iter().map(|row| (row.id, row.json)).collect();
        let mut change = Change::default();
        for row in rows {
            if !whole.contains(&part_of(&row.id)) {
                return Ok(None);
            }
            if here.remove(&row.id).as_ref() != Some(&row.json) {
                change.rows.push(row);
            }
        }
        change.gone = here.into_keys().collect();
        Ok(Some(change))
    }

    /// Keeps a change to the list here, on top of one that's staged where `more` says so, and
    /// answers the head it comes to as number `at`. The list stays as it is until that's signed.
    pub fn stage(&mut self, change: &Change, at: At) -> Result<Head, Error> {
        let transaction = self.connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        transaction.execute("DELETE FROM next", [])?;
        {
            let mut put = transaction.prepare_cached("INSERT INTO next (id, json) VALUES (?1, ?2) ON CONFLICT (id) DO UPDATE SET json = excluded.json")?;
            for row in &change.rows {
                put.execute(params![row.id, row.json])?;
            }
            for id in &change.gone {
                put.execute(params![id, None::<String>])?;
            }
        }
        let head = head_after(&transaction, change, at)?;
        put_state(&transaction, "next", &head)?;
        crate::fence::check()?;
        transaction.commit()?;
        Ok(head)
    }

    /// The rows that are staged.
    pub fn staged_rows(&self) -> Result<Vec<Row>, Error> {
        let mut query = self.connection.prepare_cached("SELECT id, json FROM next WHERE json IS NOT NULL")?;
        Ok(query.query_map([], |row| Ok(Row { id: row.get(0)?, json: row.get(1)? }))?.collect::<Result<_, _>>()?)
    }

    /// Lets go of what's staged.
    pub fn unstage(&mut self) -> Result<(), Error> {
        let transaction = self.connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        transaction.execute_batch("DELETE FROM next; DELETE FROM state WHERE name = 'next'")?;
        crate::fence::check()?;
        Ok(transaction.commit()?)
    }

    /// The latest head the main signed that this computer has seen.
    pub fn signed(&self) -> Result<Option<Head>, Error> {
        state(&self.connection, "signed")
    }

    /// Goes by the head the main signed: takes what's staged where it comes to that, all of it in
    /// one write. What's staged for another head stays for that one, unless this one is past it.
    pub fn settle(&mut self, signed: &Head) -> Result<Settled, Error> {
        let seen = self.signed()?;
        if seen.as_ref().is_some_and(|seen| seen != signed && seen.at >= signed.at) {
            return Ok(Settled::Older);
        }
        let staged = self.staged()?;
        let here = self.head()?;
        if here.as_ref() == Some(signed) && seen.as_ref() == Some(signed) && staged.as_ref().is_none_or(|staged| staged.at > signed.at) {
            return Ok(Settled::Here);
        }
        let took = here.as_ref() != Some(signed) && staged.as_ref() == Some(signed);
        let transaction = self.connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some(seen) = seen.filter(|seen| seen.at.0 < signed.at.0 && here.as_ref() != Some(seen)) {
            // (An old main signed that, and its rows never came.)
            put_state(&transaction, "unseen", &seen.at)?;
        }
        put_state(&transaction, "signed", signed)?;
        if took {
            let made = apply(&transaction, signed.at)?;
            if (made.count, &made.digest) != (signed.count, &signed.digest) {
                // (Never so for a list that's as it was staged on: what's here isn't.)
                return Err(damaged("change"));
            }
            put_state(&transaction, "head", signed)?;
        }
        if took || staged.is_some_and(|staged| staged.at <= signed.at) {
            transaction.execute_batch("DELETE FROM next; DELETE FROM state WHERE name = 'next'")?;
        }
        crate::fence::check()?;
        transaction.commit()?;
        Ok(match took {
            true => Settled::Took,
            false if here.as_ref() == Some(signed) => Settled::Here,
            false => Settled::Behind,
        })
    }

    /// What the list here once said and its main doesn't know of.
    pub fn missing(&self) -> Result<Vec<Missing>, Error> {
        let let_go = self.let_go()?;
        let back = branches(&self.connection)?.into_iter().filter_map(|(_, _, back)| back).chain(state(&self.connection, "unseen")?).max();
        let mut query = self.connection.prepare_cached("SELECT id, json, listed, epoch, seq FROM missing")?;
        Ok(query.query_map([], |row| {
            let at = At(row.get(3)?, row.get(4)?);
            let why = match row.get(2)? {
                true => Why::Since(at),
                false if at < let_go => Why::Unknown,
                false => Why::Lost,
            };
            Ok(Missing { row: Row { id: row.get(0)?, json: row.get(1)? }, why, last: back.is_none_or(|back| back <= at) })
        })?.collect::<Result<_, _>>()?)
    }

    /// The main has decided about these.
    pub fn told(&mut self, ids: &[String]) -> Result<(), Error> {
        let transaction = self.connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for id in ids {
            transaction.prepare_cached("DELETE FROM missing WHERE id = ?1")?.execute([id])?;
        }
        crate::fence::check()?;
        Ok(transaction.commit()?)
    }

    /// The row a main adds to its change `at` where that doesn't simply follow the list here.
    pub fn branch(&self, at: At) -> Result<Option<Row>, Error> {
        let (Some(here), signed) = (self.head()?, self.signed()?) else { return Ok(None) };
        let follows = at == here.at.next(at.0);
        if follows && here.at.0 == at.0 && signed.as_ref().is_none_or(|signed| *signed == here) {
            return Ok(None);
        }
        let mut branches = branches(&self.connection)?;
        // (Past numbers it signed before and lost: where its list went another way isn't known, so
        // all of its turn counts as said since.)
        let from = if follows || here.at.0 != at.0 { here.at } else { At(here.at.0, 0) };
        branches.push((at, from, signed.filter(|signed| *signed != here).map(|signed| signed.at)));
        let from = branches.len().saturating_sub(BRANCHES_KEPT);
        let json = serde_json::json!({ "from": &branches[from..] }).to_string();
        Ok(Some(Row { id: BRANCHES.into(), json }))
    }

    /// The row a setup's first list has, of one that was elsewhere: where that's done twice, the
    /// other list went on from the same.
    pub fn first_branch(at: At) -> Row {
        let first: Branch = (at, At::default(), None);
        Row { id: BRANCHES.into(), json: serde_json::json!({ "from": [first] }).to_string() }
    }

    /// Whether a login that was added when the list was at `at` may be in it: not once it was
    /// removed, nor where that was so long ago that it can't be told.
    pub fn takes(&self, id: &str, at: At) -> Result<bool, Error> {
        Ok(at >= self.let_go()? && self.get(id)?.is_none_or(|json| removal(&json).is_none()))
    }

    fn let_go(&self) -> Result<At, Error> {
        let_go(&self.connection)
    }

    /// The removals the main lets go of with its next change, as that change.
    pub fn letting_go(&self, today: u64) -> Result<Change, Error> {
        let mut query = self.connection.prepare_cached("SELECT id, epoch, seq, day FROM row WHERE epoch IS NOT NULL ORDER BY epoch DESC, seq DESC, id LIMIT -1 OFFSET ?1")?;
        let old = query.query_map([REMOVALS], |row| Ok((row.get::<_, String>(0)?, At(row.get(1)?, row.get(2)?), row.get::<_, u64>(3)?)))?.collect::<Result<Vec<_>, _>>()?;
        let mut change = Change::default();
        let mut last = self.let_go()?;
        for (id, at, _) in old.into_iter().filter(|(_, _, day)| day + REMOVAL_DAYS < today) {
            last = last.max(at);
            change.gone.push(id);
        }
        if !change.gone.is_empty() {
            change.rows.push(Row::let_go(last));
        }
        Ok(change)
    }

    /// Whether every row and digest here is what the head says.
    pub fn whole(&self) -> Result<bool, Error> {
        let Some(head) = self.head()? else { return Ok(true) };
        let made = self.counted()?;
        Ok(made == parts(&self.connection)? && head_of(&made, head.at).digest == head.digest)
    }

    /// A list a disk lost some of is known for what it is, so that what's lost is asked for as
    /// any rows are that differ. Answers whether it was so.
    pub fn mend(&mut self) -> Result<bool, Error> {
        if self.whole()? {
            return Ok(false);
        }
        let Some(head) = self.head()? else { return Ok(false) };
        let made = self.counted()?;
        let transaction = self.connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let rows: Vec<(u8, String, String)> = transaction.prepare("SELECT part, id, json FROM row")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?.collect::<Result<_, _>>()?;
        for (part, id, json) in rows {
            transaction.prepare_cached("UPDATE row SET digest = ?3 WHERE part = ?1 AND id = ?2")?.execute(params![part, id, Sha256::digest(json).as_slice()])?;
        }
        for (part, (digest, rows)) in made.iter().enumerate() {
            transaction.execute("INSERT INTO part (part, digest, rows) VALUES (?1, ?2, ?3) ON CONFLICT (part) DO UPDATE SET digest = excluded.digest, rows = excluded.rows", params![part, digest.as_slice(), rows])?;
        }
        put_state(&transaction, "head", &head_of(&made, head.at))?;
        crate::fence::check()?;
        transaction.commit()?;
        Ok(true)
    }

    /// Each group's digest and rows, of the rows themselves.
    fn counted(&self) -> Result<Vec<Counted>, Error> {
        let mut groups = vec![Group::default(); GROUPS];
        let mut query = self.connection.prepare_cached("SELECT id, json FROM row ORDER BY part, id")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let (id, json) = (row.get_ref(0)?.as_str().map_err(|_| damaged("row"))?, row.get_ref(1)?.as_str().map_err(|_| damaged("row"))?);
            groups[usize::from(part_of(id))].row(id, &Sha256::digest(json).into());
        }
        Ok(groups.into_iter().map(Group::counted).collect())
    }
}

fn state<T: serde::de::DeserializeOwned>(connection: &Connection, name: &str) -> Result<Option<T>, Error> {
    connection.prepare_cached("SELECT json FROM state WHERE name = ?1")?
        .query_row([name], |row| row.get::<_, String>(0)).optional()?
        .map(|json| serde_json::from_str(&json).map_err(|_| damaged("record"))).transpose()
}

fn put_state(connection: &Connection, name: &str, value: &impl Serialize) -> Result<(), Error> {
    connection.prepare_cached("INSERT INTO state (name, json) VALUES (?1, ?2) ON CONFLICT (name) DO UPDATE SET json = excluded.json")?
        .execute(params![name, serde_json::to_string(value).map_err(io::Error::other)?])?;
    Ok(())
}

fn head_of(parts: &[Counted], at: At) -> Head {
    let (count, digest) = row_groups::all(DOMAIN, parts);
    Head { at, count, digest }
}

/// Each group's digest and rows; an empty one's where nothing is kept of it.
fn parts(connection: &Connection) -> Result<Vec<Counted>, Error> {
    let mut parts = row_groups::none();
    let mut query = connection.prepare_cached("SELECT part, digest, rows FROM part")?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        parts[usize::from(row.get::<_, u8>(0)?)] = (blob(row.get(1)?)?, row.get(2)?);
    }
    Ok(parts)
}

/// A number that didn't simply follow the one before, the list it went on from, and the number it
/// goes back from where that list wasn't the last one signed: nobody had its rows any more.
type Branch = (At, At, Option<At>);

fn let_go(connection: &Connection) -> Result<At, Error> {
    #[derive(Deserialize)]
    struct LetGo {
        before: At,
    }
    let row: Option<String> = connection.prepare_cached("SELECT json FROM row WHERE part = ?1 AND id = ?2")?.query_row(params![part_of(LET_GO), LET_GO], |row| row.get(0)).optional()?;
    row.map_or(Ok(At::default()), |json| serde_json::from_str::<LetGo>(&json).map(|row| row.before).map_err(|_| damaged("record")))
}

fn branches(connection: &Connection) -> Result<Vec<Branch>, Error> {
    #[derive(Deserialize)]
    struct Branches {
        from: Vec<Branch>,
    }
    let row: Option<String> = connection.prepare_cached("SELECT json FROM row WHERE part = ?1 AND id = ?2")?.query_row(params![part_of(BRANCHES), BRANCHES], |row| row.get(0)).optional()?;
    row.map_or(Ok(Vec::new()), |json| serde_json::from_str::<Branches>(&json).map(|row| row.from).map_err(|_| damaged("record")))
}

/// The head the list here comes to with this change, only read: putting the change in to see and
/// taking it out again would write each of its pages one more time.
fn head_after(connection: &Connection, change: &Change, at: At) -> Result<Head, Error> {
    let mut parts = parts(connection)?;
    let mut touched: BTreeMap<u8, BTreeMap<&str, Option<row_groups::Digest>>> = BTreeMap::new();
    let put = change.rows.iter().map(|row| (row.id.as_str(), Some(Sha256::digest(&row.json).into())));
    // (As they're kept in `next`: the last word on an ID counts.)
    for (id, row) in put.chain(change.gone.iter().map(|id| (id.as_str(), None))) {
        touched.entry(part_of(id)).or_default().insert(id, row);
    }
    let mut query = connection.prepare_cached("SELECT id, digest FROM row WHERE part = ?1")?;
    for (part, changed) in touched {
        let mut rows = query.query_map([part], |row| Ok((row.get::<_, String>(0)?, row.get(1)?)))?
            .map(|row| row.map_err(Error::from).and_then(|(id, digest)| Ok((id, blob(digest)?))))
            .collect::<Result<BTreeMap<_, _>, _>>()?;
        for (id, row) in changed {
            match row {
                Some(row) => rows.insert(id.to_owned(), row),
                None => rows.remove(id),
            };
        }
        let mut group = Group::default();
        rows.iter().for_each(|(id, row)| group.row(id, row));
        parts[usize::from(part)] = group.counted();
    }
    Ok(head_of(&parts, at))
}

/// Puts what's staged into the list, in the transaction it's called in.
fn apply(connection: &Connection, at: At) -> Result<Head, Error> {
    let was = state::<Head>(connection, "head")?.unwrap_or_else(|| head_of(&[], At::default())).at;
    let mut touched = BTreeSet::new();
    let mut other = Vec::new();
    let next: Vec<(String, Option<String>)> = connection.prepare_cached("SELECT id, json FROM next")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?.collect::<Result<_, _>>()?;
    {
        let mut put = connection.prepare_cached("INSERT INTO row (part, id, json, digest, epoch, seq, day) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT (part, id) DO UPDATE SET json = excluded.json, digest = excluded.digest, epoch = excluded.epoch, seq = excluded.seq, day = excluded.day")?;
        let mut old = connection.prepare_cached("SELECT json FROM row WHERE part = ?1 AND id = ?2")?;
        let mut take = connection.prepare_cached("DELETE FROM row WHERE part = ?1 AND id = ?2")?;
        let mut found = connection.prepare_cached("DELETE FROM missing WHERE id = ?1 AND NOT listed AND json = ?2")?;
        // (In the list again, but not as it was here: that may be the older of the two.)
        let mut other_found = connection.prepare_cached("UPDATE missing SET listed = 1, epoch = 0, seq = 0 WHERE id = ?1 AND NOT listed")?;
        for (id, json) in &next {
            let part = part_of(id);
            if let Some(old) = old.query_row(params![part, id], |row| row.get::<_, String>(0)).optional()?
                && Some(&old) != json.as_ref()
                && ![LET_GO, BRANCHES].contains(&id.as_str())
            {
                other.push((id, json.is_some(), old));
            }
            touched.insert(part);
            match json {
                Some(json) => {
                    let removed = removal(json);
                    put.execute(params![part, id, json, Sha256::digest(json).as_slice(), removed.map(|(at, _)| at.0), removed.map(|(at, _)| at.1), removed.map(|(_, day)| day)])?;
                    found.execute([id, json])?;
                    other_found.execute([id])?;
                }
                None => {
                    take.execute(params![part, id])?;
                }
            }
        }
    }
    // (Where another main went on from before the list here: what was said here since.)
    let since = branches(connection)?.into_iter().filter(|(new, from, _)| *from < was && was < *new).map(|(_, from, _)| from).min();
    let let_go = let_go(connection)?;
    let mut missing = connection.prepare_cached("INSERT OR REPLACE INTO missing (id, json, listed, epoch, seq) VALUES (?1, ?2, ?3, ?4, ?5)")?;
    let mut waits = connection.prepare_cached("SELECT json FROM missing WHERE id = ?1")?;
    for (id, listed, old) in other {
        // (A removal the main let go of is no news to it.)
        let at = if listed { since } else { removal(&old).is_none_or(|(at, _)| at > let_go).then_some(was) };
        if let Some(at) = at {
            // (What a main still hasn't heard from here isn't given up for something older.)
            let later = waits.query_row([id], |row| row.get::<_, String>(0)).optional()?.filter(|waits| made(waits) >= made(&old));
            let at = if listed && later.is_some() { At::default() } else { at };
            missing.execute(params![id, later.unwrap_or(old), listed, at.0, at.1])?;
        }
    }
    let mut query = connection.prepare_cached("SELECT id, digest FROM row WHERE part = ?1 ORDER BY id")?;
    let mut keep = connection.prepare_cached("INSERT INTO part (part, digest, rows) VALUES (?1, ?2, ?3) ON CONFLICT (part) DO UPDATE SET digest = excluded.digest, rows = excluded.rows")?;
    for part in touched {
        let mut group = Group::default();
        let mut rows = query.query([part])?;
        while let Some(row) = rows.next()? {
            group.row(row.get_ref(0)?.as_str().map_err(|_| damaged("row"))?, &blob(row.get(1)?)?);
        }
        let (digest, count) = group.counted();
        keep.execute(params![part, digest.as_slice(), count])?;
    }
    Ok(head_of(&parts(connection)?, at))
}

/// Whether `value` is a head this version reads.
pub fn head_in(value: &Value) -> Option<Head> {
    Head::deserialize(value).ok().filter(|head| head.digest.len() == 64 && head.digest.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(n: usize, name: &str) -> Row {
        Row { id: format!("v_{n:022}"), json: format!(r#"{{"id":"v_{n:022}","name":"{name} {n}"}}"#) }
    }

    fn put(rows: impl IntoIterator<Item = Row>) -> Change {
        Change { rows: rows.into_iter().collect(), gone: Vec::new() }
    }

    fn take(n: usize) -> Change {
        Change { rows: Vec::new(), gone: vec![row(n, "").id] }
    }

    fn at(seq: u64) -> At {
        At(1, seq)
    }

    /// The main signs this change, and the list here takes it.
    fn sign(list: &mut VaultList, change: &Change) -> At {
        let next = list.signed().unwrap().map_or(At::default(), |head| head.at).next(1);
        let head = list.stage(change, next).unwrap();
        assert_eq!(list.settle(&head).unwrap(), Settled::Took);
        next
    }

    fn removed(n: usize, at: At, day: u64) -> Change {
        Change { rows: vec![Row::removal(&row(n, "").id, at, day)], gone: Vec::new() }
    }

    fn lists<const N: usize>() -> (tempfile::TempDir, [VaultList; N]) {
        let folder = tempfile::tempdir().unwrap();
        let lists = std::array::from_fn(|n| VaultList::open(&folder.path().join(n.to_string()), "set_1").unwrap());
        (folder, lists)
    }

    fn sorted(list: &VaultList) -> Vec<Row> {
        let mut rows = list.rows().unwrap();
        rows.sort();
        rows
    }

    /// Staging says what the list comes to without writing any of its rows.
    #[test]
    fn staging_writes_the_change_and_not_the_list() {
        let (folder, [mut list]) = lists();
        sign(&mut list, &put((0..2_000).map(|n| row(n, &"Login ".repeat(60)))));
        let log = sqlite_log(&file(&folder.path().join("0"), "set_1"));
        let mut written = |list: &mut VaultList, change: &Change| {
            sqlite::empty_log(&list.connection).unwrap();
            let next = list.signed().unwrap().unwrap().at.next(1);
            let head = list.stage(change, next).unwrap();
            let bytes = std::fs::metadata(&log).unwrap().len();
            assert_eq!(list.settle(&head).unwrap(), Settled::Took);
            assert!(list.whole().unwrap());
            bytes
        };
        for change in [put([row(700, "Renamed")]), put([row(5_000, "New")]), take(9), removed(8, at(9), 1),
            Change { gone: vec![row(3, "").id, row(4_000, "").id], ..put([row(3, "Both"), row(4, "Garden")]) }] {
            let bytes = written(&mut list, &change);
            // (`next`, `state` and the first page, which has the file's size.)
            assert!(bytes <= 32 + 3 * 4_120, "{bytes} for {change:?}");
        }
    }

    fn sqlite_log(path: &Path) -> std::path::PathBuf {
        let mut name = path.as_os_str().to_owned();
        name.push("-wal");
        name.into()
    }

    #[test]
    fn a_change_counts_once_its_head_is_signed_and_not_before() {
        let (folder, [mut list]) = lists();
        let first = list.stage(&put([row(1, "Bank"), row(2, "Shop")]), at(1)).unwrap();
        assert!(list.head().unwrap().is_none() && list.rows().unwrap().is_empty());
        // (Stopped here: it's still staged.)
        drop(list);
        let mut list = VaultList::open(&folder.path().join("0"), "set_1").unwrap();
        assert_eq!(list.settle(&first).unwrap(), Settled::Took);
        assert_eq!((list.head().unwrap(), list.rows().unwrap().len()), (Some(first.clone()), 2));
        assert_eq!(list.settle(&first).unwrap(), Settled::Here);

        // One that was never signed leaves the list as it was.
        list.stage(&take(1), at(2)).unwrap();
        assert_eq!(list.settle(&first).unwrap(), Settled::Here);
        let changed = list.stage(&put([row(2, "Garden")]), at(2)).unwrap();
        list.stage(&Change { gone: take(1).gone, ..put([row(2, "Garden")]) }, at(3)).unwrap();
        assert_eq!(list.settle(&changed).unwrap(), Settled::Behind, "what's staged is further on");
        assert_eq!(sorted(&list), [row(1, "Bank"), row(2, "Shop")]);
        let both = list.staged().unwrap().unwrap();
        assert_eq!(list.settle(&both).unwrap(), Settled::Took);
        assert_eq!(sorted(&list), [row(2, "Garden")]);
        assert!(list.whole().unwrap());
    }

    #[test]
    fn the_same_rows_come_to_the_same_head_however_they_got_there_and_no_others_do() {
        let (_folder, [mut one, mut other]) = lists();
        let head = one.stage(&put((0..500).map(|n| row(n, "Shop"))), at(7)).unwrap();
        one.settle(&head).unwrap();
        for n in (0..510).rev() {
            sign(&mut other, &put([row(n, if n % 3 == 0 { "Old" } else { "Shop" })]));
        }
        let last = Change { rows: (0..500).step_by(3).map(|n| row(n, "Shop")).collect(), gone: (500..510).map(|n| row(n, "").id).collect() };
        let made = other.stage(&last, at(600)).unwrap();
        assert_eq!((made.count, &made.digest), (head.count, &head.digest));
        for lie in [put([row(3, "Shop!")]), put([row(501, "Shop")]), take(3), Change { rows: vec![Row { id: row(4, "").id, json: row(3, "Shop").json }], gone: Vec::new() }] {
            assert_ne!(one.stage(&lie, at(7)).unwrap().digest, head.digest);
            assert_eq!(one.settle(&head).unwrap(), Settled::Here);
        }
    }

    #[test]
    fn what_differs_is_found_by_group_and_only_that_is_taken() {
        let (_folder, [mut main, mut desk]) = lists();
        let rows = (0..5_000).map(|n| row(n, "Shop"));
        for list in [&mut main, &mut desk] {
            let head = list.stage(&put(rows.clone()), at(1)).unwrap();
            list.settle(&head).unwrap();
        }
        let change = Change { rows: vec![row(10, "Garden"), row(6_000, "New")], gone: vec![row(11, "").id] };
        let signed = main.stage(&change, at(2)).unwrap();
        main.settle(&signed).unwrap();
        assert_eq!(desk.settle(&signed).unwrap(), Settled::Behind);
        let theirs = main.parts().unwrap();
        let differ: BTreeSet<u8> = desk.parts().unwrap().iter().zip(&theirs).enumerate().filter(|(_, (a, b))| a != b).map(|(n, _)| n as u8).collect();
        assert!(!differ.is_empty() && differ.len() <= 3);
        let sent = main.rows_in(&differ).unwrap();
        assert!(sent.len() < 150, "{}", sent.len());
        // A member that lies about one of them, or leaves one out, changes nothing here.
        for lie in [sent[1..].to_vec(), sent.iter().cloned().map(|mut row| { row.json.push(' '); row }).collect()] {
            let lie = desk.change_to(&differ, lie).unwrap().unwrap();
            desk.stage(&lie, at(2)).unwrap();
            assert_eq!(desk.settle(&signed).unwrap(), Settled::Behind);
        }
        let mended = desk.change_to(&differ, sent).unwrap().unwrap();
        assert_eq!(mended.rows.len() + mended.gone.len(), 3);
        desk.stage(&mended, at(2)).unwrap();
        assert_eq!(desk.settle(&signed).unwrap(), Settled::Took);
        assert_eq!(sorted(&main), sorted(&desk));
        assert_eq!(desk.change_to(&BTreeSet::new(), vec![row(1, "Shop")]).unwrap(), None, "a row of a group nobody asked for");
    }

    #[test]
    fn only_a_removal_says_a_login_was_removed_and_one_whose_row_is_lost_is_missing() {
        let (_folder, [mut list]) = lists();
        let first = sign(&mut list, &put([row(1, "Bank"), row(2, "Shop"), row(3, "Mail")]));
        sign(&mut list, &removed(1, at(2), 20_000));
        assert_eq!(removal(&list.get(&row(1, "").id).unwrap().unwrap()), Some((at(2), 20_000)));
        assert!(list.missing().unwrap().is_empty());
        assert!(!list.takes(&row(1, "").id, first).unwrap() && list.takes(&row(9, "").id, first).unwrap());

        // Its main goes back to a list without the second.
        let back = list.stage(&take(2), at(4)).unwrap();
        assert_eq!(list.settle(&back).unwrap(), Settled::Took);
        assert_eq!(list.missing().unwrap(), [Missing { row: row(2, "Shop"), why: Why::Lost, last: true }]);
        assert!(list.takes(&row(2, "").id, at(2)).unwrap());
        let missing = list.missing().unwrap();
        sign(&mut list, &put([row(2, "Shop by another")]));
        assert_eq!(list.missing().unwrap(), [Missing { why: Why::Since(At::default()), ..missing[0].clone() }]);
        list.told(&[row(2, "").id]).unwrap();
        let back = list.signed().unwrap().unwrap().at.next(1);
        let back = list.stage(&take(2), back).unwrap();
        list.settle(&back).unwrap();
        sign(&mut list, &put([row(2, "Shop by another")]));
        assert!(list.missing().unwrap().is_empty(), "as it was");
    }

    #[test]
    fn a_login_removed_while_a_computer_was_away_for_too_long_is_kept_and_not_known() {
        let (_folder, [mut list, mut away]) = lists();
        let first = put((0..1_500).map(|n| row(n, "Shop")));
        sign(&mut list, &first);
        sign(&mut away, &first);
        let all = Change { rows: (0..1_400).map(|n| Row::removal(&row(n, "").id, at(2), 20_000)).collect(), gone: Vec::new() };
        sign(&mut list, &all);
        // (An import taken back at once: every computer has its 90 days to hear of it.)
        assert_eq!(list.letting_go(20_090).unwrap(), Change::default());
        let old = list.letting_go(20_091).unwrap();
        assert_eq!((old.gone.len(), old.rows.len()), (400, 1));
        sign(&mut list, &old);
        assert_eq!(list.letting_go(30_000).unwrap(), Change::default());
        assert!(list.missing().unwrap().is_empty());
        assert!(!list.takes(&old.gone[0], at(1)).unwrap() && list.takes(&old.gone[0], at(2)).unwrap());

        let whole = (0..=255).collect();
        let change = away.change_to(&whole, list.rows().unwrap()).unwrap().unwrap();
        let signed = list.signed().unwrap().unwrap();
        assert_eq!(away.stage(&change, signed.at).unwrap(), signed);
        assert_eq!(away.settle(&signed).unwrap(), Settled::Took);
        let missing = away.missing().unwrap();
        assert_eq!(missing.len(), 400);
        assert!(missing.iter().all(|missing| missing.why == Why::Unknown));
    }

    #[test]
    fn an_older_head_changes_nothing_and_a_new_mains_is_newer() {
        let (_folder, [mut list]) = lists();
        sign(&mut list, &put([row(1, "Bank")]));
        let first = list.head().unwrap().unwrap();
        sign(&mut list, &put([row(2, "Shop")]));
        let second = list.head().unwrap().unwrap();
        assert_eq!(list.settle(&first).unwrap(), Settled::Older);
        assert_eq!(list.settle(&Head { digest: "0".repeat(64), ..second.clone() }).unwrap(), Settled::Older, "another list of the same number");
        assert_eq!((list.head().unwrap(), list.signed().unwrap()), (Some(second.clone()), Some(second.clone())));

        // One nobody has the rows of, and the new main's that goes back from it.
        let lost = Head { at: at(3), digest: "1".repeat(64), ..second.clone() };
        assert_eq!(list.settle(&lost).unwrap(), Settled::Behind);
        assert_eq!(list.head().unwrap(), Some(second));
        let next = lost.at.next(2);
        let branch = list.branch(next).unwrap().unwrap();
        assert_eq!(branch.json, r#"{"from":[[[2,4],[1,2],[1,3]]]}"#, "from the third, back to the second");
        let back = list.stage(&put([branch]), next).unwrap();
        assert_eq!(back.at, At(2, 4));
        assert_eq!(list.settle(&back).unwrap(), Settled::Took);
        // The old main comes back, with more changes of its own.
        assert_eq!(list.settle(&Head { at: at(900), ..lost }).unwrap(), Settled::Older);
        assert_eq!(list.head().unwrap(), Some(back));
    }

    #[test]
    fn what_an_old_main_said_that_the_new_one_never_got_is_found_when_it_comes_back() {
        let (_folder, [mut old, mut new]) = lists();
        let first = put([row(1, "Bank"), row(2, "Shop"), row(3, "Mail"), row(4, "Garden")]);
        for list in [&mut old, &mut new] {
            sign(list, &first);
        }
        // The old one alone: a removal, a change and an add.
        sign(&mut old, &removed(1, at(2), 20_000));
        sign(&mut old, &put([row(2, "Shop by the old one"), row(5, "Added there")]));
        // The new one goes on from the first, and changes another.
        let next = At(1, 1).next(2);
        let mut change = put([row(3, "Mail by the new one")]);
        change.rows.extend(new.branch(next).unwrap());
        let head = new.stage(&change, next).unwrap();
        new.settle(&head).unwrap();
        assert_eq!(new.branch(next.next(2)).unwrap(), None);
        sign(&mut new, &put([row(6, "Later")]));
        let signed = new.head().unwrap().unwrap();
        assert!(signed.at < At(2, 9) && signed.at > old.head().unwrap().unwrap().at);

        let whole = old.change_to(&(0..=255).collect(), new.rows().unwrap()).unwrap().unwrap();
        old.settle(&signed).unwrap();
        old.stage(&whole, signed.at).unwrap();
        assert_eq!(old.settle(&signed).unwrap(), Settled::Took);
        let mut missing = old.missing().unwrap();
        missing.sort_by(|a, b| a.row.cmp(&b.row));
        assert_eq!(missing, [
            Missing { row: Row::removal(&row(1, "").id, at(2), 20_000), why: Why::Since(at(1)), last: true },
            Missing { row: row(2, "Shop by the old one"), why: Why::Since(at(1)), last: true },
            // (The new one's change of it stays: that's for the main to say.)
            Missing { row: row(3, "Mail"), why: Why::Since(at(1)), last: true },
            Missing { row: row(5, "Added there"), why: Why::Lost, last: true },
        ]);
        old.told(&[row(3, "").id, row(2, "").id]).unwrap();
        assert_eq!(old.missing().unwrap().len(), 2);
        assert!(new.missing().unwrap().is_empty());
    }

    #[test]
    fn a_removal_the_new_main_never_heard_of_is_found_and_so_is_a_signature_nobody_kept() {
        let (_folder, [mut old, mut desk]) = lists();
        let first = put([row(1, "Bank")]);
        for list in [&mut old, &mut desk] {
            sign(list, &first);
            sign(list, &put([row(2, "Shop")]));
        }
        sign(&mut old, &removed(2, at(3), 20_000));
        assert_eq!(desk.settle(&old.head().unwrap().unwrap()).unwrap(), Settled::Behind);
        // Another main never had the second at all, nor heard of what came after.
        let next = At(1, 1).next(2);
        for (list, why) in [(&mut old, true), (&mut desk, false)] {
            let mut change = take(2);
            change.rows.push(Row { id: BRANCHES.into(), json: r#"{"from":[[[2,2],[1,1],null]]}"#.into() });
            let head = list.stage(&change, next).unwrap();
            assert_eq!(list.settle(&head).unwrap(), Settled::Took);
            let missing = list.missing().unwrap();
            assert_eq!((missing.len(), missing[0].why, missing[0].last), (1, Why::Lost, why));
            assert_eq!(removal(&missing[0].row.json).is_some(), why);
        }
    }

    #[test]
    fn what_a_main_never_heard_waits_on_when_that_one_goes_too() {
        let (_folder, [mut list, _]) = lists();
        let shop = |made: At, name: &str| Row { id: row(2, "").id, json: format!(r#"{{"at":[{},{}],"name":"{name}"}}"#, made.0, made.1) };
        sign(&mut list, &put([row(1, "Bank")]));
        sign(&mut list, &put([shop(At(1, 6), "Newer")]));
        let lose = |list: &mut VaultList| {
            let next = list.signed().unwrap().unwrap().at.next(1);
            let head = list.stage(&take(2), next).unwrap();
            assert_eq!(list.settle(&head).unwrap(), Settled::Took);
        };
        lose(&mut list);
        // Another computer brings the older one to the next main, which goes away before it hears.
        sign(&mut list, &put([shop(At(1, 5), "Older")]));
        lose(&mut list);
        assert_eq!(list.missing().unwrap()[0].row, shop(At(1, 6), "Newer"));
        // (Who may use it changed, not the login itself: what waits stays then, too.)
        sign(&mut list, &put([shop(At(1, 6), "Wider")]));
        lose(&mut list);
        assert_eq!(list.missing().unwrap()[0].row, shop(At(1, 6), "Newer"));
        sign(&mut list, &put([shop(At(9, 1), "Newest")]));
        lose(&mut list);
        assert_eq!(list.missing().unwrap()[0].row, shop(At(9, 1), "Newest"));
    }

    #[test]
    fn a_late_removal_is_let_go_of_by_when_the_list_took_it() {
        let (_folder, [mut list, _]) = lists();
        sign(&mut list, &put([row(1, "Bank"), row(2, "Shop")]));
        let late = Row::late_removal(&row(1, "").id, At(0, 6), At(3, 4), 20_000);
        assert_eq!((removal(&late.json), made(&late.json)), (Some((At(3, 4), 20_000)), At(0, 6)));
        let timed = late.clone().timed(Some(5));
        assert_eq!((removal(&timed.json), made(&timed.json), removal_time(&timed.json)), (removal(&late.json), made(&late.json), Some(5)));
        assert_eq!((removal_time(&late.json), late.clone().timed(None)), (None, late.clone()));
        sign(&mut list, &Change { rows: vec![late, Row::let_go(At(3, 50))], gone: Vec::new() });
        let all = Change { rows: (10..10 + REMOVALS as usize).map(|n| Row::removal(&row(n, "").id, At(4, 1), 20_000)).collect(), gone: Vec::new() };
        sign(&mut list, &all);
        let change = list.letting_go(20_000 + REMOVAL_DAYS + 1).unwrap();
        assert_eq!((change.gone, change.rows), (vec![row(1, "").id], vec![Row::let_go(At(3, 50))]), "never less than it was");
    }

    #[test]
    fn small_changes_come_with_the_head_and_a_large_one_says_which_groups_it_touched() {
        let recent = |seq, change: Option<Change>, groups: Option<&[u8]>| Recent { at: at(seq), after: at(seq - 1), change, groups: groups.map(|groups| groups.iter().copied().collect()) };
        let all = [
            recent(2, Some(put([row(1, "Bank"), row(2, "Shop")])), None),
            recent(3, Some(Change { rows: vec![row(2, "Garden")], gone: vec![row(1, "").id] }), None),
            recent(4, None, Some(&[7, 9])),
        ];
        assert_eq!(carried(&all, at(1), at(3)), Some(Change { rows: vec![row(2, "Garden")], gone: vec![row(1, "").id] }));
        assert_eq!(carried(&all, at(2), at(4)), None, "one of them is too large to come along");
        assert_eq!(carried(&all, At(1, 0), at(3)), None, "the first it lacks is no longer there");
        assert_eq!(changed_groups(&all, at(3), at(4)), Some([7, 9].into()));
        assert_eq!(changed_groups(&all, at(2), at(4)).unwrap().len(), 4);
        assert_eq!(changed_groups(&all, At(1, 0), at(4)), None);
        assert_eq!(changed_groups(&[recent(4, None, None)], at(3), at(4)), None);
    }

    #[test]
    fn a_damaged_row_is_found() {
        let (_folder, [mut list]) = lists();
        let head = list.stage(&put((0..100).map(|n| row(n, "Shop"))), at(1)).unwrap();
        list.settle(&head).unwrap();
        assert!(list.whole().unwrap());
        list.connection.execute("UPDATE row SET json = '{}' WHERE id = ?1", [row(5, "").id]).unwrap();
        assert!(!list.whole().unwrap());
        // What's lost is found as what differs, and taken again.
        assert!(list.mend().unwrap() && !list.mend().unwrap() && list.whole().unwrap());
        assert_eq!(list.settle(&head).unwrap(), Settled::Behind);
        let part = BTreeSet::from([part_of(&row(5, "").id)]);
        let theirs = (0..100).map(|n| row(n, "Shop")).filter(|row| part.contains(&part_of(&row.id))).collect();
        let change = list.change_to(&part, theirs).unwrap().unwrap();
        assert_eq!(change.rows, [row(5, "Shop")]);
        list.stage(&change, head.at).unwrap();
        assert_eq!(list.settle(&head).unwrap(), Settled::Took);
    }

    #[test]
    fn a_file_that_cant_be_read_is_put_aside_and_only_the_box_reads_the_new_one() {
        for garbage in [&b"not a database at all, and long enough to be read as one"[..], b""] {
            let folder = tempfile::tempdir().unwrap();
            let home = folder.path();
            let mut list = VaultList::open(home, "set_1").unwrap();
            let head = list.stage(&put([row(1, "Bank")]), at(1)).unwrap();
            list.settle(&head).unwrap();
            drop(list);
            let path = file(home, "set_1");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _open = VaultList::open(home, "set_1").unwrap();
                for entry in std::fs::read_dir(home.join(FOLDER)).unwrap().flatten() {
                    assert_eq!(entry.metadata().unwrap().permissions().mode() & 0o777, 0o600, "{:?}", entry.path());
                }
            }
            if garbage.is_empty() {
                // (Of another kind: its pages are there and make no sense.)
                let mut bytes = std::fs::read(&path).unwrap();
                bytes[4096..].fill(7);
                std::fs::write(&path, bytes).unwrap();
            } else {
                std::fs::write(&path, garbage).unwrap();
            }
            let (list, lost) = VaultList::open_mended(home, "set_1").unwrap();
            assert!(lost && list.head().unwrap().is_none() && list.rows().unwrap().is_empty());
            assert!(path.with_extension(ASIDE).exists());
            drop(list);
            assert!(!VaultList::open_mended(home, "set_1").unwrap().1, "once");

            // In another setup nothing of it is left.
            drop(VaultList::open(home, "set_2").unwrap());
            VaultList::forget_others(home, Some("set_2")).unwrap();
            let left: Vec<_> = std::fs::read_dir(home.join(FOLDER)).unwrap().flatten().map(|entry| entry.path()).collect();
            assert!(!left.is_empty() && left.iter().all(|path| path.file_stem() == file(home, "set_2").file_stem()), "{left:?}");
            VaultList::forget_others(home, None).unwrap();
            assert_eq!(std::fs::read_dir(home.join(FOLDER)).unwrap().count(), 0);
        }
    }

    /// What one change, a start and a whole list take at 50,000 logins: `--ignored --nocapture`.
    #[test]
    #[ignore = "a measurement"]
    fn fifty_thousand_logins() {
        let (folder, [mut list]) = lists();
        let long = "y".repeat(380);
        let timed = |what: &str, run: &mut dyn FnMut()| {
            let from = std::time::Instant::now();
            run();
            println!("{what}: {:.1} ms", from.elapsed().as_secs_f64() * 1000.0);
        };
        timed("50,000 in one change", &mut || {
            let head = list.stage(&put((0..50_000).map(|n| row(n, &long))), at(1)).unwrap();
            list.settle(&head).unwrap();
        });
        for n in 0..3 {
            timed("one change", &mut || {
                sign(&mut list, &put([row(n, "Garden")]));
            });
        }
        timed("checking all of it, as at a start", &mut || assert!(list.whole().unwrap()));
        timed("reading all of it", &mut || assert_eq!(list.rows().unwrap().len(), 50_000));
        println!("on disk: {} bytes", std::fs::metadata(file(&folder.path().join("0"), "set_1")).unwrap().len());
    }
}
