//! What's chosen on this computer (`box/settings.db`): one row for each setting, by the area it
//! belongs to. A change is one transaction, whoever makes it: the running Kuvo, or a command beside it.
//!
//! An area is read as an object. One that can't be read is an error, never taken for nothing
//! chosen, and a change to it is refused.

use std::{
    collections::{BTreeMap, HashMap},
    io,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, PoisonError, Weak},
    time::Duration,
};

use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Map, Value};
use tokio::sync::watch;

use crate::sqlite;

mod bridge_files;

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
pub const AREAS: &[&str] = &[NEW_SESSIONS, APPROVAL, WORK, PINS, AGENT_UPDATES];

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
/// How often this program changed each area.
static CHANGED: LazyLock<watch::Sender<BTreeMap<String, u64>>> = LazyLock::new(|| watch::channel(BTreeMap::new()).0);

/// Tells of each change this program saves in `areas`.
pub fn changes(areas: &'static [&'static str]) -> Changes {
    let told = CHANGED.subscribe();
    let seen = Changes::count(&told, areas);
    Changes { areas, told, seen }
}

pub struct Changes {
    areas: &'static [&'static str],
    told: watch::Receiver<BTreeMap<String, u64>>,
    seen: u64,
}

impl Changes {
    fn count(told: &watch::Receiver<BTreeMap<String, u64>>, areas: &[&str]) -> u64 {
        let counts = told.borrow();
        areas.iter().filter_map(|area| counts.get(*area)).sum()
    }

    pub async fn changed(&mut self) {
        while self.told.changed().await.is_ok() {
            let now = Self::count(&self.told, self.areas);
            if std::mem::replace(&mut self.seen, now) != now {
                return;
            }
        }
    }
}

/// An area as it's kept. (Reading never makes the file: a program that outlives Kuvo here leaves nothing.)
pub fn read(home: &Path, area: &str) -> io::Result<Map<String, Value>> {
    let settings = Settings::of(home);
    if home.join(FILE).try_exists()? {
        let kept = settings.with(|db| Ok(if bridge_files::waits(db, area)? { None } else { Some(rows(db, area)?) }))?;
        if let Some(kept) = kept {
            return Ok(kept);
        }
    }
    bridge_files::read(home, area)
}

/// Changes an area. Nothing is saved where `change` answers with an error.
pub fn change<T>(home: &Path, area: &str, change: impl FnOnce(&mut Map<String, Value>) -> io::Result<T>) -> io::Result<T> {
    let (made, changed) = Settings::of(home).with(|db| {
        let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        bridge_files::bring(&transaction, home, area)?;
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
        CHANGED.send_modify(|counts| *counts.entry(area.to_owned()).or_default() += 1);
    }
    Ok(made)
}

/// The file to put right where an area can't be read.
pub fn unread(home: &Path, area: &str) -> PathBuf {
    let file = home.join(FILE);
    let waits = !file.exists() || Settings::of(home).with(|db| bridge_files::waits(db, area)).unwrap_or(false);
    waits.then(|| bridge_files::unread(home, area)).flatten().unwrap_or(file)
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

    /// The running Kuvo starts with them. What the bridge kept in files is brought in first, all
    /// of it or nothing.
    pub fn start(&self) -> io::Result<()> {
        self.with(|db| {
            let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            bridge_files::bring_all(&transaction, &self.home)?;
            #[cfg(debug_assertions)]
            stop_for_test("before-commit", "start");
            transaction.commit()?;
            Ok(())
        })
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
    use crate::new_sessions::{approvals, change_approvals};
    use serde_json::json;

    fn put(home: &Path, file: &str, text: &str) {
        let file = home.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn set(home: &Path, area: &str, name: &str, value: Value) {
        change(home, area, |kept| { kept.insert(name.into(), value); Ok(()) }).unwrap();
    }

    /// A home as the bridge leaves it.
    fn earlier() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        put(home.path(), "box/approval.json", r#"{"fullAccess":true,"last":"askFirst","since":10,"later":[1]}"#);
        put(home.path(), "box/work.json", r#"{"keepsAwake":false}"#);
        put(home.path(), "box/agents-update-themselves.json", "true");
        home
    }

    fn all(home: &Path) -> Value {
        json!(AREAS.iter().map(|area| read(home, area).unwrap()).collect::<Vec<_>>())
    }

    fn files(home: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        std::fs::read_dir(home.join("box")).unwrap().map(|entry| entry.unwrap().path())
            .filter(|file| file.extension().is_some_and(|kind| kind == "json")).map(|file| (file.clone(), std::fs::read(file).unwrap())).collect()
    }

    /// Whether `future` is done at once.
    fn done_at_once(future: impl Future<Output = ()>) -> bool {
        std::pin::pin!(future).poll(&mut std::task::Context::from_waker(std::task::Waker::noop())).is_ready()
    }

    #[test]
    fn what_the_bridge_kept_is_brought_along_and_its_files_stay() {
        let home = earlier();
        let before = files(home.path());
        let said = json!([
            {},
            { "fullAccess": true, "last": "askFirst", "since": 10, "later": [1] },
            { "keepsAwake": false },
            {},
            { "themselves": true },
        ]);
        assert_eq!(all(home.path()), said, "read before it's brought in");
        assert!(!home.path().join(FILE).exists(), "reading makes nothing");
        let settings = Settings::of(home.path());
        settings.start().unwrap();
        assert_eq!(all(home.path()), said);
        set(home.path(), WORK, "projectsFolder", json!("/projects"));
        assert_eq!(files(home.path()), before);
        // From here on the files don't count: nothing older comes back.
        change_approvals(home.path(), |kept| kept.insert("fullAccess".into(), json!(false))).unwrap();
        put(home.path(), "box/work.json", r#"{"keepsAwake":true}"#);
        put(home.path(), "box/approval.json", "{");
        std::fs::remove_file(home.path().join("box/agents-update-themselves.json")).unwrap();
        settings.start().unwrap();
        assert_eq!(approvals(home.path())["fullAccess"], false);
        assert_eq!(read(home.path(), AGENT_UPDATES).unwrap()["themselves"], true);
        assert_eq!(read(home.path(), WORK).unwrap(), *json!({ "keepsAwake": false, "projectsFolder": "/projects" }).as_object().unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for name in [FILE, "box/settings.db-wal"] {
                assert_eq!(std::fs::metadata(home.path().join(name)).unwrap().permissions().mode() & 0o777, 0o600, "{name}");
            }
        }
    }

    #[test]
    fn a_computer_that_went_back_to_the_bridge_brings_what_was_chosen_there() {
        let home = earlier();
        put(home.path(), "run/previous", "versions/bridge/bin");
        Settings::of(home.path()).start().unwrap();
        change_approvals(home.path(), |kept| kept.insert("last".into(), json!("acceptEdits"))).unwrap();
        // It starts again, still tried: nothing was chosen on the bridge meanwhile.
        Settings::of(home.path()).start().unwrap();
        assert_eq!(approvals(home.path())["last"], "acceptEdits");
        put(home.path(), "box/approval.json", r#"{"fullAccess":false}"#);
        Settings::of(home.path()).start().unwrap();
        assert_eq!(approvals(home.path()), *json!({ "fullAccess": false }).as_object().unwrap());
        // What a beta brought in holds, whatever its old files say.
        set(home.path(), "brought", APPROVAL, json!("a digest"));
        put(home.path(), "box/approval.json", r#"{"fullAccess":true}"#);
        Settings::of(home.path()).start().unwrap();
        assert_eq!(approvals(home.path())["fullAccess"], false);
    }

    #[test]
    fn what_cant_be_read_is_never_nothing_chosen_and_never_written_over() {
        let home = earlier();
        put(home.path(), "box/approval.json", r#"{"fullAccess":"yes"}"#);
        let settings = Settings::of(home.path());
        settings.start().unwrap();
        assert!(read(home.path(), APPROVAL).is_err() && change(home.path(), APPROVAL, |_| Ok(())).is_err());
        assert_eq!(unread(home.path(), APPROVAL), home.path().join("box/approval.json"));
        assert_eq!(read(home.path(), WORK).unwrap()["keepsAwake"], false, "the others are there");
        // Put right, it's read at once and brought in by the next change.
        put(home.path(), "box/approval.json", r#"{"fullAccess":true}"#);
        assert_eq!(read(home.path(), APPROVAL).unwrap()["fullAccess"], true);
        set(home.path(), APPROVAL, "last", json!("askFirst"));
        put(home.path(), "box/approval.json", "{");
        assert_eq!(read(home.path(), APPROVAL).unwrap(), *json!({ "fullAccess": true, "last": "askFirst" }).as_object().unwrap());
        assert_eq!(unread(home.path(), APPROVAL), home.path().join(FILE));
    }

    #[test]
    fn a_store_that_cant_be_read_stays_as_it_is_and_grants_nothing() {
        for damage in ["not a database, and long enough to be told from an empty file".to_owned(), String::new()] {
            let home = earlier();
            if damage.is_empty() {
                Settings::of(home.path()).start().unwrap();
                Connection::open(home.path().join(FILE)).unwrap().pragma_update(None, "user_version", 9).unwrap();
            } else {
                put(home.path(), FILE, &damage.repeat(100));
            }
            let before = std::fs::read(home.path().join(FILE)).unwrap();
            assert!(Settings::of(home.path()).start().is_err());
            assert!(read(home.path(), PINS).is_err() && change(home.path(), PINS, |_| Ok(())).is_err());
            assert_eq!(approvals(home.path()), Map::new());
            assert_eq!(unread(home.path(), APPROVAL), home.path().join(FILE));
            assert_eq!(std::fs::read(home.path().join(FILE)).unwrap(), before);
        }
    }

    #[test]
    fn a_change_is_whole_or_not_at_all_and_told_once_its_kept() {
        let home = tempfile::tempdir().unwrap();
        // (Areas of its own: other tests here change the others meanwhile.)
        const HERE: &str = "told-here";
        let (mut told, mut others) = (changes(&[HERE]), changes(&["told-there"]));
        let heard = |changes: &mut Changes| done_at_once(changes.changed());
        let refused = change(home.path(), HERE, |kept| -> io::Result<()> { kept.insert("keepsAwake".into(), json!(false)); Err(io::Error::other("no")) });
        assert_eq!(refused.unwrap_err().to_string(), "no");
        assert_eq!(read(home.path(), HERE).unwrap(), Map::new());
        assert!(!heard(&mut told));
        set(home.path(), HERE, "keepsAwake", json!(false));
        assert!(heard(&mut told) && !heard(&mut told) && !heard(&mut others));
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
