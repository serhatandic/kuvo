//! Between two commits of the same turn, keep SQLite's open WAL. The conversation
//! lock still covers each write, including taking and returning the connection.
//! There is no transaction or conversation lock held while the agent is thinking.

use super::{AgentIndex, Batch, WalBatch, transcript_lease};
use crate::files::{FileStamp, file_stamp};
use rusqlite::Connection;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, Weak},
    thread,
    time::{Duration, Instant},
};

// At most 32 extra open files per process (database, WAL, shared memory and reader lease).
const LIMIT: usize = 8;
const IDLE: Duration = Duration::from_secs(3);

struct Writer {
    turn: Weak<Batch>,
    path: PathBuf,
    files: [FileStamp; 3],
    until: Instant,
    db: AgentIndex,
}

// A different writer may have changed the database between our commits. If
// identity or contents are uncertain, do the normal open, including recovery.
fn files(path: &Path) -> Option<[FileStamp; 3]> {
    let beside = |suffix: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        file_stamp(Path::new(&name)).ok().flatten()
    };
    Some([beside("")?, beside("-wal")?, beside("-shm")?])
}

struct Idle {
    writers: Vec<Writer>,
    running: bool,
}

fn idle() -> MutexGuard<'static, Idle> {
    static IDLE_WRITERS: Mutex<Idle> = Mutex::new(Idle { writers: Vec::new(), running: false });
    IDLE_WRITERS.lock().unwrap_or_else(|e| e.into_inner())
}

impl Idle {
    fn keep(&mut self, writer: Writer) {
        if self.writers.len() == LIMIT {
            self.writers.remove(0);
        }
        self.writers.push(writer);
    }

    fn expire(&mut self, now: Instant) -> Option<Duration> {
        self.writers.retain(|w| w.until > now);
        self.writers.first().map(|w| w.until - now)
    }
}

// One timer for this process while there are writers. Entries are in expiry
// order. Removing one can only make the next wake earlier than necessary.
fn expire() {
    loop {
        let mut pool = idle();
        let Some(delay) = pool.expire(Instant::now()) else {
            pool.running = false;
            return;
        };
        drop(pool);
        thread::sleep(delay);
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        idle().writers.retain(|w| !std::ptr::eq(w.turn.as_ptr(), self));
    }
}

/// Before branching, exporting, rewriting or retiring this conversation.
/// Retirement also drains other processes via the normal reader lease.
pub fn close_progress(folder: &Path) {
    idle().writers.retain(|w| w.path.parent() != Some(folder));
}

impl WalBatch {
    pub fn finish(&self) {
        idle().writers.retain(|w| w.turn.as_ptr() != Arc::as_ptr(&self.0));
    }

    pub(super) fn take_writer(&self, path: &Path) -> Option<Connection> {
        let mut pool = idle();
        let at = pool.writers.iter().position(|w| w.path == path)?;
        let writer = pool.writers.remove(at);
        drop(pool);
        if writer.turn.as_ptr() == Arc::as_ptr(&self.0)
            && writer.until > Instant::now()
            && files(path).as_ref() == Some(&writer.files)
        {
            Some(writer.db.connection)
        } else {
            None
        }
    }

    /// Only after a successful commit that would otherwise close without
    /// checkpointing. If we cannot protect the handle, just close it as usual.
    pub fn keep_progress(&self, path: &Path, db: Connection) {
        let Some(folder) = path.parent() else { return };
        let Ok(lease) = transcript_lease(folder).and_then(|p| crate::locks::try_shared_file_lock(&p)) else { return };
        let Some(files) = files(path) else { return };
        let mut pool = idle();
        if !pool.running {
            if thread::Builder::new().name("transcript-idle".into()).spawn(expire).is_err() {
                return;
            }
            pool.running = true;
        }
        pool.keep(Writer {
            turn: Arc::downgrade(&self.0),
            path: path.to_owned(),
            files,
            until: Instant::now() + IDLE,
            db: AgentIndex { connection: db, _lease: lease },
        });
    }
}

#[test]
fn a_cut_between_text_and_a_finished_step_can_only_lose_unfinished_text() {
    use std::fs;
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("transcript");
    let wal = home.path().join("transcript-wal");
    let batch = WalBatch::default();
    let mut db = super::open_wal_in_batch(&path, IDLE, "test", &[|db| {
        db.execute_batch("CREATE TABLE message (body TEXT)")
    }], Some(&batch)).unwrap();
    // Leave SQLite's real WAL untouched. A process stop leaves all committed frames,
    // a power cut may leave just those through the last FULL commit. Recover each
    // copy without its shared memory and let SQLite decide what is readable.
    let recover = |length: usize| {
        let copy = tempfile::tempdir().unwrap();
        let db = copy.path().join("copy");
        fs::copy(&path, &db).unwrap();
        fs::write(copy.path().join("copy-wal"), &fs::read(&wal).unwrap()[..length]).unwrap();
        Connection::open(db).unwrap()
            .query_row("SELECT group_concat(body, '/') FROM message ORDER BY rowid", [], |r| r.get::<_, String>(0)).unwrap()
    };
    let mut through = 0;
    for (body, full) in [("sent", true), ("words", false), ("step", true), ("next", false)] {
        let save = if full { batch.clone() } else { batch.streaming_text() };
        let tx = save.begin(&mut db).unwrap();
        let sync: i64 = tx.pragma_query_value(None, "synchronous", |r| r.get(0)).unwrap();
        assert_eq!(sync, if full { 2 } else { 1 });
        tx.execute("INSERT INTO message VALUES (?)", [body]).unwrap();
        tx.commit().unwrap();
        let len = fs::metadata(&wal).unwrap().len() as usize;
        if full {
            through = len;
        } else {
            let kept = if body == "words" { "sent" } else { "sent/words/step" };
            assert_eq!(recover(through), kept);
            assert_eq!(recover(len - 1), kept);
            assert_eq!(recover(len), format!("{kept}/{body}"));
        }
    }
}

#[test]
fn progress_writers_are_bounded_and_expire_without_another_write() {
    let root = tempfile::tempdir().unwrap();
    let mut pool = Idle { writers: Vec::new(), running: false };
    let now = Instant::now();
    for i in 0..=LIMIT {
        let path = root.path().join(i.to_string());
        let lease = crate::locks::try_shared_file_lock(&path).unwrap();
        let stamp = file_stamp(&path).unwrap().unwrap();
        pool.keep(Writer {
            turn: Weak::new(),
            path,
            files: std::array::from_fn(|_| stamp.clone()),
            until: now + IDLE,
            db: AgentIndex { connection: Connection::open_in_memory().unwrap(), _lease: lease },
        });
    }
    assert_eq!(pool.writers.len(), LIMIT);
    assert!(crate::locks::try_file_lock(&root.path().join("0")).is_ok());
    assert_eq!(pool.expire(now), Some(IDLE));
    assert_eq!(pool.expire(now + IDLE), None);
    assert!(pool.writers.is_empty());
}
