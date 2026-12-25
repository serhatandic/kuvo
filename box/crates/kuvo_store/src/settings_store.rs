//! What's chosen on this computer (`box/settings.db`): one row for each setting, by the area it
//! belongs to. A change is one transaction, whoever makes it: the running Kuvo, or a command beside it.
//!
//! An area is read as an object. One that can't be read is an error, never taken for nothing
//! chosen, and a change to it is refused.

use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, PoisonError, Weak},
    time::Duration,
};

use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Map, Value};
use tokio::sync::watch;

use crate::sqlite;

pub const FILE: &str = "box/settings.db";
const FAMILY: &str = "Settings";
const BUSY: Duration = Duration::from_secs(10);

/// What a new session starts with (`new_sessions::NewSessions`).
pub const NEW_SESSIONS: &str = "new-sessions";
/// What was confirmed on this computer, and how its sessions start (`new_sessions::Start`).
pub const APPROVAL: &str = "approval";
/// Where new projects go, and whether agents keep this computer awake.
pub const WORK: &str = "work";
/// The bots and group chats pinned in the sidebar (`pins`).
pub const PINS: &str = "pins";
/// How the coding agents get new versions.
pub const AGENT_UPDATES: &str = "agent-updates";

const STEPS: &[fn(&Connection) -> rusqlite::Result<()>] = &[|db| {
    db.execute_batch(
        "CREATE TABLE setting (
            area TEXT NOT NULL, name TEXT NOT NULL, json TEXT NOT NULL,
            PRIMARY KEY (area, name)) WITHOUT ROWID;",
    )
}];

/// A home's settings. The running Kuvo keeps them open by holding on to this; anything else opens
/// them for each use.
pub struct Settings {
    home: PathBuf,
    connection: Mutex<Option<Connection>>,
}

static OPEN: LazyLock<Mutex<HashMap<PathBuf, Weak<Settings>>>> = LazyLock::new(Default::default);
static CHANGED: LazyLock<watch::Sender<u64>> = LazyLock::new(|| watch::channel(0).0);

/// Tells of each change this program saves.
pub fn changes() -> watch::Receiver<u64> {
    CHANGED.subscribe()
}

/// An area as it's kept. (Reading never makes the file: a program that outlives Kuvo here leaves nothing.)
pub fn read(home: &Path, area: &str) -> io::Result<Map<String, Value>> {
    if !home.join(FILE).try_exists()? {
        return Ok(Map::new());
    }
    Settings::of(home).with(|db| rows(db, area))
}

/// Changes an area. Nothing is saved where `change` answers with an error.
pub fn change<T>(home: &Path, area: &str, change: impl FnOnce(&mut Map<String, Value>) -> io::Result<T>) -> io::Result<T> {
    let (made, changed) = Settings::of(home).with(|db| {
        let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let before = rows(&transaction, area)?;
        let mut now = before.clone();
        let made = change(&mut now)?;
        replace(&transaction, area, &before, &now)?;
        // (Another Kuvo that took this home over has the say now.)
        crate::fence::check()?;
        #[cfg(debug_assertions)]
        stop_for_test("before-commit", area);
        transaction.commit()?;
        #[cfg(debug_assertions)]
        stop_for_test("after-commit", area);
        Ok((made, now != before))
    })?;
    if changed {
        CHANGED.send_modify(|count| *count += 1);
    }
    Ok(made)
}

/// The file to put right where an area can't be read.
pub fn unread(home: &Path, _area: &str) -> PathBuf {
    home.join(FILE)
}

fn rows(db: &Connection, area: &str) -> Result<Map<String, Value>, sqlite::Error> {
    let mut query = db.prepare_cached("SELECT name, json FROM setting WHERE area = ?1")?;
    let rows = query.query_map([area], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?.collect::<Result<Vec<_>, _>>()?;
    rows.into_iter()
        .map(|(name, json)| match serde_json::from_str(&json) {
            Ok(value) => Ok((name, value)),
            Err(error) => Err(io::Error::new(io::ErrorKind::InvalidData, format!("{area} {name}: {error}")).into()),
        })
        .collect()
}

fn replace(db: &Connection, area: &str, before: &Map<String, Value>, now: &Map<String, Value>) -> Result<(), sqlite::Error> {
    for name in before.keys().filter(|name| !now.contains_key(*name)) {
        db.execute("DELETE FROM setting WHERE area = ?1 AND name = ?2", [area, name])?;
    }
    for (name, value) in now.iter().filter(|(name, value)| before.get(*name) != Some(*value)) {
        db.execute(
            "INSERT INTO setting (area, name, json) VALUES (?1, ?2, ?3) ON CONFLICT (area, name) DO UPDATE SET json = excluded.json",
            params![area, name, value.to_string()],
        )?;
    }
    Ok(())
}

impl Settings {
    /// The same one for everything in this program that uses `home`.
    pub fn of(home: &Path) -> Arc<Self> {
        let mut open = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(settings) = open.get(home).and_then(Weak::upgrade) {
            return settings;
        }
        open.retain(|_, settings| settings.strong_count() > 0);
        let settings = Arc::new(Self { home: home.to_owned(), connection: Mutex::new(None) });
        open.insert(home.to_owned(), Arc::downgrade(&settings));
        settings
    }

    /// The running Kuvo starts with them.
    pub fn start(&self) -> io::Result<()> {
        self.with(|_| Ok(()))
    }

    fn with<T>(&self, work: impl FnOnce(&mut Connection) -> Result<T, sqlite::Error>) -> io::Result<T> {
        let mut kept = self.connection.lock().unwrap_or_else(PoisonError::into_inner);
        let done = self.connected(&mut kept).and_then(work);
        done.map_err(|error| {
            // (A failed commit leaves nothing to go on from: the next use opens it afresh.)
            *kept = None;
            match error {
                sqlite::Error::ReadLease(error) => error,
                error => io::Error::other(format!("{}: {error}", self.home.join(FILE).display())),
            }
        })
    }

    fn connected<'a>(&self, kept: &'a mut Option<Connection>) -> Result<&'a mut Connection, sqlite::Error> {
        if kept.is_none() {
            let file = self.home.join(FILE);
            crate::files::create_private_dirs(crate::files::parent(&file)?)?;
            // (SQLite makes a file anyone here may read. An empty one is a database with nothing in it.)
            if !file.try_exists()?
                && let Err(error) = crate::files::write_new(&file, b"")
                && error.kind() != io::ErrorKind::AlreadyExists
            {
                return Err(error.into());
            }
            *kept = Some(sqlite::open_wal(&file, BUSY, FAMILY, STEPS)?);
        }
        Ok(kept.as_mut().expect("just opened"))
    }
}

/// Ends this process at a named point of a save, as a crash would, where a test asks for it:
/// `KUVO_TEST_SETTINGS_STOP=<point>:<area>`.
#[cfg(debug_assertions)]
fn stop_for_test(point: &str, area: &str) {
    static ASKED: LazyLock<Option<String>> = LazyLock::new(|| std::env::var("KUVO_TEST_SETTINGS_STOP").ok());
    if ASKED.as_deref().and_then(|asked| asked.split_once(':')) == Some((point, area)) {
        std::process::abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn set(home: &Path, area: &str, name: &str, value: Value) {
        change(home, area, |kept| { kept.insert(name.into(), value); Ok(()) }).unwrap();
    }

    #[test]
    fn a_change_is_whole_or_not_at_all_and_told_once_its_kept() {
        let home = tempfile::tempdir().unwrap();
        let mut told = changes();
        let refused = change(home.path(), WORK, |kept| -> io::Result<()> { kept.insert("keepsAwake".into(), json!(false)); Err(io::Error::other("no")) });
        assert_eq!(refused.unwrap_err().to_string(), "no");
        assert_eq!(read(home.path(), WORK).unwrap(), Map::new());
        told.mark_unchanged();
        set(home.path(), WORK, "keepsAwake", json!(false));
        assert!(told.has_changed().unwrap());
        // From two programs at once, each on a connection of its own, both stay.
        Settings::of(home.path()).start().unwrap();
        std::thread::scope(|threads| {
            for name in ["a", "b"] {
                let home = home.path();
                threads.spawn(move || {
                    let own = Settings { home: home.to_owned(), connection: Mutex::default() };
                    for nth in 0..20 {
                        own.with(|db| {
                            let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                            let before = rows(&transaction, PINS)?;
                            let mut now = before.clone();
                            now.insert(format!("{name}{nth}"), json!(nth));
                            replace(&transaction, PINS, &before, &now)?;
                            Ok(transaction.commit()?)
                        }).unwrap();
                    }
                });
            }
        });
        assert_eq!(read(home.path(), PINS).unwrap().len(), 40);
    }
}
