//! COMPAT(2027-03-11): Kuvo's own OpenCode database from before the move (`migration`), and the
//! two copies the move made of it, go once nothing can need them: the move is complete, this
//! release can't be gone back from, no old program is left running, and everything in them was
//! found in today's database. What isn't there stays, in one small private database (`KEPT`).
//! Today's database belongs to the person's own OpenCode: it's only ever read here.
//! Goes when no supported upgrade comes from a release that kept a database of its own.
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use kuvo_store::{files, sqlite};
use rusqlite::{Connection, OptionalExtension, params_from_iter, types::Value};
use sha2::{Digest, Sha256};

use super::migration::{Journal, MARKER, SNAPSHOT, WORKING, legacy_records_quiet, remove_if_empty, same_file};
use crate::mcp_oauth::McpSignIns;

/// What today's database lacks: sign-ins the move left behind, saved permissions, conversations
/// that differ. The tables are OpenCode's own, as they were. Nothing reads it: it's there to be
/// found. (A second one if this was cut short after it was written.)
const KEPT: &str = "data/opencode-migration/kept";
/// The same while it's written. (One a crash left goes as the next is begun.)
const DRAFT: &str = "data/opencode-migration/keeping.db";
const KEPT_VERSION: i64 = 1;
/// How long after the move nothing goes yet: what it wrote to OpenCode's own database is surely on
/// the disk by then.
const SETTLED: Duration = Duration::from_secs(24 * 60 * 60);
const BUSY: Duration = Duration::from_secs(5);

/// What OpenCode makes or fetches again by itself (`kv`: the list of models, each server's tools), what Kuvo wrote there for it (its instructions), and what
/// only a running program needs.
const MADE_AGAIN: &[&str] = &[
    "migration", "project_directory", "workspace", "worktree", "event", "event_sequence",
    "instruction_blob", "instruction_entry", "instruction_state", "job", "kv",
];

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    /// Nothing is left to clear.
    Done,
    /// Not now: the move or the update isn't settled, or an old program may still use them.
    Later,
}

/// Clears the old databases if their time has come.
pub(super) fn retire(home: &Path) -> io::Result<Outcome> {
    let Some(journal) = Journal::read(home)? else { return Ok(Outcome::Later) };
    let old = old_files(home, &journal)?;
    // (The first is the one the others were made from.)
    let Some(source) = old.first() else { return Ok(Outcome::Done) };
    let moved = fs::metadata(home.join(MARKER))?.modified()?;
    if !journal.complete
        || SystemTime::now().duration_since(moved).unwrap_or_default() < SETTLED
        || kuvo_store::kuvo_updates::on_trial(home)
        || !legacy_records_quiet(home)?
        || kuvo_os::process::program_running_in(&home.join("engine"))
    {
        return Ok(Outcome::Later);
    }
    for file in &old {
        if !alone(file)? {
            return Ok(Outcome::Later);
        }
    }
    let before = kuvo_os::files::file_stamp(source)?;
    let bytes: u64 = old.iter().filter_map(|file| Some(fs::metadata(file).ok()?.len())).sum();

    // (The move's own program may have renewed one in its copy.)
    let mcp = McpSignIns::for_home(home);
    for file in &old {
        mcp.take_from(file)?;
    }
    let kept = keep_the_rest(home, &journal, &old)?;

    if kuvo_os::files::file_stamp(source)? != before {
        return Ok(Outcome::Later);
    }
    // (The source last: until it's gone, all of this can be done again.)
    for file in old.iter().rev() {
        if kuvo_store::kuvo_updates::on_trial(home) {
            return Ok(Outcome::Later);
        }
        remove_database(file)?;
    }
    let folder = home.join(SNAPSHOT);
    let folder = folder.parent().expect("its folder");
    if folder.try_exists()? {
        remove_if_empty(folder)?;
    }
    eprintln!("Cleared Kuvo's old copies of OpenCode's history ({} MB): all of it is in OpenCode's own database{kept}.", bytes >> 20);
    Ok(Outcome::Done)
}

fn remove_database(file: &Path) -> io::Result<()> {
    for suffix in ["-wal", "-shm", "-journal", ""] {
        let mut path = file.to_owned().into_os_string();
        path.push(suffix);
        files::remove_file_synced(Path::new(&path))?;
    }
    Ok(())
}

/// The old databases there are, the original first. Only plain files of Kuvo's own, in Kuvo's
/// folder as it really is on the disk, and never the database OpenCode uses today.
fn old_files(home: &Path, journal: &Journal) -> io::Result<Vec<PathBuf>> {
    let own = home.canonicalize()?;
    let mut found = Vec::new();
    for file in [journal.source.clone(), home.join(SNAPSHOT), home.join(WORKING)] {
        match fs::symlink_metadata(&file) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
            Ok(meta) if !meta.is_file() => continue,
            Ok(_) => {}
        }
        if file.canonicalize()?.starts_with(&own) && !same_file(&file, &journal.database) {
            found.push(file);
        }
    }
    Ok(found)
}

/// Whether no other program has this database open. One in WAL mode leaves it only for its last
/// connection, which takes its log in as well.
fn alone(file: &Path) -> io::Result<bool> {
    let db = Connection::open_with_flags(
        file,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(io::Error::other)?;
    match db.query_row("PRAGMA journal_mode=DELETE", [], |row| row.get::<_, String>(0)) {
        Ok(mode) => Ok(mode.eq_ignore_ascii_case("delete")),
        Err(error) if matches!(error.sqlite_error_code(), Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)) => Ok(false),
        Err(error) => Err(io::Error::other(error)),
    }
}

/// A row of a table, in the order of its columns.
type Row = Vec<Value>;

struct Table {
    name: String,
    columns: Vec<String>,
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn tables(db: &Connection) -> rusqlite::Result<Vec<Table>> {
    let names = db
        .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite~_%' ESCAPE '~' ORDER BY name")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    names
        .into_iter()
        .map(|name| Ok(Table { columns: columns(db, &name)?, name }))
        .collect()
}

fn sessions(db: &Connection) -> io::Result<BTreeSet<String>> {
    db.prepare("SELECT id FROM session_v2")
        .and_then(|mut query| query.query_map([], |row| row.get(0))?.collect())
        .map_err(io::Error::other)
}

fn columns(db: &Connection, table: &str) -> rusqlite::Result<Vec<String>> {
    db.prepare("SELECT name FROM pragma_table_info(?1) ORDER BY cid")?.query_map([table], |row| row.get(0))?.collect()
}

impl Table {
    fn has(&self, column: &str) -> bool {
        self.columns.iter().any(|name| name == column)
    }

    fn value<'a>(&self, row: &'a Row, column: &str) -> Option<&'a Value> {
        row.get(self.columns.iter().position(|name| name == column)?)
    }

    fn text<'a>(&self, row: &'a Row, column: &str) -> Option<&'a str> {
        match self.value(row, column)? {
            Value::Text(text) => Some(text),
            _ => None,
        }
    }

    fn number(&self, row: &Row, column: &str) -> Option<i64> {
        match self.value(row, column)? {
            Value::Integer(number) => Some(*number),
            _ => None,
        }
    }

    /// Each of its rows, or those where `column` is `value`.
    fn each(&self, db: &Connection, only: Option<(&str, &str)>, mut row: impl FnMut(Row) -> io::Result<()>) -> io::Result<()> {
        let list = self.columns.iter().map(|name| quoted(name)).collect::<Vec<_>>().join(",");
        let only_where = only.map(|(column, _)| format!(" WHERE {}=?1", quoted(column))).unwrap_or_default();
        let mut query = db.prepare(&format!("SELECT {list} FROM {}{only_where}", quoted(&self.name))).map_err(io::Error::other)?;
        let mut rows = query.query(params_from_iter(only.map(|(_, value)| value))).map_err(io::Error::other)?;
        while let Some(found) = rows.next().map_err(io::Error::other)? {
            row((0..self.columns.len()).map(|at| found.get(at)).collect::<rusqlite::Result<_>>().map_err(io::Error::other)?)?;
        }
        Ok(())
    }

    /// Whether `db` has this row too, whatever ID or number it has there and when it was written.
    fn in_other(&self, db: &Connection, row: &Row) -> io::Result<bool> {
        let there = columns(db, &self.name).map_err(io::Error::other)?;
        if there.is_empty() {
            return Ok(false);
        }
        let mut compared = Vec::new();
        for (name, value) in self.columns.iter().zip(row) {
            if ["id", "seq", "enqueued_seq"].contains(&name.as_str()) || name.starts_with("time_") {
                continue;
            }
            if !there.contains(name) {
                return Ok(false);
            }
            compared.push((format!("{} IS ?{}", quoted(name), compared.len() + 1), value));
        }
        let rule = compared.iter().map(|(rule, _)| rule.as_str()).collect::<Vec<_>>().join(" AND ");
        db.prepare_cached(&format!("SELECT EXISTS(SELECT 1 FROM {} WHERE {rule})", quoted(&self.name)))
            .and_then(|mut query| query.query_row(params_from_iter(compared.iter().map(|(_, value)| *value)), |row| row.get(0)))
            .map_err(io::Error::other)
    }
}

/// Whether today's database has every message of this conversation, in the same order and with the
/// same content, and whatever else the old one keeps for it. What came later there is fine.
fn has_conversation(old: &Connection, new: &Connection, kinds: &[Table], id: &str) -> io::Result<bool> {
    let there: bool = new
        .query_row("SELECT EXISTS(SELECT 1 FROM session_v2 WHERE id=?1)", [id], |row| row.get(0))
        .map_err(io::Error::other)?;
    if !there {
        return Ok(false);
    }
    let mut mine = old.prepare_cached("SELECT id, type, data FROM session_message WHERE session_id=?1 ORDER BY seq").map_err(io::Error::other)?;
    let mut theirs = new.prepare_cached("SELECT type, data, seq FROM session_message WHERE id=?1 AND session_id=?2").map_err(io::Error::other)?;
    let mut rows = mine.query([id]).map_err(io::Error::other)?;
    let mut last = None;
    while let Some(row) = rows.next().map_err(io::Error::other)? {
        let read = |at| row.get::<_, String>(at).map_err(io::Error::other);
        let (message, kind, data) = (read(0)?, read(1)?, read(2)?);
        let found = theirs
            .query_row([&message, id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?)))
            .optional()
            .map_err(io::Error::other)?;
        let Some((their_kind, their_data, at)) = found else { return Ok(false) };
        if their_kind != kind || last.is_some_and(|last| at <= last) || !same_words(&data, &their_data) {
            return Ok(false);
        }
        last = Some(at);
    }
    for table in kinds.iter().filter(|table| table.name != "session_message" && table.has("session_id")) {
        let mut all = true;
        table.each(old, Some(("session_id", id)), |row| {
            all = all && table.in_other(new, &row)?;
            Ok(())
        })?;
        if !all {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether the conversation's own row says something that's not set in today's database any more.
/// (Its title and the like can have changed since.)
fn row_lost_something(old: &Connection, new: &Connection, id: &str) -> io::Result<bool> {
    let row = |db| -> io::Result<Option<(Table, Row)>> {
        let table = Table { name: "session_v2".into(), columns: columns(db, "session_v2").map_err(io::Error::other)? };
        let mut found = None;
        table.each(db, Some(("id", id)), |row| {
            found = Some(row);
            Ok(())
        })?;
        Ok(found.map(|row| (table, row)))
    };
    let (Some((table, ours)), Some((there, theirs))) = (row(old)?, row(new)?) else { return Ok(true) };
    Ok(table.columns.iter().zip(&ours).any(|(name, value)| {
        let passing = (name.starts_with("time_") && name != "time_archived") || name == "resume_attempts";
        !passing && !blank(value) && there.value(&theirs, name).is_none_or(blank)
    }))
}

/// Whether a column says nothing: not set, or what it is where nobody set it.
fn blank(value: &Value) -> bool {
    match value {
        Value::Null | Value::Integer(0) => true,
        Value::Real(number) => *number == 0.0,
        Value::Text(text) => ["", "[]", "{}"].contains(&text.as_str()),
        _ => false,
    }
}

fn same_words(one: &str, other: &str) -> bool {
    one == other
        || matches!(
            (serde_json::from_str::<serde_json::Value>(one), serde_json::from_str::<serde_json::Value>(other)),
            (Ok(one), Ok(other)) if one == other
        )
}

/// Writes what today's database lacks to `KEPT`, reads it back, and says what that is.
fn keep_the_rest(home: &Path, journal: &Journal, old: &[PathBuf]) -> io::Result<String> {
    let open = |file: &Path| sqlite::open_index(file, BUSY).map_err(io::Error::other);
    let (db, new) = (open(&old[0])?, open(&journal.database)?);
    let mut kinds: Vec<Table> = tables(&db).map_err(io::Error::other)?.into_iter().filter(|table| !MADE_AGAIN.contains(&table.name.as_str())).collect();

    // (Last, once it's known which of them what's kept names.)
    kinds.sort_by_key(|table| table.name == "project");

    // (Deleted in Kuvo, or moved to another computer: not to be kept here.)
    let mut gone = kuvo_store::home::removed_opencode_sessions(home)?;
    gone.extend(kuvo_store::home::moved_opencode_sessions(home)?);
    let sessions = sessions(&db)?;
    for copy in &old[1..] {
        if self::sessions(&open(copy)?)?.iter().any(|id| !sessions.contains(id) && !gone.contains(id)) {
            return Err(io::Error::other("one of them has conversations the first lacks"));
        }
    }
    let (mut different, mut rows_only) = (BTreeSet::new(), BTreeSet::new());
    for id in sessions.iter().filter(|id| !gone.contains(*id)) {
        let began = Instant::now();
        if !has_conversation(&db, &new, &kinds, id)? {
            different.insert(id.as_str());
        } else if row_lost_something(&db, &new, id)? {
            rows_only.insert(id.as_str());
        }
        std::thread::sleep((began.elapsed() * 20).min(Duration::from_secs(60)));
    }

    let draft = home.join(DRAFT);
    files::private_folder(draft.parent().expect("its folder"))?;
    remove_database(&draft)?;
    files::write_new(&draft, b"")?;
    let mut rest = Rest { db: Connection::open(&draft).map_err(io::Error::other)?, written: Vec::new(), projects: BTreeSet::new() };
    rest.db.execute_batch(&format!("PRAGMA foreign_keys=OFF; PRAGMA synchronous=FULL; PRAGMA user_version={KEPT_VERSION}; BEGIN")).map_err(io::Error::other)?;

    for table in &kinds {
        if table.name == "credential" {
            for row in sign_ins(home, journal, &new, table, old)? {
                rest.add(&db, table, row)?;
            }
        } else if table.name == "session_v2" || table.has("session_id") {
            let column = if table.name == "session_v2" { "id" } else { "session_id" };
            for id in different.iter().chain(rows_only.iter().filter(|_| column == "id")) {
                table.each(&db, Some((column, id)), |row| rest.add(&db, table, row))?;
            }
            // (Of no conversation that's there.)
            if column == "session_id" {
                table.each(&db, None, |row| {
                    let stray = table.text(&row, "session_id").is_none_or(|id| !sessions.contains(id) && !gone.contains(id));
                    if stray && !table.in_other(&new, &row)? { rest.add(&db, table, row) } else { Ok(()) }
                })?;
            }
        } else if table.name == "project" {
            // OpenCode makes it again for its folder, but not what a person set, nor whose a kept row was.
            table.each(&db, None, |row| {
                let set = ["name", "icon_url_override", "icon_color", "commands"].iter().any(|column| table.value(&row, column).is_some_and(|value| !blank(value)));
                let named = table.text(&row, "id").is_some_and(|id| rest.projects.contains(id));
                if named || (set && !table.in_other(&new, &row)?) { rest.add(&db, table, row) } else { Ok(()) }
            })?;
        } else {
            table.each(&db, None, |row| if table.in_other(&new, &row)? { Ok(()) } else { rest.add(&db, table, row) })?;
        }
    }
    rest.db.execute_batch("COMMIT").map_err(io::Error::other)?;
    let Rest { db: written, written: counts, .. } = rest;
    written.close().map_err(|(_, error)| io::Error::other(error))?;
    if counts.is_empty() {
        remove_database(&draft)?;
        return Ok(String::new());
    }

    let back = open(&draft)?;
    let sound: String = back.query_row("PRAGMA integrity_check(1)", [], |row| row.get(0)).map_err(io::Error::other)?;
    for (table, count) in &counts {
        let there: i64 = back.query_row(&format!("SELECT count(*) FROM {}", quoted(table)), [], |row| row.get(0)).map_err(io::Error::other)?;
        if there != *count || sound != "ok" {
            return Err(io::Error::other("What's to be kept of OpenCode's old history couldn't be read back."));
        }
    }
    drop(back);
    fs::File::options().write(true).open(&draft)?.sync_all()?;
    let mut kept = format!("{KEPT}.db");
    for number in 2.. {
        let there = home.join(&kept);
        if !there.try_exists()? {
            files::replace_synced(&draft, &there)?;
            break;
        }
        // (A try before may have kept the same, and been stopped as the old files went.)
        if digest(&there)? == digest(&draft)? {
            remove_database(&draft)?;
            break;
        }
        kept = format!("{KEPT}-{number}.db");
    }
    let count = |name: &str| counts.iter().find(|(table, _)| table == name).map_or(0, |(_, count)| *count);
    Ok(format!(
        ", except {} conversations, {} sign-ins and {} saved permissions, kept in {kept}",
        different.len(), count("credential"), count("permission"),
    ))
}

fn digest(file: &Path) -> io::Result<[u8; 32]> {
    let mut digest = Sha256::new();
    io::copy(&mut fs::File::open(file)?, &mut digest)?;
    Ok(digest.finalize().into())
}

/// The database being written, and how many rows each of its tables got.
struct Rest {
    db: Connection,
    written: Vec<(String, i64)>,
    /// The projects those rows name.
    projects: BTreeSet<String>,
}

impl Rest {
    fn add(&mut self, old: &Connection, table: &Table, row: Row) -> io::Result<()> {
        if self.written.last().is_none_or(|(name, _)| *name != table.name) {
            let made: String = old
                .query_row("SELECT sql FROM sqlite_master WHERE type='table' AND name=?1", [&table.name], |row| row.get(0))
                .map_err(io::Error::other)?;
            self.db.execute_batch(&made).map_err(io::Error::other)?;
            self.written.push((table.name.clone(), 0));
        }
        self.projects.extend(table.text(&row, "project_id").map(str::to_owned));
        let list = table.columns.iter().map(|name| quoted(name)).collect::<Vec<_>>().join(",");
        let marks = vec!["?"; row.len()].join(",");
        self.db
            .prepare_cached(&format!("INSERT INTO {}({list}) VALUES({marks})", quoted(&table.name)))
            .and_then(|mut insert| insert.execute(params_from_iter(row)))
            .map_err(io::Error::other)?;
        self.written.last_mut().expect("its table").1 += 1;
        Ok(())
    }
}

/// The sign-ins that have no other place: not taken over by OpenCode as it was moved (one ended
/// there since stays ended, as long as it's still the database it moved to), not in its database, and not one for an MCP server, which the box
/// keeps itself. The move's own program may have renewed one, so the latest of each counts.
fn sign_ins(home: &Path, journal: &Journal, new: &Connection, table: &Table, old: &[PathBuf]) -> io::Result<Vec<Row>> {
    let mut latest = std::collections::BTreeMap::<String, Row>::new();
    for file in old {
        let db = sqlite::open_index(file, BUSY).map_err(io::Error::other)?;
        let there = columns(&db, "credential").map_err(io::Error::other)?;
        if !table.columns.iter().all(|column| there.contains(column)) {
            continue;
        }
        table.each(&db, None, |row| {
            let Some(id) = table.text(&row, "id").map(str::to_owned) else { return Ok(()) };
            let updated = |row: &Row| table.number(row, "time_updated");
            if latest.get(&id).is_none_or(|kept| updated(&row) > updated(kept)) {
                latest.insert(id, row);
            }
            Ok(())
        })?;
    }
    let there = sessions(new)?;
    let same = journal.sessions.iter().any(|id| there.contains(id));
    let mcp = McpSignIns::for_home(home);
    let mut rest = Vec::new();
    for (id, row) in latest {
        let placed = (same && journal.credentials.contains(&id))
            || (table.number(&row, "active") == Some(1)
                && table.text(&row, "value").is_some_and(|value| crate::mcp_oauth::is_oauth(value))
                && table.text(&row, "integration_id").is_some_and(|integration| mcp.keeps(integration, table.number(&row, "time_updated"))))
            || new
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM credential WHERE integration_id IS ?1 AND value=?2)",
                    [table.text(&row, "integration_id"), table.text(&row, "value")],
                    |row| row.get(0),
                )
                .map_err(io::Error::other)?;
        if !placed {
            rest.push(row);
        }
    }
    Ok(rest)
}

#[cfg(test)]
#[path = "old_store_tests.rs"]
mod tests;
