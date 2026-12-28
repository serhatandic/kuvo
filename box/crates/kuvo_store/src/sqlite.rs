//! Shared SQLite connection policy. The owner of each database supplies its schema.

use crate::{format, locks};
use kuvo_os::files as platform;
use rusqlite::{Connection, OpenFlags, ffi};
use serde_json::Value;
use std::{
    any::Any,
    collections::HashMap,
    io,
    marker::PhantomData,
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError, Weak},
    time::{Duration, SystemTime},
};
use thiserror::Error;

mod progress;
pub use progress::close_progress;

#[derive(Debug, Error)]
pub enum Error {
    #[error("opening SQLite at {}: {}", path.display(), said(source))]
    Open {
        path: std::path::PathBuf,
        source: rusqlite::Error,
    },
    #[error("The coding-agent conversation at {} is being retired", .0.display())]
    Retiring(PathBuf),
    #[error(transparent)]
    ReadLease(#[from] io::Error),
    #[error("{}", said(.0))]
    Sql(#[from] rusqlite::Error),
    #[error(transparent)]
    Format(#[from] format::Error),
    #[error("SQLite at {} did not enter WAL mode (reported {mode})", path.display())]
    Journal {
        path: std::path::PathBuf,
        mode: String,
    },
}

/// There was no room on the disk, also where SQLite says that of the memory its connections share: a
/// file beside the database, which it makes as the first one opens it.
fn no_room(error: &rusqlite::Error) -> bool {
    error.sqlite_error().is_some_and(|error| {
        error.code == rusqlite::ErrorCode::DiskFull || error.extended_code == ffi::SQLITE_IOERR_SHMSIZE
    })
}

/// (SQLite's own words for the second are "disk I/O error".)
fn said(error: &rusqlite::Error) -> String {
    if no_room(error) { "this computer’s disk is full".into() } else { error.to_string() }
}

impl Error {
    /// Something else was changing the database for as long as this waited.
    pub fn busy(&self) -> bool {
        let (Self::Open { source, .. } | Self::Sql(source)) = self else { return false };
        source.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
    }

    /// There was no room on the disk.
    pub fn full(&self) -> bool {
        match self {
            Self::Open { source, .. } | Self::Sql(source) => no_room(source),
            Self::ReadLease(error) => error.kind() == io::ErrorKind::StorageFull,
            _ => false,
        }
    }
}

/// With what's wrong in a way every caller knows: no room left, busy, or damaged.
impl From<Error> for io::Error {
    fn from(error: Error) -> Self {
        let error = match error {
            Error::ReadLease(error) => return error,
            error => error,
        };
        let kind = match &error {
            Error::Sql(source) | Error::Open { source, .. } => match source.sqlite_error_code() {
                _ if no_room(source) => io::ErrorKind::StorageFull,
                Some(rusqlite::ErrorCode::DatabaseBusy) => io::ErrorKind::WouldBlock,
                _ if is_damaged(source) => io::ErrorKind::InvalidData,
                _ => io::ErrorKind::Other,
            },
            _ => io::ErrorKind::Other,
        };
        Self::new(kind, error)
    }
}

/// Turns off SQLite's count of the memory it uses, for this whole process. Nothing here reads that
/// count or sets a limit on it, and keeping it takes one lock, shared by every connection, on each
/// allocation: with many conversations at work the threads mostly wait for each other there.
///
/// SQLite takes this only before its first use in the process, and says so otherwise.
///
/// # Safety
/// No other thread may be using SQLite yet: call it first thing in `main`.
pub unsafe fn stop_counting_memory() -> Result<(), Error> {
    let off: std::ffi::c_int = 0;
    // SAFETY: the caller has SQLite to itself, and this option takes one C int.
    let code = unsafe { ffi::sqlite3_config(ffi::SQLITE_CONFIG_MEMSTATUS, off) };
    if code == ffi::SQLITE_OK {
        return Ok(());
    }
    Err(rusqlite::Error::SqliteFailure(ffi::Error::new(code), None).into())
}

/// Whether SQLite counts its memory in this process, seen with a database open.
pub fn counts_memory() -> Result<bool, Error> {
    let _open = Connection::open_in_memory()?;
    // SAFETY: SQLite is initialized, and this only reads its own count under its own lock.
    Ok(unsafe { ffi::sqlite3_memory_used() } > 0)
}

/// Only reads, also where that means it can't be read (`open_saved`).
pub fn open_index(path: &Path, busy: Duration) -> Result<Connection, Error> {
    connect(path, OpenFlags::SQLITE_OPEN_READ_ONLY, busy)
}

/// A database of Kuvo's own, to read what was last saved in it, its version first.
///
/// Where Kuvo was stopped in the middle of a save from before SQLite's log was on, as a database's
/// first one is, SQLite's journal is still beside it. Until what that save had begun is taken back,
/// the file is neither the old one nor the new one, and SQLite refuses to read it. Only a connection
/// that may write can take it back: it's done here, so nobody has to open it for writing first.
pub fn open_saved(path: &Path, busy: Duration) -> Result<Connection, Error> {
    let first_read = |db: &Connection| db.pragma_query_value(None, "schema_version", |row| row.get::<_, i64>(0));
    let reader = open_index(path, busy)?;
    match first_read(&reader) {
        Err(error) if error.sqlite_error().is_some_and(|error| error.extended_code == ffi::SQLITE_READONLY_ROLLBACK) => {}
        read => return Ok(read.map(|_| reader)?),
    }
    drop(reader);
    crate::fence::check()?;
    // (One another Kuvo is still saving isn't meant: SQLite sees its lock, and reads what was before.
    // Where the file can't be written either, this says so.)
    let writer = connect(path, OpenFlags::SQLITE_OPEN_READ_WRITE, busy)?;
    settle_the_disk(&writer)?;
    first_read(&writer)?;
    drop(writer);
    open_index(path, busy)
}

/// A transcript reader owns a shared lease for the lifetime of the connection.
/// A separate lock file stays stable across a move away and back, and is never carried.
pub struct AgentIndex {
    /// (Until it's dropped.)
    connection: Option<Connection>,
    path: PathBuf,
    _lease: crate::locks::FileLock,
}
impl Deref for AgentIndex {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.connection.as_ref().expect("open until it's dropped")
    }
}
impl DerefMut for AgentIndex {
    fn deref_mut(&mut self) -> &mut Connection {
        self.connection.as_mut().expect("open until it's dropped")
    }
}
impl Drop for AgentIndex {
    /// Where this is the last connection, SQLite folds the log into the database and removes it.
    /// The conversation is no newer for that: its database keeps the time of what was last written.
    fn drop(&mut self) {
        let log = beside(&self.path, "-wal");
        let written = |path: &Path| std::fs::metadata(path).ok().filter(|file| file.len() > 0)?.modified().ok();
        let last = written(&log).map(|at| written(&self.path).map_or(at, |kept| kept.max(at)));
        drop(self.connection.take());
        let closed = SystemTime::now();
        if let Some(last) = last
            && !log.try_exists().unwrap_or(true)
        {
            put_back_time(&self.path, last, closed);
        }
    }
}

/// Gives `path` the time `last` again, unless something was written to it after `closed`.
fn put_back_time(path: &Path, last: SystemTime, closed: SystemTime) {
    if std::fs::metadata(path).and_then(|file| file.modified()).is_ok_and(|at| at <= closed) {
        let _ = platform::set_modified(path, last);
    }
}

/// `path` with `end` after its name: a file SQLite has beside a database.
fn beside(path: &Path, end: &str) -> PathBuf {
    let mut file = path.as_os_str().to_owned();
    file.push(end);
    file.into()
}

fn transcript_lease(folder: &Path) -> io::Result<PathBuf> {
    let id = folder
        .file_name()
        .and_then(|id| id.to_str())
        .ok_or(io::ErrorKind::InvalidInput)?;
    let root = folder
        .parent()
        .ok_or(io::ErrorKind::InvalidInput)?
        .join(".transcript-readers");
    std::fs::create_dir_all(&root)?;
    Ok(root.join(id))
}

pub fn open_agent_index(path: &Path, busy: Duration) -> Result<AgentIndex, Error> {
    let folder = path
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let lease =
        crate::locks::try_shared_file_lock(&transcript_lease(folder)?).map_err(|error| {
            if error.kind() == io::ErrorKind::WouldBlock {
                Error::Retiring(folder.to_owned())
            } else {
                Error::ReadLease(error)
            }
        })?;
    if path.try_exists().unwrap_or(false) {
        let _ = restrict(path);
    }
    // The connection drops before the lease, including on error paths.
    let connection = match reads(path, busy, false) {
        // On a full disk a conversation can still be read: a connection that has the database to
        // itself shares no memory, so it needs no file for that.
        Err(error) if error.full() => reads(path, busy, true)?,
        connection => connection?,
    };
    Ok(AgentIndex { connection: Some(connection), path: path.to_owned(), _lease: lease })
}

fn reads(path: &Path, busy: Duration, alone: bool) -> Result<Connection, Error> {
    let connection = connect(path, OpenFlags::SQLITE_OPEN_READ_WRITE, busy)?;
    if alone {
        connection.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
    }
    // It changes nothing itself. But only a connection that may write can fold and remove the log
    // as it closes: one opened to read alone left it, and SQLite's shared memory, beside every
    // conversation that was looked at.
    connection.pragma_update(None, "query_only", true)?;
    settle_the_disk(&connection)?;
    Ok(connection)
}

/// What's folded into a database, or taken back in it, is on the disk before its log or journal goes.
/// (`synchronous` is last: it reads the file, and that's when SQLite takes back what was cut short.)
fn settle_the_disk(connection: &Connection) -> rusqlite::Result<()> {
    if cfg!(target_os = "macos") {
        connection.pragma_update(None, "fullfsync", true)?;
        connection.pragma_update(None, "checkpoint_fullfsync", true)?;
    }
    connection.pragma_update(None, "synchronous", "FULL")
}

/// Its caller has fenced writes. Drain every reader, then hold exclusive access
/// until the tree is gone; a fresh read cannot reopen SQLite during retirement.
pub fn retire_agent_session(folder: &Path) -> io::Result<()> {
    close_progress(folder);
    let _lease = crate::locks::file_lock(&transcript_lease(folder)?)?;
    crate::files::remove_tree_synced(folder)
}

/// Like retirement, but make the original name disappear atomically. The caller
/// owns the durable record for removing the detached files after a stop.
pub fn detach_agent_session(folder: &Path, to: &Path) -> io::Result<()> {
    close_progress(folder);
    let _lease = crate::locks::file_lock(&transcript_lease(folder)?)?;
    if to.try_exists()? { return Err(io::ErrorKind::AlreadyExists.into()); }
    crate::files::replace_synced(folder, to)
}

/// A closed maker database in WAL mode can lack its shared-memory side file.
/// The caller has checked that no WAL needs replaying before supplying an immutable URI.
pub fn open_immutable_index(uri: &str, busy: Duration) -> Result<Connection, Error> {
    connect(
        Path::new(uri),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        busy,
    )
}
/// Adopt each schema step in one immediate transaction before enabling WAL.
/// Passing a future user_version fails without changing the database or its journal mode.
pub fn open_wal(
    path: &Path,
    busy: Duration,
    family: &str,
    steps: &[fn(&Connection) -> rusqlite::Result<()>],
) -> Result<Connection, Error> {
    open_wal_in_batch(path, busy, family, steps, None)
}

/// One active turn. Its caller fences the session directory during each write.
#[derive(Default, Clone)]
pub struct WalBatch(Arc<Batch>, Commit);

#[derive(Default, Clone, Copy)]
enum Commit {
    #[default]
    Full,
    StreamingText,
}

#[derive(Default)]
struct Batch {
    sealed: Mutex<Option<(PathBuf, crate::files::FileStamp)>>,
}

impl WalBatch {
    /// A view for one unfinished text save. The turn itself keeps its FULL policy,
    /// including when the same connection is taken up by the next write.
    pub fn streaming_text(&self) -> Self {
        Self(self.0.clone(), Commit::StreamingText)
    }

    /// After all schema and index work. SQLite commits complete WAL transactions,
    /// syncs before checkpointing, and includes these frames in the next FULL sync.
    pub fn begin<'a>(&self, db: &'a mut Connection) -> rusqlite::Result<rusqlite::Transaction<'a>> {
        db.pragma_update(None, "synchronous", match self.1 {
            Commit::StreamingText => "NORMAL",
            Commit::Full => "FULL",
        })?;
        db.transaction()
    }

    fn sync_parent(&self, path: &Path) -> io::Result<()> {
        let folder = crate::files::parent(path)?;
        let mut sealed = self.0.sealed.lock().unwrap_or_else(|e| e.into_inner());
        let now = std::time::SystemTime::now();
        let current = crate::files::file_stamp(folder)
            .ok()
            .flatten()
            .map(|stamp| (folder.to_owned(), stamp));
        if current.is_some() && current == *sealed {
            // No name in the directory changed since it was sealed, nor the directory's own: the
            // database and its WAL are the ones the disk keeps. The commit flushes the WAL itself.
            return Ok(());
        }
        *sealed = None;
        crate::files::sync_parent(path)?;
        // (A change in the same tick of the clock wouldn't show: sealed again next time.)
        *sealed = current.filter(|(_, stamp)| stamp.predates_scan(now));
        Ok(())
    }
}

/// `path` and the files SQLite has beside it are only this account's: made so, or restricted where an
/// older version left them open. (SQLite gives those it makes the access of the database.)
fn restrict(path: &Path) -> io::Result<()> {
    platform::private_from_the_start(path)?;
    for end in ["-wal", "-shm"] {
        let file = beside(path, end);
        if file.try_exists()? {
            platform::private_from_the_start(&file)?;
        }
    }
    Ok(())
}

/// Recheck the current schema, busy limit and publication even on a reused connection.
pub fn open_wal_in_batch(
    path: &Path,
    busy: Duration,
    family: &str,
    steps: &[fn(&Connection) -> rusqlite::Result<()>],
    batch: Option<&WalBatch>,
) -> Result<Connection, Error> {
    open_for_schema(path, busy, family, steps, steps.len() as u32, batch, None)
}

/// `open_wal_in_batch`, of a database that its owner takes on from the last of `steps` by itself, up
/// to version `newest`: it's opened as it is.
pub fn open_wal_up_to(
    path: &Path,
    busy: Duration,
    family: &str,
    steps: &[Step],
    newest: u32,
    batch: Option<&WalBatch>,
) -> Result<Connection, Error> {
    open_for_schema(path, busy, family, steps, newest, batch, None)
}

fn open_for_schema(
    path: &Path,
    busy: Duration,
    family: &str,
    steps: &[Step],
    newest: u32,
    batch: Option<&WalBatch>,
    page_size: Option<u32>,
) -> Result<Connection, Error> {
    // (Where a disk keeps no access of its own, or the file is another's, it's opened as it is.)
    let _ = restrict(path);
    let writer = batch.and_then(|batch| batch.take_writer(path));
    let reused = writer.is_some();
    let mut connection = if let Some(db) = writer {
        db.busy_timeout(busy)?;
        db
    } else {
        let db = connect(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
            busy,
        )?;
        // This only takes effect on an empty file, before the first transaction.
        if let Some(bytes) = page_size {
            db.pragma_update(None, "page_size", bytes)?;
        }
        db
    };
    settle_the_disk(&connection)?;
    let current = steps.len() as u32;
    let transaction =
        connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let from: i64 = transaction.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let version = format::check_version(family, Some(&Value::from(from)), 0, newest)?;
    for step in steps.iter().skip(version as usize) {
        step(&transaction)?;
    }
    if version < current {
        transaction.pragma_update(None, "user_version", current)?;
    }
    transaction.commit()?;
    let mode: String = connection.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(Error::Journal {
            path: path.into(),
            mode,
        });
    }
    crate::declarations::kept::opened(path, &connection)?;
    // WAL mode was verified above; do not depend on a build-time default.
    let synchronous: i64 = connection.pragma_query_value(None, "synchronous", |row| row.get(0))?;
    if synchronous < 2 {
        return Err(io::Error::other("SQLite writer is not synchronous FULL").into());
    }
    match batch {
        // The same open file under its reader lease, with unchanged database,
        // WAL and shared memory stamps. A sibling's rename needs no new seal here.
        Some(_) if reused => {}
        Some(batch) => batch.sync_parent(path)?,
        None => crate::files::sync_parent(path)?,
    }
    Ok(connection)
}

/// A database made of what's kept elsewhere, so it can be made again at any time: only this user
/// can read it, and one that's damaged or another version's is begun anew. What's deleted in it is
/// overwritten. It reaches the disk as its log is folded into it: after a power cut the last
/// changes may be missing, and are read again.
///
/// Several may open the same one at once, in this process or another: they share its lock file, and
/// one that finds it missing, damaged or another version's makes it with that lock to itself. (To
/// remove or replace the file under someone who's opening it can end this process: SQLite then cuts
/// short the memory the other has mapped. And a new file's switch to WAL waits for no one.)
pub fn open_derived(path: &Path, busy: Duration, version: u32, schema: &str) -> Result<Connection, Error> {
    if !path.try_exists()? { crate::files::private_folder(crate::files::parent(path)?)?; }
    let open = |make| match derived(path, busy, version, make) {
        Err(Error::Sql(error) | Error::Open { source: error, .. }) if is_damaged(&error) => Ok(None),
        opened => opened,
    };
    {
        let _opening = locks::shared_file_lock_within(&beside(path, ".lock"), TURN)?;
        if let Some(db) = open(None)? { return Ok(db); }
    }
    let _alone = locks::file_lock_within(&beside(path, ".lock"), TURN)?;
    // (Another may have made it since.)
    if let Some(db) = open(Some(schema))? { return Ok(db); }
    remove_derived(path)?;
    derived(path, busy, version, Some(schema))?.ok_or_else(|| io::Error::other("A new database has another version.").into())
}

/// How long one waits for others to have opened a derived database, or begun it anew.
const TURN: Duration = Duration::from_secs(10);

/// Removes the derived database that `db` has open, found damaged as it was read, so the next to open
/// it begins it anew. One that another has begun anew since stays.
pub fn remove_damaged(path: &Path, db: Connection) -> io::Result<()> {
    let _alone = locks::file_lock_within(&beside(path, ".lock"), TURN)?;
    let mut moved: std::ffi::c_int = 0;
    // SAFETY: the connection is open, and this only sets that one C int. (Windows doesn't know it,
    // and there a file that's open can't be removed.)
    unsafe { ffi::sqlite3_file_control(db.handle(), c"main".as_ptr(), ffi::SQLITE_FCNTL_HAS_MOVED, (&raw mut moved).cast()) };
    drop(db);
    if moved == 0 { remove_derived(path)?; }
    Ok(())
}

/// Whether the file itself is what's wrong, not what was asked of it.
pub fn is_damaged(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
    )
}

/// `path` and SQLite's files beside it, its connections closed.
pub fn remove_derived(path: &Path) -> io::Result<()> {
    for end in ["-wal", "-shm", ""] {
        match std::fs::remove_file(beside(path, end)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

/// None: another version's, or not made yet. With `make`, its tables, a new one is made.
fn derived(path: &Path, busy: Duration, version: u32, make: Option<&str>) -> Result<Option<Connection>, Error> {
    if !path.try_exists()? {
        if make.is_none() { return Ok(None); }
        // (An empty file is a new database. SQLite gives the files beside it the same access.)
        crate::files::write_secret(path, b"")?;
    }
    let mut db = connect(path, OpenFlags::SQLITE_OPEN_READ_WRITE, busy)?;
    let made = |db: &Connection| db.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0));
    let kept = made(&db)?;
    if kept != version && (kept != 0 || make.is_none()) {
        return Ok(None);
    }
    db.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))?;
    db.pragma_update(None, "synchronous", "NORMAL")?;
    if cfg!(target_os = "macos") {
        db.pragma_update(None, "checkpoint_fullfsync", true)?;
    }
    db.query_row("PRAGMA secure_delete=ON", [], |_| Ok(()))?;
    if let Some(schema) = make && kept != version {
        // Whether it's still to be made is known only with the write lock: a Kuvo from before the lock file may just have.
        let making = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if made(&making)? != version {
            if !making.query_row("SELECT NOT EXISTS(SELECT 1 FROM sqlite_master)", [], |row| row.get(0))? {
                return Ok(None);
            }
            making.execute_batch(schema)?;
            making.pragma_update(None, "user_version", version)?;
        }
        making.commit()?;
    }
    empty_log(&db)?;
    crate::declarations::kept::opened(path, &db)?;
    Ok(Some(db))
}

/// Folds the log into the database and empties it, so nothing deleted is left there. False: another
/// process was reading it.
pub fn empty_log(db: &Connection) -> rusqlite::Result<bool> {
    db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| Ok(row.get::<_, i64>(0)? == 0))
}

fn connect(path: &Path, flags: OpenFlags, busy: Duration) -> Result<Connection, Error> {
    let db = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(
        |source| Error::Open {
            path: path.into(),
            source,
        },
    )?;
    db.busy_timeout(busy)?;
    Ok(db)
}

pub const INSIGHTS_BUSY: Duration = Duration::from_secs(3);

/// Open a private staged copy for a move. The engine still owns its schema.
pub fn open_for_move(path: &Path, busy: Duration) -> Result<Connection, Error> {
    let connection = connect(path, OpenFlags::SQLITE_OPEN_READ_WRITE, busy)?;
    connection.pragma_update(None, "trusted_schema", false)?;
    Ok(connection)
}

pub type Step = fn(&Connection) -> rusqlite::Result<()>;

/// What a small database of Kuvo's own keeps, and where in a home.
pub trait Schema: Send + Sync + 'static {
    const FILE: &'static str;
    const FAMILY: &'static str;
    const STEPS: &'static [Step];
    const PAGE_SIZE: Option<u32> = None;
    /// Its tables, on any connection: inside `Database::write` all of it is one transaction.
    type Tables<'a>;
    fn tables(db: &Connection) -> Self::Tables<'_>;
}

const SCHEMA_BUSY: Duration = Duration::from_secs(3);

/// The running Kuvo's one connection to a database of its own, opened when it's first used. It's
/// the only one that writes there.
pub struct Database<S> {
    path: PathBuf,
    connection: Mutex<Option<Connection>>,
    changes: tokio::sync::watch::Sender<u64>,
    schema: PhantomData<S>,
}

static OPEN: LazyLock<Mutex<HashMap<PathBuf, Weak<dyn Any + Send + Sync>>>> = LazyLock::new(Default::default);

fn guard<T>(kept: &Mutex<T>) -> MutexGuard<'_, T> {
    kept.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<S: Schema> Database<S> {
    /// The same one for everything in this program that uses `home`.
    pub fn of(home: &Path) -> Arc<Self> {
        Self::at(home.join(S::FILE))
    }

    pub fn at(path: PathBuf) -> Arc<Self> {
        let mut open = guard(&OPEN);
        if let Some(database) = open.get(&path).and_then(Weak::upgrade).and_then(|database| database.downcast().ok()) {
            return database;
        }
        open.retain(|_, database| database.strong_count() > 0);
        let database = Arc::new(Self { path: path.clone(), connection: Mutex::new(None), changes: Default::default(), schema: PhantomData });
        let kept: Arc<dyn Any + Send + Sync> = database.clone();
        open.insert(path, Arc::downgrade(&kept));
        database
    }

    pub fn read<T, E: From<Error>>(&self, read: impl FnOnce(&S::Tables<'_>) -> Result<T, E>) -> Result<T, E> {
        let mut kept = guard(&self.connection);
        read(&S::tables(self.connected(&mut kept)?))
    }

    /// All that `write` does is saved together once it answers, or none of it.
    pub fn write<T, E: From<Error>>(&self, write: impl FnOnce(&S::Tables<'_>) -> Result<T, E>) -> Result<T, E> {
        let mut kept = guard(&self.connection);
        let done = crate::attachment_changes::saving(|| {
            let transaction = self.connected(&mut kept)?
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(Error::from)?;
            let done = write(&S::tables(&transaction))?;
            // (Another Kuvo reads it after it claims the home: none of this comes after that.)
            crate::fence::check().map_err(Error::from)?;
            #[cfg(debug_assertions)]
            stop_for_test(S::FILE, "before-commit");
            transaction.commit().map_err(Error::from)?;
            #[cfg(debug_assertions)]
            stop_for_test(S::FILE, "after-commit");
            Ok(done)
        });
        if done.is_err() {
            // (A failed commit leaves nothing to go on from: the next use opens it afresh.)
            *kept = None;
        } else {
            self.changed();
        }
        done
    }

    pub fn folder(&self) -> &Path {
        self.path.parent().unwrap_or(&self.path)
    }

    /// Release the owner's handle and prevent it reopening while moving
    /// a damaged database aside. The caller excludes other writers.
    pub(crate) fn while_closed<T>(&self, f: impl FnOnce() -> T) -> T {
        let mut kept = guard(&self.connection);
        *kept = None;
        f()
    }

    /// Told after each change saved here.
    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changes.subscribe()
    }

    /// Something it's read with changed elsewhere.
    pub fn changed(&self) {
        self.changes.send_modify(|count| *count = count.wrapping_add(1));
    }

    fn connected<'a>(&self, kept: &'a mut Option<Connection>) -> Result<&'a mut Connection, Error> {
        if kept.is_none() {
            crate::files::create_private_dirs(crate::files::parent(&self.path)?)?;
            *kept = Some(open_for_schema(
                &self.path, SCHEMA_BUSY, S::FAMILY, S::STEPS, S::STEPS.len() as u32, None, S::PAGE_SIZE,
            )?);
        }
        Ok(kept.as_mut().expect("just opened"))
    }

    /// Reads a home's as it was last saved, whether or not Kuvo runs there. None: it has none, or
    /// it's just being made: its version is 0 until its tables are there, as both are saved together.
    pub fn saved<T, E: From<Error>>(home: &Path, read: impl FnOnce(&S::Tables<'_>) -> Result<T, E>) -> Result<Option<T>, E> {
        let path = home.join(S::FILE);
        if !path.try_exists().map_err(Error::from)? {
            return Ok(None);
        }
        let connection = open_saved(&path, SCHEMA_BUSY)?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0)).map_err(Error::from)?;
        if format::check_version(S::FAMILY, Some(&Value::from(version)), 1, S::STEPS.len() as u32).map_err(Error::from)? == 0 {
            return Ok(None);
        }
        let transaction = connection.unchecked_transaction().map_err(Error::from)?;
        read(&S::tables(&transaction)).map(Some)
    }
}

/// Ends this process at a named point of a save, as a crash would, where a test asks for it:
/// `KUVO_TEST_DATABASE_STOP=<file's name>:<point>:<how many times it's reached first>`. A file
/// that's written whole stops as `<its folder's name>:draft`, before it has its own name.
#[cfg(debug_assertions)]
pub(crate) fn stop_for_test(file: &str, point: &str) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static ASKED: LazyLock<Option<(String, usize)>> = LazyLock::new(|| {
        let asked = std::env::var("KUVO_TEST_DATABASE_STOP").ok()?;
        let (point, times) = asked.rsplit_once(':')?;
        Some((point.to_owned(), times.parse().ok()?))
    });
    static REACHED: AtomicUsize = AtomicUsize::new(0);
    if let Some((wanted, times)) = &*ASKED
        && wanted.split_once(':').is_some_and(|(name, at)| at == point && file.ends_with(name))
        && REACHED.fetch_add(1, Ordering::SeqCst) == *times
    {
        std::process::abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two that both read a damaged one: the second must not remove what the first began anew.
    #[cfg(unix)]
    #[test]
    fn a_derived_database_begun_anew_stays_when_another_finds_the_old_one_damaged() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("derived.db");
        let open = || open_derived(&path, Duration::from_secs(3), 1, "CREATE TABLE kept (id INTEGER)").unwrap();
        let (first, second) = (open(), open());
        remove_damaged(&path, first).unwrap();
        let anew = open();
        anew.execute("INSERT INTO kept VALUES (7)", []).unwrap();
        remove_damaged(&path, second).unwrap();
        anew.execute("INSERT INTO kept VALUES (8)", []).unwrap();
        drop(anew);
        assert_eq!(open().query_row("SELECT sum(id) FROM kept", [], |row| row.get::<_, i64>(0)).unwrap(), 15);
    }

    #[test]
    fn what_another_wrote_since_keeps_its_own_time() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("database");
        std::fs::write(&path, "folded").unwrap();
        let written = || std::fs::metadata(&path).unwrap().modified().unwrap();
        let (closed, last) = (SystemTime::now() + Duration::from_secs(60), SystemTime::now() - Duration::from_secs(3600));
        platform::set_modified(&path, closed + Duration::from_secs(1)).unwrap();
        let since = written();
        put_back_time(&path, last, closed);
        assert_eq!(written(), since, "a write after the log was folded in");
        put_back_time(&path, last, closed + Duration::from_secs(5));
        assert!(written() <= last, "nothing wrote since");
    }
}
