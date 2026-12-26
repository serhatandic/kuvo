//! What's chosen on this computer (`box/settings.db`): one row for each setting, by the area it
//! belongs to. A change is one transaction, whoever makes it: the running Kuvo, or a command beside it.
//!
//! An area is read as an object. One that can't be read is an error, never taken for nothing
//! chosen, and a change to it is refused.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    io,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, PoisonError, Weak},
    time::Duration,
};

use kuvo_os::watch::{FileSet, WatchHub};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Map, Value};
use tokio::sync::watch;

use crate::sqlite;

mod earlier_files;
mod start_over;

pub use start_over::start_over;

pub const FILE: &str = "box/settings.db";
const FAMILY: &str = "Settings";
const BUSY: Duration = Duration::from_secs(10);

/// The computer's own settings (`settings`): permissions, MCP servers, models, Git and more.
pub const SETTINGS: &str = "settings";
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
/// The built-in browser's: its search engine, and where it offers to save a password.
pub const BROWSER: &str = "browser";
/// Which versions of Kuvo this computer gets (`kuvo_updates`).
pub const UPDATES: &str = "updates";
/// What this computer last had in common with its setup, of what counts on every computer.
pub const SETUP_CHOICES: &str = "setup-choices";
/// What was chosen here before the setup's own counted here too, for the person to look up.
pub const CHOICES_BEFORE: &str = "choices-before";
/// The person's yes or no to what a project's own files start (`kuvo_agents::project_starts`).
pub const PROJECT_STARTS: &str = "project-starts";
pub const AREAS: &[&str] = &[SETTINGS, NEW_SESSIONS, APPROVAL, WORK, PINS, AGENT_UPDATES, BROWSER, UPDATES, SETUP_CHOICES, CHOICES_BEFORE, PROJECT_STARTS];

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
    connection: Mutex<Option<Open>>,
}

/// A connection, and that nothing's moved from under it meanwhile (`start_over`).
struct Open {
    db: Connection,
    _lease: Option<crate::locks::FileLock>,
}

static OPEN: LazyLock<Mutex<HashMap<PathBuf, Weak<Settings>>>> = LazyLock::new(Default::default);
type Counts = HashMap<PathBuf, BTreeMap<String, u64>>;
/// How often this program changed each area of a home.
static CHANGED: LazyLock<watch::Sender<Counts>> = LazyLock::new(|| watch::channel(Counts::new()).0);

/// Tells of each change this program saves in `areas`.
pub fn changes(home: &Path, areas: &[&'static str]) -> Changes {
    let mut changes = Changes { home: home.to_owned(), areas: areas.to_vec(), told: CHANGED.subscribe(), seen: 0 };
    changes.seen = changes.count();
    changes
}

pub struct Changes {
    home: PathBuf,
    areas: Vec<&'static str>,
    told: watch::Receiver<Counts>,
    seen: u64,
}

impl Changes {
    fn count(&self) -> u64 {
        let counts = self.told.borrow();
        counts.get(&self.home).map_or(0, |counts| self.areas.iter().filter_map(|area| counts.get(*area)).sum())
    }

    pub async fn changed(&mut self) {
        while self.told.changed().await.is_ok() {
            let now = self.count();
            if std::mem::replace(&mut self.seen, now) != now {
                return;
            }
        }
    }
}

/// An area as it's kept. (Reading never makes the file: a program that outlives Kuvo here leaves nothing.)
pub fn read(home: &Path, area: &str) -> io::Result<Map<String, Value>> {
    let settings = Settings::of(home);
    // (Asked again last: starting over may have put the new one there in between.)
    if home.join(FILE).try_exists()? || start_over::begun(home)? || home.join(FILE).try_exists()? {
        let kept = settings.with(|db| Ok(if earlier_files::waits(db, area)? { None } else { Some(rows(db, area)?) }))?;
        if let Some(kept) = kept {
            return Ok(kept);
        }
    }
    earlier_files::read(home, area)
}

/// Changes an area. Nothing is saved where `change` answers with an error.
pub fn change<T>(home: &Path, area: &str, change: impl FnOnce(&mut Map<String, Value>) -> io::Result<T>) -> io::Result<T> {
    let edit = |db: &Connection| {
        earlier_files::bring(db, home, area)?;
        let before = rows(db, area)?;
        let mut now = before.clone();
        let made = change(&mut now)?;
        replace(db, area, &before, &now)?;
        Ok((made, now != before))
    };
    let one_of_several = is_together(home);
    let (made, changed) = Settings::of(home).with(|db| {
        if one_of_several {
            // (SQLite ends a transaction by itself where the disk fails: what came before is gone then.)
            return if db.is_autocommit() { Err(io::Error::other("what it's saved with wasn't").into()) } else { edit(db) };
        }
        let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (made, changed) = edit(&transaction)?;
        // (Another Kuvo that took this home over has the say now.)
        crate::fence::check()?;
        #[cfg(debug_assertions)]
        stop_for_test("before-commit", area, changed);
        transaction.commit()?;
        #[cfg(debug_assertions)]
        stop_for_test("after-commit", area, changed);
        Ok((made, changed))
    })?;
    if changed {
        tell(home, &[area]);
    }
    Ok(made)
}

/// Several changes being made in one go on this thread. All that's read and changed on it meanwhile is
/// through this connection.
struct Together {
    home: PathBuf,
    db: Open,
    changed: BTreeSet<String>,
}

thread_local! {
    static TOGETHER: RefCell<Option<Together>> = const { RefCell::new(None) };
}

/// Saves all that `work` changes in the areas here in one go; nothing of it where it answers with an
/// error, or this computer stops before the end. Others here wait until then, so it only reads and
/// changes them.
pub fn together<T>(home: &Path, work: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    if TOGETHER.with_borrow(Option::is_some) {
        return Err(io::Error::other("changes are being saved together already"));
    }
    let settings = Settings::of(home);
    let mut kept = settings.connection.lock().unwrap_or_else(PoisonError::into_inner);
    let done = (|| {
        settings.connected(&mut kept)?.execute_batch("BEGIN IMMEDIATE")?;
        let (made, Open { db, _lease }, changed) = with_all(home, kept.take().expect("just opened"), work);
        let made = match made.and_then(|made| crate::fence::check().map(|()| made)) {
            Ok(made) => made,
            Err(error) => {
                if db.execute_batch("ROLLBACK").is_ok() {
                    *kept = Some(Open { db, _lease });
                }
                return Err(error.into());
            }
        };
        #[cfg(debug_assertions)]
        stop_for_test("before-commit", "together", !changed.is_empty());
        db.execute_batch("COMMIT")?;
        #[cfg(debug_assertions)]
        stop_for_test("after-commit", "together", !changed.is_empty());
        *kept = Some(Open { db, _lease });
        Ok((made, changed))
    })();
    let (made, changed) = done.map_err(|error| settings.failed(&mut kept, error))?;
    drop(kept);
    tell(home, &changed.iter().map(String::as_str).collect::<Vec<_>>());
    Ok(made)
}

/// Does `work` with every use of `home`'s settings in this thread going to `open`.
fn with_all<T>(home: &Path, open: Open, work: impl FnOnce() -> T) -> (T, Open, BTreeSet<String>) {
    /// (Also where `work` panics: the connection closes, and with it what was changed is gone.)
    struct Ended;
    impl Drop for Ended {
        fn drop(&mut self) {
            TOGETHER.take();
        }
    }
    TOGETHER.set(Some(Together { home: home.to_owned(), db: open, changed: BTreeSet::new() }));
    let _ended = Ended;
    let made = work();
    let Together { db, changed, .. } = TOGETHER.take().expect("only this ends it");
    (made, db, changed)
}

/// Whether this thread is saving several changes to `home`'s settings in one go.
fn is_together(home: &Path) -> bool {
    TOGETHER.with_borrow(|open| open.as_ref().is_some_and(|open| open.home == home))
}

/// How often `area` changed here since this program started.
pub fn times_changed(home: &Path, area: &str) -> u64 {
    CHANGED.borrow().get(home).and_then(|counts| counts.get(area)).copied().unwrap_or_default()
}

fn tell(home: &Path, areas: &[&str]) {
    if TOGETHER.with_borrow_mut(|open| open.as_mut().filter(|open| open.home == home).map(|open| open.changed.extend(areas.iter().map(|area| (*area).to_owned())))).is_some() {
        return;
    }
    CHANGED.send_modify(|counts| {
        let counts = counts.entry(home.to_owned()).or_default();
        areas.iter().for_each(|area| *counts.entry((*area).to_owned()).or_default() += 1);
    });
}

/// Tells this program's readers of what another one changes here, such as a command beside it.
pub async fn follow_others(home: PathBuf) {
    follow(home, Duration::from_secs(5), || ()).await;
}

async fn follow(home: PathBuf, unread_wait: Duration, looking: impl Fn()) {
    let mut files = FileSet::new(WatchHub::default());
    files.set_files(["", "-wal"].map(|end| home.join(format!("{FILE}{end}"))).into());
    let mut seen = None;
    loop {
        looking();
        let looked = home.clone();
        // (SQLite counts what others committed since this connection looked, not its own.)
        let now = tokio::task::spawn_blocking(move || Settings::of(&looked).with(|db| Ok(db.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))?)).ok()).await.ok().flatten();
        if now.is_some() && seen.is_some_and(|seen| Some(seen) != now) {
            tell(&home, AREAS);
        }
        if now.is_none() {
            // (Trying to open one that can't be read writes beside it, which is heard here too.)
            tokio::time::sleep(unread_wait).await;
        }
        seen = now.or(seen);
        files.written().await;
    }
}

/// The file to put right where an area can't be read.
pub fn unread(home: &Path, area: &str) -> PathBuf {
    let file = home.join(FILE);
    match !file.exists() || Settings::of(home).with(|db| earlier_files::waits(db, area)).unwrap_or(false) {
        true => earlier_files::unread(home, area),
        false => file,
    }
}

/// Whether what's chosen now is lost if this computer goes back to the version it had: that one
/// doesn't read this file.
pub fn can_be_lost(home: &Path) -> bool {
    crate::kuvo_updates::on_trial(home) && !(home.join(FILE).exists() && Settings::of(home).with(|db| earlier_files::settled(db)).unwrap_or_default())
}

/// Notes that the updater's file was written from here, not by an earlier version.
pub(crate) fn written_out(home: &Path) -> io::Result<()> {
    Settings::of(home).with(|db| earlier_files::written_out(db, home))
}

/// Whether nothing here can be lost any more by going back. From then on an earlier version's files don't count.
pub fn settle(home: &Path) -> bool {
    if !crate::kuvo_updates::on_trial(home)
        && let Err(error) = Settings::of(home).with(|db| earlier_files::settle(db, home))
    {
        eprintln!("Kuvo could not note that its update was kept: {error}");
    }
    !can_be_lost(home)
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

    /// The running Kuvo starts with them. What an earlier version kept in files is brought in
    /// first, all of it or nothing.
    pub fn start(&self) -> io::Result<()> {
        self.bring_in(crate::kuvo_updates::on_trial(&self.home))
    }

    /// A rollback can remove the trial marker while SQLite waits. The
    /// import must still leave the earlier files authoritative. A pending
    /// replacement of unreadable settings belongs to the previous writer.
    pub fn stage(&self) -> io::Result<()> {
        if start_over::begun(&self.home)? {
            return Err(io::Error::other("The previous settings replacement is still pending."));
        }
        self.bring_in(true)
    }

    fn bring_in(&self, on_trial: bool) -> io::Result<()> {
        self.with(|db| {
            let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            earlier_files::bring_all(&transaction, &self.home, on_trial)?;
            #[cfg(debug_assertions)]
            stop_for_test("before-commit", "start", true);
            transaction.commit()?;
            Ok(())
        })
    }

    fn with<T>(&self, work: impl FnOnce(&mut Connection) -> Result<T, sqlite::Error>) -> io::Result<T> {
        if is_together(&self.home) {
            return TOGETHER.with_borrow_mut(|open| work(&mut open.as_mut().expect("just seen").db.db)).map_err(|error| self.failed(&mut None, error));
        }
        let mut kept = self.connection.lock().unwrap_or_else(PoisonError::into_inner);
        let done = self.connected(&mut kept).and_then(work);
        done.map_err(|error| self.failed(&mut kept, error))
    }

    fn failed(&self, kept: &mut Option<Open>, error: sqlite::Error) -> io::Error {
        // (A failed commit leaves nothing to go on from: the next use opens it afresh. A refused change
        // leaves it as it was, and what others changed since is still counted from there.)
        if !matches!(error, sqlite::Error::ReadLease(_)) || kept.as_ref().is_some_and(|open| !open.db.is_autocommit()) {
            *kept = None;
        }
        match error {
            sqlite::Error::ReadLease(error) => error,
            error => io::Error::other(format!("{}: {error}", self.home.join(FILE).display())),
        }
    }

    fn connected<'a>(&self, kept: &'a mut Option<Open>) -> Result<&'a mut Connection, sqlite::Error> {
        if kept.is_none() {
            let file = self.home.join(FILE);
            crate::files::create_private_dirs(crate::files::parent(&file)?)?;
            let lease = start_over::lease(&self.home)?;
            // (SQLite makes a file anyone here may read. An empty one is a database with nothing in it.)
            if !file.try_exists()?
                && let Err(error) = crate::files::write_new(&file, b"")
                && error.kind() != io::ErrorKind::AlreadyExists
            {
                return Err(error.into());
            }
            *kept = Some(Open { db: sqlite::open_wal(&file, BUSY, FAMILY, STEPS)?, _lease: Some(lease) });
        }
        Ok(&mut kept.as_mut().expect("just opened").db)
    }
}

/// Ends this process at a named point of a save that changes something, as a crash would, where a test
/// asks for it:
/// `KUVO_TEST_SETTINGS_STOP=<point>:<area>`.
#[cfg(debug_assertions)]
fn stop_for_test(point: &str, area: &str, changed: bool) {
    static ASKED: LazyLock<Option<String>> = LazyLock::new(|| std::env::var("KUVO_TEST_SETTINGS_STOP").ok());
    if changed && ASKED.as_deref().and_then(|asked| asked.split_once(':')) == Some((point, area)) {
        std::process::abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::new_sessions::{approvals, change_approvals, change_start, start};
    use crate::settings;
    use serde_json::json;

    fn put(home: &Path, file: &str, text: &str) {
        let file = home.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn set(home: &Path, area: &str, name: &str, value: Value) {
        change(home, area, |kept| { kept.insert(name.into(), value); Ok(()) }).unwrap();
    }

    /// A home an earlier Kuvo left.
    fn earlier() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        put(home.path(), "box/kuvo-settings-v1-migrated", "");
        put(home.path(), "box/kuvo-settings-v1.json", r#"{"branch_prefix":"sam/","permissions":[{"action":"shell","resource":"*","effect":"deny"}],"provider":{"later":1}}"#);
        put(home.path(), "box/new-sessions.json", r#"{"agent":"codex-cli","thinking":"high"}"#);
        put(home.path(), "box/approval.json", r#"{"fullAccess":true,"last":"askFirst","since":10,"later":[1]}"#);
        put(home.path(), "box/work.json", r#"{"keepsAwake":false}"#);
        put(home.path(), "box/pins.json", r#"{"formatVersion":1,"pins":{"bot_a":0,"bot_b":false,"later_kind":"kept"}}"#);
        put(home.path(), "box/agents-update-themselves.json", "true");
        put(home.path(), "agents/early-versions.json", r#"{"all":true,"except":["codex"]}"#);
        put(home.path(), "browser/settings.json", r#"{"searchEngine":"kagi","never":["a.example"]}"#);
        put(home.path(), "box/kuvo-updates.json", r#"{"betas":false}"#);
        put(home.path(), "box/setup-choices.json", r#"{"formatVersion":1,"setup":"s","agreed":{"model":"a"},"taking":{"model":"b"},"later":1}"#);
        put(home.path(), "box/choices-before.json", r#"{"formatVersion":1,"choices":{"model":"mine"}}"#);
        home
    }

    fn all(home: &Path) -> Value {
        json!(AREAS.iter().map(|area| read(home, area).unwrap()).collect::<Vec<_>>())
    }

    fn files(home: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        ["box", "agents", "browser"].iter().flat_map(|folder| std::fs::read_dir(home.join(folder)).unwrap()).map(|entry| entry.unwrap().path())
            .filter(|file| file.extension().is_some_and(|kind| kind == "json")).map(|file| (file.clone(), std::fs::read(file).unwrap())).collect()
    }

    /// Whether `future` is done at once.
    fn done_at_once(future: impl Future<Output = ()>) -> bool {
        std::pin::pin!(future).poll(&mut std::task::Context::from_waker(std::task::Waker::noop())).is_ready()
    }

    #[test]
    fn once_an_update_is_kept_the_files_from_before_never_count_again() {
        for (damaged, noted) in [(None, false), (Some("{"), false), (Some(r#"{"fullAccess":true}"#), false), (None, true)] {
            let home = earlier();
            put(home.path(), "run/previous", "versions/older/bin");
            Settings::of(home.path()).start().unwrap();
            assert!(!settle(home.path()), "it can still go back");
            std::fs::remove_file(home.path().join("run/previous")).unwrap();
            // (It can stop before that's noted.)
            assert!(!noted || settle(home.path()));
            change_approvals(home.path(), |kept| kept.insert("fullAccess".into(), json!(false))).unwrap();
            let before = all(home.path());
            for file in ["box/approval.json", "box/pins.json", "agents/early-versions.json"] {
                match damaged {
                    Some(text) => put(home.path(), file, text),
                    None => std::fs::remove_file(home.path().join(file)).unwrap(),
                }
            }
            for _ in 0..2 {
                Settings::of(home.path()).start().unwrap();
                assert_eq!(all(home.path()), before, "{damaged:?} {noted}");
            }
        }
    }

    /// The updater's file is written from here: only what an earlier version was told there counts.
    #[test]
    fn what_was_written_out_for_the_updater_is_never_taken_for_an_earlier_versions() {
        let home = earlier();
        let home = home.path();
        put(home, "run/previous", "versions/older/bin");
        put(home, "box/kuvo-updates.json", r#"{"betas":true}"#);
        let starts = || {
            Settings::of(home).start().unwrap();
            crate::kuvo_updates::chosen_betas(home).unwrap()
        };
        assert_eq!(starts(), Some(true));
        for (written, then) in [(Some(false), Some(true)), (Some(true), Some(false)), (None, Some(false)), (Some(false), None)] {
            crate::kuvo_updates::choose_betas(home, written).unwrap();
            crate::kuvo_updates::write_out(home).unwrap();
            // (It stops before that one's written out.)
            crate::kuvo_updates::choose_betas(home, then).unwrap();
            assert_eq!(starts(), then);
            crate::kuvo_updates::choose_betas(home, Some(false)).unwrap();
            crate::kuvo_updates::write_out(home).unwrap();
            put(home, "box/kuvo-updates.json", r#"{"betas":true}"#);
            assert_eq!(starts(), Some(true), "it went back, and the same was chosen there as before");
        }
    }

    #[test]
    fn what_an_earlier_kuvo_kept_is_brought_along_and_its_files_stay() {
        let home = earlier();
        let before = files(home.path());
        let said = json!([
            { "branch_prefix": "sam/", "permissions": [{ "action": "shell", "resource": "*", "effect": "deny" }], "provider": { "later": 1 }, "kuvo:own": true },
            { "agent": "codex-cli", "thinking": "high" },
            { "fullAccess": true, "last": "askFirst", "since": 10, "later": [1] },
            { "keepsAwake": false },
            { "bot_a": 0, "bot_b": false, "later_kind": "kept" },
            { "themselves": true, "all": true, "except": ["codex"] },
            { "searchEngine": "kagi", "never": ["a.example"] },
            { "betas": false },
            { "setup": "s", "agreed": { "model": "a" }, "taking": { "model": "b" }, "later": 1 },
            { "model": "mine" },
            {},
        ]);
        assert_eq!(all(home.path()), said, "read before it's brought in");
        assert!(!home.path().join(FILE).exists(), "reading makes nothing");
        let settings = Settings::of(home.path());
        settings.start().unwrap();
        assert_eq!(all(home.path()), said);
        set(home.path(), WORK, "projectsFolder", json!("/projects"));
        assert_eq!(files(home.path()), before);
        // From here on the files don't count: nothing older comes back.
        put(home.path(), "box/work.json", r#"{"keepsAwake":true}"#);
        settings.start().unwrap();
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
    fn a_computer_that_went_back_brings_what_was_chosen_there() {
        let home = earlier();
        put(home.path(), "run/previous", "versions/older/bin");
        Settings::of(home.path()).start().unwrap();
        set(home.path(), PINS, "bot_c", json!(5));
        set(home.path(), WORK, "keepsAwake", json!(true));
        // It went back, one thing was chosen there, and it updates again.
        put(home.path(), "box/work.json", r#"{"keepsAwake":false,"projectsFolder":"/there"}"#);
        Settings::of(home.path()).start().unwrap();
        assert_eq!(read(home.path(), WORK).unwrap(), *json!({ "keepsAwake": false, "projectsFolder": "/there" }).as_object().unwrap());
        assert_eq!(read(home.path(), PINS).unwrap()["bot_c"], 5, "nothing was chosen there over it");
        // Unreadable now, it says so, also here where it was read before.
        put(home.path(), "box/work.json", "{");
        Settings::of(home.path()).start().unwrap();
        assert!(read(home.path(), WORK).is_err());
        assert_eq!(unread(home.path(), WORK), home.path().join("box/work.json"));
    }

    #[test]
    fn what_agents_may_do_isnt_changed_while_going_back_would_lose_it() {
        let home = earlier();
        put(home.path(), "run/previous", "versions/older/bin");
        Settings::of(home.path()).start().unwrap();
        let before = approvals(home.path());
        assert!(change_approvals(home.path(), |kept| kept.insert("fullAccess".into(), json!(false))).unwrap_err().to_string().contains("checking its update"));
        assert!(change_start(home.path(), |start| start.own = Some("acceptEdits".into())).is_err());
        assert_eq!(approvals(home.path()), before);
        let block = json!([{ "action": "tool.use", "resource": "shell:rm *", "effect": "deny" }]);
        let set_here = |name: &str, value: &Value| settings::change(home.path(), false, |kept| { kept.insert(name.into(), value.clone()); Ok(()) });
        assert!(set_here("policies", &block).unwrap_err().to_string().contains("checking its update"));
        assert!(!settings::load(home.path(), false).unwrap().unwrap().contains_key("policies"));
        set_here("branch_prefix", &json!("kim/")).unwrap();
        // What isn't somebody's choice is kept, and so is one that's so already.
        change_approvals(home.path(), |kept| kept.insert("since".into(), json!(11))).unwrap();
        change_start(home.path(), |_| ()).unwrap();
        std::fs::remove_file(home.path().join("run/previous")).unwrap();
        change_start(home.path(), |start| start.own = Some("acceptEdits".into())).unwrap();
        set_here("policies", &block).unwrap();
        assert_eq!(start(home.path()).unwrap().here(), "acceptEdits");
        // The next update goes back to a version that reads the settings here: nothing is lost then.
        Settings::of(home.path()).start().unwrap();
        put(home.path(), "run/previous", "versions/this/bin");
        change_approvals(home.path(), |kept| kept.insert("fullAccess".into(), json!(false))).unwrap();
        assert_eq!(approvals(home.path())["fullAccess"], false);
    }

    /// A new bot has it, also one made in an update's first minutes. Lost by going back, it asks.
    #[test]
    fn full_access_nobody_spoke_of_is_confirmed_while_an_update_is_checked() {
        let confirm = |home: &Path| change_approvals(home, |kept| { kept.entry("fullAccess").or_insert(json!(true)); });
        for (kept, may) in [(r#"{"last":"acceptEdits"}"#, true), ("{}", true), (r#"{"last":"acceptEdits","fullAccess":false}"#, false)] {
            let home = tempfile::tempdir().unwrap();
            put(home.path(), "box/approval.json", kept);
            put(home.path(), "run/previous", "versions/older/bin");
            Settings::of(home.path()).start().unwrap();
            let before = start(home.path()).unwrap();
            confirm(home.path()).unwrap();
            assert_eq!((approvals(home.path())["fullAccess"] == true, start(home.path()).unwrap()), (may, before), "{kept}");
            assert!(change_approvals(home.path(), |kept| { kept.insert("fullAccess".into(), json!(!may)); }).is_err(), "{kept}");
        }
    }

    #[test]
    fn what_cant_be_read_is_never_nothing_chosen_and_never_written_over() {
        let home = earlier();
        put(home.path(), "box/approval.json", r#"{"fullAccess":"yes"}"#);
        let settings = Settings::of(home.path());
        settings.start().unwrap();
        assert!(read(home.path(), APPROVAL).is_err() && change(home.path(), APPROVAL, |_| Ok(())).is_err());
        assert_eq!(read(home.path(), NEW_SESSIONS).unwrap()["agent"], "codex-cli", "the others are there");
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
        let (mut told, mut others) = (changes(home.path(), &[HERE]), changes(home.path(), &["told-there"]));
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

    /// A newer version's, after going back: trying to open it writes beside it, which its watcher hears.
    #[tokio::test(flavor = "multi_thread")]
    async fn one_that_cant_be_read_isnt_tried_on_and_on() {
        let home = tempfile::tempdir().unwrap();
        Settings::of(home.path()).start().unwrap();
        Connection::open(home.path().join(FILE)).unwrap().pragma_update(None, "user_version", 99).unwrap();
        assert!(read(home.path(), WORK).is_err());
        let tries = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = tries.clone();
        let following = tokio::spawn(follow(home.path().to_owned(), Duration::from_millis(1), move || drop(counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed))));
        tokio::time::sleep(Duration::from_secs(2)).await;
        following.abort();
        let tries = tries.load(std::sync::atomic::Ordering::Relaxed);
        assert!((1..20).contains(&tries), "{tries}");
    }

    /// A refused change leaves the connection open: what others change is counted from it.
    #[test]
    fn what_another_program_changes_after_a_refused_change_is_still_seen() {
        let home = tempfile::tempdir().unwrap();
        let kept = Settings::of(home.path());
        kept.start().unwrap();
        let version = || kept.with(|db| Ok(db.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))?)).unwrap();
        let before = version();
        change(home.path(), WORK, |_| -> io::Result<()> { Err(io::Error::other("no")) }).unwrap_err();
        assert_eq!(version(), before);
        Connection::open(home.path().join(FILE)).unwrap().execute("INSERT INTO setting VALUES ('settings', 'model', '1')", []).unwrap();
        assert_ne!(version(), before);
    }

    /// Settings an older Kuvo brings never replace what was chosen here meanwhile.
    #[test]
    fn settings_brought_along_are_kept_only_where_there_are_none() {
        let home = tempfile::tempdir().unwrap();
        settings::initialize(home.path(), false).unwrap();
        let brought = |model: &str| json!({ "model": model }).as_object().unwrap().clone();
        assert!(settings::save_first(home.path(), &brought("a/a")).unwrap());
        assert!(!settings::save_first(home.path(), &brought("b/b")).unwrap());
        assert_eq!(settings::load(home.path(), false).unwrap(), Some(brought("a/a")));
    }

    #[test]
    fn what_is_changed_together_is_saved_whole_or_not_at_all() {
        let home = tempfile::tempdir().unwrap();
        const HERE: &str = "together-here";
        const THERE: &str = "together-there";
        let mut told = changes(home.path(), &[HERE, THERE]);
        let mut both = |fails: bool| together(home.path(), || {
            set(home.path(), HERE, "one", json!(1));
            assert_eq!(read(home.path(), HERE).unwrap()["one"], 1, "seen by what comes after it");
            // (One that's refused leaves the others.)
            assert!(change(home.path(), THERE, |kept| -> io::Result<()> { kept.clear(); Err(io::Error::other("no")) }).is_err());
            set(home.path(), THERE, "two", json!(2));
            assert!(!done_at_once(told.changed()));
            if fails { Err(io::Error::other("stopped")) } else { Ok(()) }
        });
        let all = || [HERE, THERE].map(|area| read(home.path(), area).unwrap().len());
        assert_eq!(both(true).unwrap_err().to_string(), "stopped");
        assert_eq!(all(), [0, 0]);
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| together(home.path(), || -> io::Result<()> {
            set(home.path(), HERE, "one", json!(1));
            panic!("a bug")
        }))).is_err());
        assert_eq!(all(), [0, 0]);
        assert!(together(home.path(), || together(home.path(), || Ok(()))).is_err(), "it would wait for itself");
        assert!(together(home.path(), || {
            set(home.path(), HERE, "one", json!(1));
            // (As SQLite does where the disk fails.)
            TOGETHER.with_borrow(|open| open.as_ref().unwrap().db.db.execute_batch("ROLLBACK")).unwrap();
            change(home.path(), THERE, |kept| { kept.insert("two".into(), json!(2)); Ok(()) })
        }).is_err());
        assert_eq!(all(), [0, 0]);
        both(false).unwrap();
        assert_eq!(all(), [1, 1]);
        assert!(done_at_once(told.changed()) && !done_at_once(told.changed()));
        set(home.path(), HERE, "three", json!(3));
        assert_eq!(all(), [2, 1]);
    }

    #[tokio::test]
    async fn what_another_program_changes_is_told_here() {
        let home = tempfile::tempdir().unwrap();
        let kept = Settings::of(home.path());
        kept.start().unwrap();
        let following = tokio::spawn(follow_others(home.path().to_owned()));
        let mut told = changes(home.path(), &[SETTINGS]);
        // (Again and again: when the other one starts to look can't be seen from here. Each time as a command
        // does it: a Mac tells of what's written once its writer closes the file.)
        let mut nth = 0;
        while tokio::time::timeout(Duration::from_millis(200), told.changed()).await.is_err() {
            nth += 1;
            assert!(nth < 100, "never told");
            Connection::open(home.path().join(FILE)).unwrap().execute("INSERT OR REPLACE INTO setting VALUES ('settings', 'model', ?1)", [nth]).unwrap();
        }
        following.abort();
    }
}
