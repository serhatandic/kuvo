//! `run/work/work.db`: what a computer keeps of its work that grows with it, each a table of its own.
//! What reads one gets it whole, as the file it once was. A change saves only the rows it changed.
//! The running Kuvo is the only writer.

use crate::{by_rows::{Rows, apart, value}, sqlite};
pub use sqlite::Error;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value};
use std::{collections::HashMap, io, path::{Path, PathBuf}, sync::{Arc, LazyLock, Mutex, PoisonError}, time::Duration};
use tokio::sync::watch;

mod since;
use since::{added, worktrees_added};

/// Under `run`.
pub const FILE: &str = "work/work.db";

/// One of the lists.
pub struct Kept {
    table: &'static str,
    /// COMPAT(2027-03-11): the file 0.7.2 and the betas of 0.8.0 kept it in. Goes with `take_in` and
    /// `replaced`.
    old: &'static str,
    /// Where that can't be read, it's an error until it can; else it's as nothing.
    needed: bool,
    /// Puts what an earlier version changed over the list that's here.
    over: fn(&Path, &mut Map<String, Value>, &Map<String, Value>),
}

/// What each session's starter was told of it (`kuvo_work`'s `watch/told.rs`).
pub const TOLD: Kept = Kept { table: "told", old: "run/work/told.json", needed: false, over: added };

/// The worktrees made here: those there, those put away and what's known of others
/// (`kuvo_services`' `git/worktrees.rs`).
pub const WORKTREES: Kept = Kept { table: "worktree", old: "box/worktrees.json", needed: true, over: worktrees_added };

pub(crate) const ALL: &[Kept] = &[TOLD, WORKTREES];

/// Told as each list changes, by its file and name.
static CHANGES: LazyLock<Mutex<HashMap<(PathBuf, &'static str), watch::Sender<u64>>>> = LazyLock::new(Default::default);

pub struct Work;
pub type Database = sqlite::Database<Work>;

impl sqlite::Schema for Work {
    const FILE: &'static str = "run/work/work.db";
    const FAMILY: &'static str = "Work";
    const STEPS: &'static [sqlite::Step] = &[|db| db.execute_batch(
        "CREATE TABLE told (part TEXT NOT NULL, key TEXT NOT NULL, place INTEGER NOT NULL, json TEXT NOT NULL, PRIMARY KEY (part, key)) WITHOUT ROWID;
         CREATE TABLE worktree (part TEXT NOT NULL, key TEXT NOT NULL, place INTEGER NOT NULL, json TEXT NOT NULL, PRIMARY KEY (part, key)) WITHOUT ROWID;
         CREATE TABLE taken (name TEXT PRIMARY KEY, mark TEXT NOT NULL, list TEXT) WITHOUT ROWID;",
    )];
    type Tables<'a> = Tables<'a>;

    fn tables(db: &Connection) -> Tables<'_> {
        Tables(db)
    }
}

pub struct Tables<'a>(&'a Connection);

impl Tables<'_> {
    /// News waiting to go, without reading the history of every session to check a queue.
    pub fn ask_batches(&self) -> Result<Map<String, Value>, Error> {
        let mut query = self.0.prepare_cached("SELECT key, json FROM told WHERE part = 'askBatches' ORDER BY place")?;
        let mut rows = query.query([])?;
        let mut batches = Map::new();
        while let Some(row) = rows.next()? {
            let json: String = row.get(1)?;
            batches.insert(row.get(0)?, serde_json::from_str(&json).map_err(io::Error::from)?);
        }
        Ok(batches)
    }

    /// A setup switch must preserve a question on its way or an outstanding turn receipt.
    pub fn ask_pending(&self) -> Result<bool, Error> {
        Ok(self.0.query_row(
            "SELECT EXISTS (SELECT 1 FROM told WHERE part IN ('askBatches', 'askTurns'))",
            [],
            |row| row.get(0),
        )?)
    }
}

/// The one of `run`. What reads often holds it, so it stays open.
pub fn database(run: &Path) -> Arc<Database> {
    Database::at(run.join(FILE))
}

impl Kept {
    /// It as it's kept, none where nothing is yet.
    pub fn read(&self, run: &Path) -> Result<Option<Value>, Error> {
        let database = database(run);
        let taken = self.not_taken_in(run, &database).and_then(|old| {
            let Some(old) = old else { return Ok(()) };
            if database.write(|tables| self.take_in(run, tables, old))? { self.changed(run); }
            Ok(())
        });
        if let Err(error) = taken {
            // (No room to take it in, as on a full disk: the earlier version's file has it all.)
            let Some((_, old)) = self.old_alone(run) else { return Err(error) };
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| eprintln!("Kuvo couldn't take in {} yet: {error}", self.old));
            return Ok(Some(old));
        }
        database.read(|tables| Ok(value(&self.rows(tables)?)?))
    }

    /// Saves what `change` makes of it, with everything else it saves there or not at all.
    pub fn change<T, E: From<Error>>(&self, run: &Path, change: impl FnOnce(&mut Option<Value>) -> Result<T, E>) -> Result<T, E> {
        let database = database(run);
        let old = self.not_taken_in(run, &database)?;
        let (done, changed) = database.write(|tables| {
            let mut changed = match old {
                Some(old) => self.take_in(run, tables, old)?,
                None => false,
            };
            let rows = self.rows(tables)?;
            let before = value(&rows).map_err(Error::from)?;
            let mut kept = before.clone();
            let done = change(&mut kept)?;
            if kept != before {
                self.save(tables, &rows, kept.as_ref())?;
                changed = true;
            }
            Ok::<_, E>((done, changed))
        })?;
        if changed {
            self.changed(run);
        }
        Ok(done)
    }

    /// Told after each change of it saved here.
    pub fn changes(&self, run: &Path) -> watch::Receiver<u64> {
        self.sender(run, watch::Sender::subscribe)
    }

    fn changed(&self, run: &Path) {
        self.sender(run, |changes| changes.send_modify(|count| *count = count.wrapping_add(1)));
    }

    fn sender<T>(&self, run: &Path, with: impl FnOnce(&watch::Sender<u64>) -> T) -> T {
        let mut all = CHANGES.lock().unwrap_or_else(PoisonError::into_inner);
        with(all.entry((run.to_owned(), self.table)).or_default())
    }

    fn rows(&self, tables: &Tables<'_>) -> Result<Rows, Error> {
        let mut query = tables.0.prepare_cached(&format!("SELECT part, key, place, json FROM {}", self.table))?;
        let rows = query.query_map([], |row| Ok(((row.get(0)?, row.get(1)?), (row.get(2)?, row.get(3)?))))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn save(&self, tables: &Tables<'_>, before: &Rows, kept: Option<&Value>) -> Result<(), Error> {
        let rows = apart(before, kept);
        for (part, key) in before.keys().filter(|row| !rows.contains_key(*row)) {
            tables.0.prepare_cached(&format!("DELETE FROM {} WHERE part = ?1 AND key = ?2", self.table))?.execute([part, key])?;
        }
        for ((part, key), (place, json)) in rows.iter().filter(|(row, kept)| before.get(*row) != Some(kept)) {
            tables.0.prepare_cached(&format!(
                "INSERT INTO {} (part, key, place, json) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (part, key) DO UPDATE SET place = excluded.place, json = excluded.json", self.table,
            ))?.execute(params![part, key, place, json])?;
        }
        Ok(())
    }

    fn old_file(&self, run: &Path) -> Option<PathBuf> {
        match self.old.strip_prefix("run/") {
            Some(old) => Some(run.join(old)),
            None => Some(run.parent()?.join(self.old)),
        }
    }

    /// What the earlier version's file has, where it isn't the one taken in already: an update that
    /// went back and came again finds it changed. (It's there until the update is over.)
    fn not_taken_in(&self, run: &Path, database: &Database) -> Result<Option<(String, Value)>, Error> {
        let Some((file, mark)) = self.old_mark(run)? else { return Ok(None) };
        if database.read(|tables| self.taken(tables.0))?.is_some_and(|(taken, _)| taken == mark) {
            return Ok(None);
        }
        Ok(Some((mark, self.old_value(&file)?)))
    }

    /// The earlier version's file where nothing here can be newer than it: it was never taken in.
    fn old_alone(&self, run: &Path) -> Option<(String, Value)> {
        let (file, mark) = self.old_mark(run).ok()??;
        let path = run.join(FILE);
        if std::fs::metadata(&path).is_ok_and(|kept| kept.len() > 0) {
            let db = sqlite::open_saved(&path, Duration::from_secs(3)).ok()?;
            match self.taken(&db) {
                Ok(None) if self.rows(&Tables(&db)).is_ok_and(|rows| rows.is_empty()) => {}
                Err(Error::Sql(rusqlite::Error::SqliteFailure(_, Some(why)))) if why.starts_with("no such table") => {}
                _ => return None,
            }
        }
        Some((mark, self.old_value(&file).ok()?))
    }

    fn old_mark(&self, run: &Path) -> Result<Option<(PathBuf, String)>, Error> {
        let Some(file) = self.old_file(run) else { return Ok(None) };
        match std::fs::metadata(&file) {
            Ok(found) => { let mark = format!("{} {:?}", found.len(), found.modified()?); Ok(Some((file, mark))) }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn old_value(&self, file: &Path) -> Result<Value, Error> {
        let old: Value = serde_json::from_slice(&std::fs::read(file)?).unwrap_or_default();
        if self.needed && !old.is_object() { return Err(self.damaged()); }
        Ok(old)
    }

    fn damaged(&self) -> Error {
        io::Error::new(io::ErrorKind::InvalidData, format!("Kuvo can’t read {}", self.old)).into()
    }

    /// The mark of the file that was taken in last, and its list while it's there.
    fn taken(&self, db: &Connection) -> Result<Option<(String, Option<String>)>, Error> {
        Ok(db.prepare_cached("SELECT mark, list FROM taken WHERE name = ?1")?.query_row([self.table], |row| Ok((row.get(0)?, row.get(1)?))).optional()?)
    }

    fn set_taken(&self, db: &Connection, mark: &str, list: Option<&str>) -> Result<(), Error> {
        db.execute(
            "INSERT INTO taken (name, mark, list) VALUES (?1, ?2, ?3) ON CONFLICT (name) DO UPDATE SET mark = excluded.mark, list = excluded.list",
            params![self.table, mark, list],
        )?;
        Ok(())
    }

    /// The earlier version's file, once all of it is here: never on `read`'s word, which can be
    /// that file's own. It's to go now, and one that's in its place later began with nothing.
    pub(crate) fn let_go(&self, run: &Path) -> Result<Option<PathBuf>, Error> {
        let Some((file, mark)) = self.old_mark(run)? else { return Ok(None) };
        self.read(run)?;
        database(run).write(|tables| {
            if self.taken(tables.0)?.is_none_or(|(taken, _)| taken != mark) { return Ok(None); }
            self.set_taken(tables.0, &mark, None)?;
            Ok(Some(file))
        })
    }

    /// Only what that version changed since its file was taken in last counts, so nothing made here
    /// goes. False where another took the same file in since it was read.
    fn take_in(&self, run: &Path, tables: &Tables<'_>, (mark, old): (String, Value)) -> Result<bool, Error> {
        let (taken, was) = self.taken(tables.0)?.unzip();
        if taken.as_ref() == Some(&mark) { return Ok(false); }
        let was = was.flatten();
        let before = self.rows(tables)?;
        let mut kept = match value(&before)? { Some(Value::Object(kept)) => kept, _ => Map::new() };
        let Some(file) = since::sound(old, &kept) else {
            if self.needed { return Err(self.damaged()); }
            // (It says nothing.)
            self.set_taken(tables.0, &mark, was.as_deref())?;
            return Ok(false);
        };
        let base: Map<String, Value> = was.map(|was| serde_json::from_str(&was)).transpose().map_err(io::Error::from)?.unwrap_or_default();
        since::gone(&mut kept, &base, &file);
        (self.over)(run, &mut kept, &since::news(&base, &file));
        self.save(tables, &before, Some(&Value::Object(kept)))?;
        self.set_taken(tables.0, &mark, Some(&Value::Object(file).to_string()))?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn counted(run: &Path, change: impl FnOnce(&mut Value)) -> u64 {
        let database = database(run);
        let total = || database.read(|tables| Ok::<_, Error>(tables.0.total_changes())).unwrap();
        let before = total();
        TOLD.change(run, |kept| { change(kept.get_or_insert_with(|| json!({}))); Ok::<_, Error>(()) }).unwrap();
        total() - before
    }

    #[test]
    fn a_change_saves_the_rows_it_changed_and_it_all_reads_as_it_was() {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        let _open = database(&run);
        assert_eq!(TOLD.read(&run).unwrap(), None);
        let sessions: Map<String, Value> = (0..500).map(|n| (format!("ses_{n}"), json!({"reply": format!("msg_{n}")}))).collect();
        let list: Vec<Value> = (0..500).map(|n| json!({"root": format!("/w/{n}")})).collect();
        let mut wanted = json!({"since": 5, "sessions": sessions, "list": list, "waiting": {}, "none": []});
        counted(&run, |kept| *kept = wanted.clone());
        let mut change = |most: u64, change: &dyn Fn(&mut Value)| {
            change(&mut wanted);
            let rows = counted(&run, change);
            assert!(rows <= most, "{rows} rows");
            assert_eq!(TOLD.read(&run).unwrap().unwrap(), wanted);
        };
        change(0, &|_| {});
        change(2, &|kept| { kept["since"] = json!(6); kept["sessions"]["ses_7"] = json!({"reply": "msg_new"}); });
        change(1, &|kept| { kept["list"].as_array_mut().unwrap().remove(3); });
        change(1, &|kept| { kept["list"].as_array_mut().unwrap().push(json!({"root": "/w/new"})); });
        change(1, &|kept| kept["list"].as_array_mut().unwrap().insert(100, json!({"root": "/w/between"})));
        change(1, &|kept| kept["list"][200]["branch"] = json!("b"));
        change(3, &|kept| { let list = kept["list"].as_array_mut().unwrap(); let first = list.remove(0); list.push(first); list[9]["branch"] = json!("c"); });
        change(1, &|kept| kept["waiting"] = json!({"ses_1": {"from": "engine"}}));
        change(2, &|kept| drop(kept.as_object_mut().unwrap().remove("waiting")));
        change(1, &|kept| { let named = kept["sessions"].as_object_mut().unwrap(); named.shift_remove("ses_2"); named.insert("ses_2".into(), json!("last")); });
        assert_eq!(TOLD.read(&run).unwrap().unwrap()["sessions"].as_object().unwrap().keys().next_back().unwrap(), "ses_2", "the order's kept");
        for n in 0..40 {
            change(1000, &|kept| kept["list"].as_array_mut().unwrap().insert(50, json!({"root": n})));
        }
    }

    #[test]
    fn an_earlier_versions_file_is_taken_in_once_and_again_only_where_that_version_ran_since() {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        std::fs::create_dir_all(run.join("work")).unwrap();
        let old = run.join("work/told.json");
        std::fs::write(&old, json!({"since": 5, "sessions": {"ses_a": {"reply": "msg_a"}}}).to_string()).unwrap();
        assert_eq!(TOLD.read(&run).unwrap().unwrap()["sessions"]["ses_a"]["reply"], "msg_a");
        TOLD.change(&run, |kept| { kept.as_mut().unwrap()["sessions"]["ses_b"] = json!({"reply": "msg_b"}); Ok::<_, Error>(()) }).unwrap();
        assert_eq!(TOLD.read(&run).unwrap().unwrap()["sessions"].as_object().unwrap().len(), 2);
        assert!(std::fs::read_to_string(&old).unwrap().contains("msg_a"), "the version before finds it as it left it");

        // The update went back, and that version told of another before it came again.
        std::fs::write(&old, json!({"since": 7, "sessions": {"ses_a": {"reply": "msg_a"}, "ses_later": {"reply": "msg_c"}}}).to_string()).unwrap();
        assert_eq!(TOLD.read(&run).unwrap().unwrap()["sessions"]["ses_later"]["reply"], "msg_c");

        std::fs::remove_file(&old).unwrap();
        assert_eq!(TOLD.read(&run).unwrap().unwrap()["since"], 7);
        std::fs::write(&old, "{").unwrap();
        let needed = Kept { needed: true, ..TOLD };
        assert!(needed.read(&run).is_err() && needed.change(&run, |_| Ok::<_, Error>(())).is_err(), "what's needed is never taken for nothing");
        assert_eq!(TOLD.read(&run).unwrap().unwrap()["since"], 7, "a damaged one takes nothing away");
    }

    /// The update went back before the file was let go of, and that version told of more before it came again.
    #[test]
    fn what_was_told_here_stays_when_an_earlier_version_tells_more_with_its_file_in_place() {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        std::fs::create_dir_all(run.join("work")).unwrap();
        let theirs = |list: Value| std::fs::write(run.join("work/told.json"), list.to_string()).unwrap();
        let told = || TOLD.read(&run).unwrap().unwrap();
        theirs(json!({"since": 5, "sessions": {"ses_a": "one", "ses_b": "one", "ses_c": "one"}}));
        assert_eq!(told()["sessions"].as_object().unwrap().len(), 3);
        TOLD.change(&run, |kept| { let named = kept.as_mut().unwrap()["sessions"].as_object_mut().unwrap(); named.insert("ses_a".into(), json!("here")); named.insert("ses_new".into(), json!("here")); named.shift_remove("ses_c"); Ok::<_, Error>(()) }).unwrap();
        theirs(json!({"since": 5, "sessions": {"ses_a": "one", "ses_c": "one", "ses_later": "theirs"}}));
        assert_eq!(told()["sessions"], json!({"ses_a": "here", "ses_new": "here", "ses_later": "theirs"}), "each one's own changes, and no more");
        theirs(json!({"since": 6, "sessions": {"ses_a": "two", "ses_c": "one", "ses_later": "theirs"}}));
        assert_eq!(told(), json!({"since": 6, "sessions": {"ses_a": "two", "ses_new": "here", "ses_later": "theirs"}}));
    }

    /// Two read the earlier version's file before either took it in, as the first start's readers do.
    #[test]
    fn a_file_read_before_another_took_it_in_undoes_nothing_changed_since() {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        std::fs::create_dir_all(run.join("work")).unwrap();
        std::fs::write(run.join("work/told.json"), json!({"sessions": {"ses_a": "before"}}).to_string()).unwrap();
        let database = database(&run);
        let late = TOLD.not_taken_in(&run, &database).unwrap().unwrap();
        TOLD.change(&run, |kept| { kept.as_mut().unwrap()["sessions"]["ses_a"] = json!("since"); Ok::<_, Error>(()) }).unwrap();
        database.write(|tables| TOLD.take_in(&run, tables, late).map(drop)).unwrap();
        assert_eq!(TOLD.read(&run).unwrap().unwrap()["sessions"]["ses_a"], "since");
    }

    #[test]
    fn an_earlier_versions_file_is_read_while_theres_no_room_to_take_it_in() {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        std::fs::create_dir_all(&run).unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        std::fs::write(home.path().join("box/worktrees.json"), json!({"worktrees": [{"root": "/w"}]}).to_string()).unwrap();
        // (A file where its folder goes: the database can't be made.)
        std::fs::write(run.join("work"), "").unwrap();
        assert_eq!(WORKTREES.read(&run).unwrap().unwrap()["worktrees"][0]["root"], "/w");
        assert!(WORKTREES.change(&run, |_| Ok::<_, Error>(())).is_err());
        assert!(crate::replaced::remove(home.path()).is_err());
        assert!(home.path().join("box/worktrees.json").exists(), "it's the only place that has them");
        std::fs::remove_file(run.join("work")).unwrap();
        WORKTREES.change(&run, |kept| { kept.as_mut().unwrap()["worktrees"] = json!([]); Ok::<_, Error>(()) }).unwrap();
        assert_eq!(WORKTREES.read(&run).unwrap().unwrap()["worktrees"], json!([]));
        assert!(WORKTREES.old_alone(&run).is_none(), "today's is newer");
    }
}
