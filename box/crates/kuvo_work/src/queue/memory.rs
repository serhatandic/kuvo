//! The queue's files (`queues`, and the read copy's `copy/queues`) as this program last read them,
//! kept in memory: one copy for every reader and writer here, so a change reads and writes the
//! files it changes, not every item (#5701: a main's 1,480 items were read three or four times for
//! each change, under the queue's lock).
//!
//! A file is read again only once it changed. Outside a hold of the queue's lock each file's stamp
//! says so. While this program holds the lock no other program writes the queue, so what was
//! checked once in a hold stays true until it's let go: but for the files this program writes
//! itself, which it notes as it writes them (`written`), and for anything written without saying
//! which file (`store::wrote`), after which each file's stamp is checked again.

use super::store::Error;
use kuvo_store::files::{self, FileStamp};
use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet, HashMap},
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

/// What was read from one file: kept as the reader made it (a header, an item).
pub(super) type Read = Arc<dyn Any + Send + Sync>;

/// One folder of queue files.
#[derive(Default)]
struct Folder {
    /// Its `.json` files, as listed, with what was read from each.
    files: BTreeMap<OsString, Kept>,
    /// When it was last listed and each file's stamp checked: the hold of the queue's lock it was
    /// in and the unnamed writes made by then. Trusted, but for `written`, until either moves on.
    checked: Option<(u64, u64)>,
    /// The folder itself when checked: one put in its place (a copy taken over) is listed again.
    identity: Option<(u64, u128)>,
    /// Files this program wrote or removed since it was checked.
    written: BTreeSet<OsString>,
    /// Counts each change to what's kept: what's made of it is made again only after one.
    version: u64,
}

#[derive(Clone, Default)]
struct Kept {
    stamp: Option<FileStamp>,
    read: Option<Read>,
}

static FOLDERS: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<Folder>>>>> = LazyLock::new(Default::default);

/// The holds of the queue's lock this program has now, by queue folder (`run/work-queue`).
static HOLDS: LazyLock<Mutex<HashMap<PathBuf, u64>>> = LazyLock::new(Default::default);
static NEXT_HOLD: AtomicU64 = AtomicU64::new(1);

/// Writes to queue folders that didn't say which files they changed.
static UNNAMED: AtomicU64 = AtomicU64::new(0);

fn folder(path: &Path) -> Arc<Mutex<Folder>> {
    FOLDERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).entry(path.to_owned()).or_default().clone()
}

fn lock(folder: &Mutex<Folder>) -> std::sync::MutexGuard<'_, Folder> {
    folder.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// This program took the queue's lock at `root`: until `release`, nothing else writes there.
pub(super) fn hold(root: &Path) -> u64 {
    let hold = NEXT_HOLD.fetch_add(1, Ordering::AcqRel);
    HOLDS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(root.to_owned(), hold);
    hold
}

/// This program let go of the queue's lock at `root`.
pub(super) fn release(root: &Path, hold: u64) {
    let mut holds = HOLDS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if holds.get(root) == Some(&hold) {
        holds.remove(root);
    }
}

/// The hold of the queue's lock that covers `folder` now.
fn held(folder: &Path) -> Option<u64> {
    let holds = HOLDS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    holds.iter().find(|(root, _)| folder.starts_with(root)).map(|(_, hold)| *hold)
}

/// Files of a queue folder this program wrote or removed: read again.
pub(super) fn written<'a>(paths: impl IntoIterator<Item = &'a Path>) {
    let mut by_folder: BTreeMap<&Path, Vec<&OsStr>> = BTreeMap::new();
    for path in paths {
        if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
            by_folder.entry(parent).or_default().push(name);
        }
    }
    for (parent, names) in by_folder {
        let Some(kept) = FOLDERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(parent).cloned() else {
            continue;
        };
        let mut kept = lock(&kept);
        kept.written.extend(names.into_iter().map(OsStr::to_owned));
        kept.version += 1;
    }
}

/// Queue files were written without saying which: each is checked again.
pub(super) fn unnamed() {
    UNNAMED.fetch_add(1, Ordering::AcqRel);
}

/// `folder`'s `.json` files, sorted, as they are now; and its version, which moves on with any
/// change to them (or to what's read of them).
pub(super) fn list(folder: &Path) -> Result<(Vec<PathBuf>, u64), Error> {
    let kept = self::folder(folder);
    let mut kept = lock(&kept);
    check(folder, &mut kept)?;
    Ok((kept.files.keys().map(|name| folder.join(name)).collect(), kept.version))
}

/// What `read` makes of the file at `path` (one `list` gave), read again only if it changed.
/// `read` gives `None` for a file that isn't there: that's never kept.
pub(super) fn read<T: Any + Send + Sync>(
    path: &Path,
    read: impl FnOnce() -> Result<Option<T>, Error>,
) -> Result<Option<Arc<T>>, Error> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return read().map(|read| read.map(Arc::new));
    };
    let kept = folder(parent);
    let mut folder = lock(&kept);
    let written = folder.written.contains(name);
    let was = folder.files.get(name).cloned().unwrap_or_default();
    // (Its stamp from before it's read: a change while reading shows as a new stamp next time.)
    let stamp = match &was.stamp {
        Some(stamp) if trusted(parent, &folder) && !written => Some(stamp.clone()),
        _ => files::file_stamp(path)?,
    };
    if !written
        && was.stamp.is_some()
        && was.stamp == stamp
        && let Some(made) = was.read.clone().and_then(|made| made.downcast::<T>().ok())
    {
        return Ok(Some(made));
    }
    // (Read under the folder's own lock: two readers of a file just changed read it once.)
    let Some(made) = read()?.map(Arc::new) else {
        if folder.files.remove(name).is_some() {
            folder.version += 1;
        }
        return Ok(None);
    };
    // (Read for the first time as it was listed, it's no change.)
    if written || was.stamp != stamp || was.read.is_some() {
        folder.version += 1;
    }
    folder.written.remove(name);
    folder.files.insert(name.to_owned(), Kept { stamp, read: Some(made.clone()) });
    Ok(Some(made))
}

fn trusted(path: &Path, folder: &Folder) -> bool {
    folder.checked.is_some_and(|(hold, unnamed)| {
        Some(hold) == held(path) && unnamed == UNNAMED.load(Ordering::Acquire)
    })
}

/// Brings `folder`'s list up to date: the whole of it, unless it's trusted, then only what this
/// program wrote there.
fn check(path: &Path, folder: &mut Folder) -> Result<(), Error> {
    let identity = files::file_stamp(path)?.map(|stamp| (stamp.device, stamp.file));
    if trusted(path, folder) && identity == folder.identity {
        for name in std::mem::take(&mut folder.written) {
            let stamp = files::file_stamp(&path.join(&name))?;
            match stamp {
                None => {
                    folder.files.remove(&name);
                }
                Some(stamp) => {
                    // (Read again when next asked for.)
                    folder.files.insert(name, Kept { stamp: Some(stamp), read: None });
                }
            }
            folder.version += 1;
        }
        return Ok(());
    }
    let hold = held(path);
    let unnamed = UNNAMED.load(Ordering::Acquire);
    let mut names = files::list_checked(path)?;
    names.retain(|name| name.to_str().is_some_and(|name| name.ends_with(".json")));
    let mut files = BTreeMap::new();
    let mut changed = names.len() != folder.files.len();
    for name in names {
        let stamp = files::file_stamp(&path.join(&name))?;
        let Some(stamp) = stamp else { continue };
        let kept = folder.files.remove(&name).filter(|kept| {
            kept.stamp.as_ref() == Some(&stamp) && !folder.written.contains(&name)
        });
        changed |= kept.is_none();
        files.insert(name, kept.unwrap_or(Kept { stamp: Some(stamp), read: None }));
    }
    if changed || !folder.files.is_empty() {
        folder.version += 1;
    }
    folder.files = files;
    folder.written.clear();
    folder.identity = identity;
    folder.checked = hold.map(|hold| (hold, unnamed));
    Ok(())
}
