//! The messages that wait, those that were sent, and what else was already done
//! (`run/messages/messages.db`): a message is one row from when it's accepted until its
//! conversation goes, so "it waits" and "it was sent" are never told by two records.
//!
//! One thread has the only connection and does what it's asked in the order it was asked. A caller
//! waits for its answer, never for the disk or for a lock, and a change is one transaction.

use crate::sqlite::{self, Error};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, types::Value as Cell};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError, Weak, mpsc},
    time::Duration,
};
use tokio::sync::oneshot;

mod beta_queue;
pub mod done;
pub mod line;
pub mod numbers;

/// The database's folder: it's replaced as a whole where the database is damaged.
pub const FOLDER: &str = "run/messages";
pub const FILE: &str = "messages.db";
pub const FAMILY: &str = "Messages";
const BUSY: Duration = Duration::from_secs(3);

const STEPS: &[fn(&Connection) -> rusqlite::Result<()>] = &[|db| {
    db.execute_batch(
        // (`place` is its place in the line, none once it left; `input` goes once it's sent.)
        "CREATE TABLE message (
            session TEXT NOT NULL, id TEXT NOT NULL, state TEXT NOT NULL, place INTEGER,
            input TEXT, at INTEGER NOT NULL, sent INTEGER,
            PRIMARY KEY (session, id));
         CREATE INDEX message_place ON message (session, place) WHERE place IS NOT NULL;
         CREATE TABLE line (session TEXT PRIMARY KEY, queue TEXT, line TEXT) WITHOUT ROWID;
         CREATE TABLE done (
            kind TEXT NOT NULL, id TEXT NOT NULL, digest TEXT, progress TEXT, answer TEXT, at INTEGER,
            ends INTEGER, PRIMARY KEY (kind, id)) WITHOUT ROWID;
         CREATE INDEX done_at ON done (kind, at);
         CREATE TABLE state (name TEXT PRIMARY KEY, json TEXT NOT NULL) WITHOUT ROWID;",
    )
}];
/// Each table with the order its rows are in on disk, for what's read out of a damaged one.
const TABLES: [(&str, &str); 4] = [("message", "rowid"), ("line", "session"), ("done", "kind, id"), ("state", "name")];

/// What's kept of the database as a whole, by name.
pub fn state(db: &Connection, name: &str) -> Result<Option<String>, Error> {
    Ok(db.query_row("SELECT json FROM state WHERE name = ?1", [name], |row| row.get(0)).optional()?)
}

pub fn set_state(db: &Connection, name: &str, json: &str) -> Result<(), Error> {
    db.execute("INSERT INTO state (name, json) VALUES (?1, ?2) ON CONFLICT (name) DO UPDATE SET json = excluded.json", [name, json])?;
    Ok(())
}

/// When this database last took the place of a damaged one. What that had may be missing here, so an
/// ID that isn't known is no proof that it's new.
pub fn damaged(db: &Connection) -> Result<Option<i64>, Error> {
    Ok(state(db, "damaged")?.and_then(|at| at.parse().ok()))
}

/// Reads what a home's database last saved, whether or not Kuvo runs there. None: it has none,
/// or it's just being made.
pub fn read_in<T>(home: &Path, read: impl FnOnce(&Connection) -> Result<T, Error>) -> Result<Option<T>, Error> {
    let path = home.join(FOLDER).join(FILE);
    if !path.try_exists()? {
        return Ok(None);
    }
    let db = sqlite::open_saved(&path, BUSY)?;
    let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if crate::format::check_version(FAMILY, Some(&version.into()), 1, u32::try_from(STEPS.len()).unwrap_or(u32::MAX))? == 0 {
        return Ok(None);
    }
    read(&*db.unchecked_transaction()?).map(Some)
}

type Job = Box<dyn FnOnce(&mut Writer) + Send>;

/// A home's database. The same one for everything in this program that uses the home.
pub struct Messages {
    jobs: mpsc::Sender<Job>,
    trial: Arc<Trial>,
}

/// The trial this Kuvo was started for. One that began since is a newer Kuvo's: this one's files
/// aren't what that one may go back to, as this one has the database.
struct Trial {
    run: PathBuf,
    of: OnceLock<Option<String>>,
}

impl Trial {
    fn of(&self) -> io::Result<Option<&str>> {
        if self.of.get().is_none() {
            let _ = self.of.set(crate::kuvo_updates::trial(&self.run)?);
        }
        Ok(self.of.get().and_then(Option::as_deref))
    }

    fn goes_on(&self) -> io::Result<bool> {
        let Some(mine) = self.of()? else { return Ok(false) };
        Ok(crate::kuvo_updates::on_trial(self.run.parent().unwrap_or(&self.run))
            && crate::kuvo_updates::trial(&self.run)?.is_none_or(|now| now == mine))
    }
}

/// By their home's real path: one database has one of these, whichever path it's asked for by.
static OPEN: LazyLock<Mutex<HashMap<PathBuf, Weak<Messages>>>> = LazyLock::new(Default::default);

/// Its path without links. (What isn't there yet has none.)
fn real(home: &Path) -> PathBuf {
    home.ancestors()
        .find_map(|there| Some(there.canonicalize().ok()?.join(home.strip_prefix(there).ok()?)))
        .unwrap_or_else(|| home.to_owned())
}

impl Messages {
    pub fn of(home: &Path) -> Arc<Self> {
        let key = real(home);
        let mut open = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(messages) = open.get(&key).and_then(Weak::upgrade) {
            return messages;
        }
        open.retain(|_, messages| messages.strong_count() > 0);
        let folder = home.join(FOLDER);
        let (jobs, asked) = mpsc::channel::<Job>();
        let trial = Arc::new(Trial { run: home.join("run"), of: OnceLock::new() });
        if let Err(error) = trial.of() {
            eprintln!("Whether this Kuvo is on trial can't be read yet: {error}");
        }
        let writer = Writer { folder, connection: None, damaged: false, filing: false, trial: trial.clone() };
        // (Without its thread, each request is answered that it can't be done.)
        if let Err(error) = std::thread::Builder::new().name("messages".into()).spawn(move || writer.work(&asked)) {
            eprintln!("Kuvo's messages can't be opened: {error}");
        }
        let messages = Arc::new(Self { jobs, trial });
        open.insert(key, Arc::downgrade(&messages));
        messages
    }

    /// The trial this Kuvo was started for, over or not. None: it was no update's.
    pub fn trial(&self) -> io::Result<Option<&str>> {
        self.trial.of()
    }

    /// Whether an earlier Kuvo may still take over from this one, and goes by its own files.
    pub fn on_trial(&self) -> io::Result<bool> {
        self.trial.goes_on()
    }

    /// All that `change` does is on disk once this answers, or none of it. Once asked, it's done
    /// even if the caller no longer waits.
    pub async fn change<T: Send + 'static>(&self, change: impl FnOnce(&Connection) -> Result<T, Error> + Send + 'static) -> io::Result<T> {
        self.ask(true, change).await.unwrap_or_else(|_| Err(stopped()))
    }

    pub async fn read<T: Send + 'static>(&self, read: impl FnOnce(&Connection) -> Result<T, Error> + Send + 'static) -> io::Result<T> {
        self.ask(false, read).await.unwrap_or_else(|_| Err(stopped()))
    }

    /// `change`, for a thread that may wait: never one of the runtime's.
    pub fn change_blocking<T: Send + 'static>(&self, change: impl FnOnce(&Connection) -> Result<T, Error> + Send + 'static) -> io::Result<T> {
        self.ask(true, change).blocking_recv().unwrap_or_else(|_| Err(stopped()))
    }

    /// `change_blocking`, and once that's on disk `then`, which writes what else says the same. The
    /// change stands where that fails: `then` is a transaction of its own.
    pub fn change_then_blocking<T: Send + 'static>(
        &self,
        change: impl FnOnce(&Connection) -> Result<T, Error> + Send + 'static,
        then: impl FnOnce(&Connection, &T) -> Result<(), Error> + Send + 'static,
    ) -> io::Result<T> {
        self.send(move |writer| writer.run(true, change, Some(then))).blocking_recv().unwrap_or_else(|_| Err(stopped()))
    }

    pub fn read_blocking<T: Send + 'static>(&self, read: impl FnOnce(&Connection) -> Result<T, Error> + Send + 'static) -> io::Result<T> {
        self.ask(false, read).blocking_recv().unwrap_or_else(|_| Err(stopped()))
    }

    fn ask<T: Send + 'static>(
        &self,
        saves: bool,
        work: impl FnOnce(&Connection) -> Result<T, Error> + Send + 'static,
    ) -> oneshot::Receiver<io::Result<T>> {
        self.send(move |writer| writer.run(saves, work, None::<fn(&Connection, &T) -> Result<(), Error>>))
    }

    fn send<T: Send + 'static>(&self, work: impl FnOnce(&mut Writer) -> io::Result<T> + Send + 'static) -> oneshot::Receiver<io::Result<T>> {
        let (tell, told) = oneshot::channel();
        // (Not taken, or cut short: `tell` is dropped, and `told` says so.)
        let _ = self.jobs.send(Box::new(move |writer| {
            let _ = tell.send(work(writer));
        }));
        told
    }
}

fn stopped() -> io::Error {
    io::Error::other("Kuvo couldn't finish a change to its messages.")
}

struct Writer {
    folder: PathBuf,
    connection: Option<Connection>,
    /// SQLite said so: it's put right before it's used again.
    damaged: bool,
    /// Its changes are in the betas' files too (`beta_queue`).
    filing: bool,
    trial: Arc<Trial>,
}

impl Writer {
    fn work(mut self, asked: &mpsc::Receiver<Job>) {
        while let Ok(job) = asked.recv() {
            // (One that panics takes only itself along. Its transaction is undone.)
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::attachment_changes::saving(|| job(&mut self)))).is_err() {
                self.connection = None;
            }
        }
    }

    fn run<T>(
        &mut self,
        saves: bool,
        work: impl FnOnce(&Connection) -> Result<T, Error>,
        then: Option<impl FnOnce(&Connection, &T) -> Result<(), Error>>,
    ) -> io::Result<T> {
        let done = self.transact(saves, work);
        if saves
            && let Ok(done) = &done
            && let Err(error) = self.follow(then.map(|then| |db: &Connection| then(db, done)))
        {
            eprintln!("What waits is saved, but not in the files an earlier Kuvo reads: {error}");
        }
        if let Err(Error::Sql(error) | Error::Open { source: error, .. }) = &done {
            self.damaged |= sqlite::is_damaged(error);
        }
        // (What a failed save leaves isn't gone on from: the next use opens it afresh.)
        if self.damaged || self.connection.as_ref().is_some_and(|connection| !connection.is_autocommit()) {
            self.connection = None;
        }
        done.map_err(io::Error::from)
    }

    fn transact<T>(&mut self, saves: bool, work: impl FnOnce(&Connection) -> Result<T, Error>) -> Result<T, Error> {
        if self.connection.is_none() {
            let mut connection = self.open()?;
            self.filing = true;
            let trial = self.trial.of()?.map(str::to_owned);
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            beta_queue::take_in(&transaction, self.within(), trial.as_deref())?;
            crate::fence::check()?;
            transaction.commit()?;
            self.connection = Some(connection);
        }
        let run = self.within().to_owned();
        let trial = self.filing && self.trial.goes_on()?;
        let connection = self.connection.as_mut().expect("just opened");
        if self.filing && !trial {
            if let Err(error) = beta_queue::take_out(connection, &run) {
                eprintln!("The files Kuvo's queue was in can't be removed: {error}");
            }
            self.filing = false;
        }
        if !saves {
            return work(&*connection.transaction()?);
        }
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let done = work(&transaction)?;
        if trial {
            beta_queue::note(&transaction)?;
        }
        // (Another Kuvo reads this after it claims the home: none of it comes after that.)
        crate::fence::check()?;
        transaction.commit()?;
        Ok(done)
    }

    /// What's saved is written to the files of an earlier Kuvo too: a message is in its agent's
    /// (`then`) before it's gone from the queue's.
    fn follow(&mut self, then: Option<impl FnOnce(&Connection) -> Result<(), Error>>) -> Result<(), Error> {
        let run = self.within().to_owned();
        let Some(connection) = self.connection.as_mut() else { return Ok(()) };
        if let Some(then) = then {
            crate::fence::check()?;
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            then(&transaction)?;
            transaction.commit()?;
        }
        if self.filing {
            crate::fence::check()?;
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            beta_queue::file(&transaction, &run)?;
            transaction.commit()?;
        }
        Ok(())
    }

    fn open(&mut self) -> Result<Connection, Error> {
        let mended = self.mended();
        if !self.folder.try_exists()? && mended.try_exists()? {
            // (Stopped as the mended one took the damaged one's place: it's whole by then.)
            replace(&mended, &self.folder)?;
        }
        if !self.damaged {
            match self.sound() {
                Err(Error::Sql(error) | Error::Open { source: error, .. }) if sqlite::is_damaged(&error) => {}
                opened => return opened,
            }
        }
        self.mend()?;
        self.damaged = false;
        self.sound()
    }

    fn sound(&self) -> Result<Connection, Error> {
        crate::files::create_private_dirs(&self.folder)?;
        let db = sqlite::open_wal(&self.folder.join(FILE), BUSY, FAMILY, STEPS)?;
        let said: String = db.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
        if said != "ok" {
            let damage = rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT);
            return Err(rusqlite::Error::SqliteFailure(damage, Some(said)).into());
        }
        // BETA ONLY: goes before 0.8.0 is out. The first databases had no `ends`.
        if !db.prepare("SELECT 1 FROM pragma_table_info('done') WHERE name = 'ends'")?.exists([])? {
            db.execute_batch("ALTER TABLE done ADD COLUMN ends INTEGER")?;
        }
        Ok(db)
    }

    /// The home's `run`.
    fn within(&self) -> &Path {
        self.folder.parent().unwrap_or(&self.folder)
    }

    fn mended(&self) -> PathBuf {
        self.folder.with_file_name("messages-mended")
    }

    /// Makes a new database of all that can still be read of the damaged one, and puts it in its
    /// place once it's whole and on disk. The damaged one is kept, the latest one only.
    fn mend(&mut self) -> Result<(), Error> {
        self.connection = None;
        let (mended, now) = (self.mended(), crate::now_ms());
        if mended.try_exists()? {
            crate::files::remove_tree_synced(&mended)?;
        }
        crate::files::create_private_dirs(&mended)?;
        let mut db = sqlite::open_wal(&mended.join(FILE), BUSY, FAMILY, STEPS)?;
        let transaction = db.transaction()?;
        let kept = match sqlite::open_index(&self.folder.join(FILE), BUSY) {
            Ok(damaged) => TABLES.iter().try_fold(0, |kept, (table, order)| Ok::<_, Error>(kept + read_out(&damaged, &transaction, table, order)?))?,
            Err(_) => 0,
        };
        set_state(&transaction, "damaged", &now.to_string())?;
        transaction.commit()?;
        db.close().map_err(|(_, error)| error)?;

        let aside = self.folder.with_file_name(format!("{DAMAGED}{now}"));
        eprintln!("Kuvo's messages were damaged. {kept} records could be read and go on; the damaged file is kept in {}.", aside.display());
        replace(&self.folder, &aside)?;
        #[cfg(debug_assertions)]
        crate::test_stop::at("messages-set-aside");
        replace(&mended, &self.folder)?;
        for entry in fs::read_dir(crate::files::parent(&self.folder)?)? {
            let path = entry?.path();
            let earlier = path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with(DAMAGED));
            if earlier && path != aside {
                crate::files::remove_tree_synced(&path)?;
            }
        }
        Ok(())
    }
}

const DAMAGED: &str = "messages-damaged-";

fn replace(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)?;
    crate::files::sync_parent(to)
}

/// Copies the rows of `table` that can be read: from its start to where it's damaged, then from its
/// end back to there. How many there were.
fn read_out(from: &Connection, to: &Connection, table: &str, order: &str) -> Result<usize, Error> {
    let mut kept = 0;
    for way in ["", " DESC"] {
        let order = order.split(", ").map(|column| format!("{column}{way}")).collect::<Vec<_>>().join(", ");
        let Ok(mut query) = from.prepare(&format!("SELECT * FROM {table} ORDER BY {order}")) else { return Ok(kept) };
        let columns = query.column_names().collect::<Vec<_>>().join(", ");
        let count = query.column_count();
        let places = vec!["?"; count].join(", ");
        let mut put = to.prepare(&format!("INSERT OR IGNORE INTO {table} ({columns}) VALUES ({places})"))?;
        let mut rows = query.query([])?;
        loop {
            match rows.next() {
                Ok(Some(row)) => {
                    let Ok(cells) = (0..count).map(|column| row.get(column)).collect::<Result<Vec<Cell>, _>>() else { continue };
                    kept += put.execute(rusqlite::params_from_iter(cells))?;
                }
                Ok(None) => return Ok(kept),
                Err(_) => break,
            }
        }
    }
    Ok(kept)
}
