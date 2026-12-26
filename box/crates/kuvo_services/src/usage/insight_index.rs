//! The index's connection. Kept open from one use to the next: opening it anew makes its log again,
//! which waits for the disk each time, and a turn uses it some twenty times.
use super::*;

/// The connection nothing uses now.
pub(super) type Idle = Arc<Mutex<Option<Opened>>>;

pub(super) struct Opened {
    db: Connection,
    /// The file it's on.
    file: Option<u64>,
}

fn file_at(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok().map(|info| kuvo_os::files::inode(&info))
}

impl Opened {
    /// Whether it's on the file at `path`, which may have moved, gone or been replaced since. (By
    /// name: SQLite may give the folder another way. Both are in the same one.)
    fn is_at(&self, path: &Path) -> bool {
        self.db.path().is_some_and(|open| Path::new(open).file_name() == path.file_name())
            && self.file.is_some() && self.file == file_at(path)
    }
}

/// The index, as long as it's used: its connection is kept for the next use after.
pub(super) struct Index {
    db: Option<Opened>,
    idle: Idle,
}

impl Index {
    /// `open`: opens it anew, where no connection to `path` is kept.
    pub(super) fn take(idle: &Idle, path: &Path, open: impl FnOnce() -> Result<Connection>) -> Result<Self> {
        let kept = idle.lock().expect("insights index").take().filter(|kept| kept.is_at(path));
        let db = match kept {
            Some(db) => db,
            None => {
                let db = open()?;
                Opened { db, file: file_at(path) }
            }
        };
        Ok(Self { db: Some(db), idle: idle.clone() })
    }

    pub(super) fn is_at(&self, path: &Path) -> bool {
        self.db.as_ref().is_some_and(|open| open.is_at(path))
    }

    /// Closes it: its file is about to go.
    pub(super) fn close(mut self) {
        self.db = None;
    }
}

impl std::ops::Deref for Index {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.db.as_ref().expect("an open index").db
    }
}

impl std::ops::DerefMut for Index {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.db.as_mut().expect("an open index").db
    }
}

impl Drop for Index {
    fn drop(&mut self) {
        // (Not one left in the middle of something: it's opened anew.)
        let Some(db) = self.db.take().filter(|open| open.db.is_autocommit()) else { return };
        let mut idle = self.idle.lock().expect("insights index");
        if idle.is_none() {
            *idle = Some(db);
        }
    }
}
