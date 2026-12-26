//! `run/work/work.db`: what a computer keeps of its work that grows with it, each a table of its own.
//! What reads one gets it whole, as the file it once was. A change saves only the rows it changed.
//! The running Kuvo is the only writer.

use crate::{by_rows::{Rows, apart, value}, sqlite};
pub use sqlite::Error;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value};
use std::{collections::HashMap, io, path::{Path, PathBuf}, sync::{Arc, LazyLock, Mutex, PoisonError}};
use tokio::sync::watch;

/// Under `run`.
pub const FILE: &str = "work/work.db";

/// One of the lists.
pub struct Kept {
    table: &'static str,
    /// COMPAT(0.8.1): the file 0.7.2 and the betas of 0.8.0 kept it in. Goes with `take_in` and
    /// `replaced`.
    old: &'static str,
    /// Where that can't be read, it's an error until it can; else it's as nothing.
    needed: bool,
}

/// What each session's starter was told of it (`kuvo_work`'s `watch/told.rs`).
pub const TOLD: Kept = Kept { table: "told", old: "run/work/told.json", needed: false };

/// The worktrees made here: those there, those put away and what's known of others
/// (`kuvo_services`' `git/worktrees.rs`).
pub const WORKTREES: Kept = Kept { table: "worktree", old: "box/worktrees.json", needed: true };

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
         CREATE TABLE taken (name TEXT PRIMARY KEY, mark TEXT NOT NULL) WITHOUT ROWID;",
    )];
    type Tables<'a> = Tables<'a>;

    fn tables(db: &Connection) -> Tables<'_> {
        Tables(db)
    }
}

pub struct Tables<'a>(&'a Connection);

/// The one of `run`. What reads often holds it, so it stays open.
pub fn database(run: &Path) -> Arc<Database> {
    Database::at(run.join(FILE))
}

impl Kept {
    /// It as it's kept, none where nothing is yet.
    pub fn read(&self, run: &Path) -> Result<Option<Value>, Error> {
        let database = database(run);
        if let Some(old) = self.not_taken_in(run, &database)? {
            database.write(|tables| self.take_in(tables, old))?;
            self.changed(run);
        }
        database.read(|tables| Ok(value(&self.rows(tables)?)?))
    }

    /// Saves what `change` makes of it, with everything else it saves there or not at all.
    pub fn change<T, E: From<Error>>(&self, run: &Path, change: impl FnOnce(&mut Option<Value>) -> Result<T, E>) -> Result<T, E> {
        let database = database(run);
        let old = self.not_taken_in(run, &database)?;
        let (done, changed) = database.write(|tables| {
            let mut changed = old.is_some();
            if let Some(old) = old {
                self.take_in(tables, old)?;
            }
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
        let Some(file) = self.old_file(run) else { return Ok(None) };
        let mark = match std::fs::metadata(&file) {
            Ok(found) => format!("{} {:?}", found.len(), found.modified()?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let taken = database.read(|tables| Ok::<_, Error>(tables.0.prepare_cached("SELECT mark FROM taken WHERE name = ?1")?
            .query_row([self.table], |row| row.get::<_, String>(0)).optional()?))?;
        if taken.as_ref() == Some(&mark) {
            return Ok(None);
        }
        let old = match serde_json::from_slice(&std::fs::read(&file)?) {
            Err(_) if self.needed => return Err(io::Error::new(io::ErrorKind::InvalidData, format!("Kuvo can’t read {}", file.display())).into()),
            old => old.unwrap_or_default(),
        };
        Ok(Some((mark, old)))
    }

    /// The earlier version's file, once all of it is here.
    pub(crate) fn taken_in(&self, run: &Path) -> Result<Option<PathBuf>, Error> {
        self.read(run)?;
        Ok(self.old_file(run).filter(|file| file.exists()))
    }

    fn take_in(&self, tables: &Tables<'_>, (mark, old): (String, Value)) -> Result<(), Error> {
        let old = if old.is_object() { old } else { Value::Object(Map::new()) };
        self.save(tables, &self.rows(tables)?, Some(&old))?;
        tables.0.execute(
            "INSERT INTO taken (name, mark) VALUES (?1, ?2) ON CONFLICT (name) DO UPDATE SET mark = excluded.mark", params![self.table, mark],
        )?;
        Ok(())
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
        assert_eq!(TOLD.read(&run).unwrap(), None);
    }
}
