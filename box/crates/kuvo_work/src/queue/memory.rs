//! The queue's files (`queues`, and the read copy's `copy/queues`) as this program last read them,
//! kept in memory: one copy for every reader and writer here, so a change reads and writes the
//! files it changes, not every item (#5701: a main's 1,480 items were read three or four times for
//! each change, under the queue's lock).
//!
//! A directory stamp detects atomic replacement, but not in-place damage or permission changes.
//! Check file stamps before returning a cached snapshot and before taking the writer
//! lock, then validate the directory stamp under it. A competing publication while we waited
//! invalidates that check. Within the hold only our own named writes need checking again.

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
    time::SystemTime,
};

#[cfg(test)]
thread_local! {
    pub(super) static DIRECTORY_CLOCK: std::cell::Cell<Option<i128>> = const { std::cell::Cell::new(None) };
    pub(super) static STAMPS_HELD: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn scan_start() -> SystemTime {
    #[cfg(test)]
    if DIRECTORY_CLOCK.get().is_some() {
        return SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1);
    }
    SystemTime::now()
}

fn directory_stamp(path: &Path) -> std::io::Result<Option<FileStamp>> {
    let stamp = files::file_stamp(path)?;
    #[cfg(test)]
    if let Some(now) = DIRECTORY_CLOCK.get() {
        return Ok(stamp.map(|mut stamp| {
            stamp.modified_ns = now;
            stamp.changed_ns = now;
            stamp
        }));
    }
    Ok(stamp)
}

fn item_stamp(path: &Path) -> std::io::Result<Option<FileStamp>> {
    #[cfg(test)]
    if held(path).is_some() {
        STAMPS_HELD.set(STAMPS_HELD.get() + 1);
    }
    files::file_stamp(path)
}

/// What was read from one file: kept as the reader made it (a header, an item).
pub(super) type Read = Arc<dyn Any + Send + Sync>;

/// One folder of queue files.
#[derive(Default)]
struct Folder {
    /// Its `.json` files, as listed, with what was read from each.
    files: BTreeMap<OsString, Kept>,
    /// The writer hold that checked this folder, cleared by unnamed writes.
    checked: Option<u64>,
    /// Only a listing made after the directory stamp's clock tick can be
    /// reused across writer holds. Aging a suspect listing cannot repair it.
    prepared: Option<(FileStamp, u64)>,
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
struct Hold {
    id: u64,
    changed: bool,
}
static HOLDS: LazyLock<Mutex<HashMap<PathBuf, Hold>>> = LazyLock::new(Default::default);

/// Order the beginning of each writer's preparation and each file scan.
/// Only a scan begun during this preparation can save the writer a second scan.
pub(super) fn sequence() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn folder(path: &Path) -> Arc<Mutex<Folder>> {
    FOLDERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).entry(path.to_owned()).or_default().clone()
}

fn lock(folder: &Mutex<Folder>) -> std::sync::MutexGuard<'_, Folder> {
    folder.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// This program took the queue's lock at `root`: until `release`, nothing else writes there.
pub(super) fn hold(root: &Path, id: u64) {
    HOLDS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(root.to_owned(), Hold { id, changed: false });
}

/// This program let go of the queue's lock at `root`.
pub(super) fn release(root: &Path, hold: u64) -> bool {
    let mut holds = HOLDS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if holds.get(root).is_some_and(|entry| entry.id == hold) {
        return holds.remove(root).is_some_and(|entry| entry.changed);
    }
    false
}

/// Wake subscribers once the entire change is committed and the lock is free.
pub(super) fn defer_notice(path: &Path) -> bool {
    let mut holds = HOLDS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some((_, entry)) = holds.iter_mut().find(|(root, _)| path.starts_with(root)) else {
        return false;
    };
    entry.changed = true;
    true
}

/// The hold of the queue's lock that covers `folder` now.
fn held(folder: &Path) -> Option<u64> {
    let holds = HOLDS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    holds.iter().find(|(root, _)| folder.starts_with(root)).map(|(_, hold)| hold.id)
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
        kept.prepared = None;
        kept.written.extend(names.into_iter().map(OsStr::to_owned));
        kept.version += 1;
    }
}

/// Invalidate this queue's listings under the same mutex as a scan.
pub(super) fn unnamed(root: &Path) {
    let affected: Vec<_> = FOLDERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter().filter(|(path, _)| path.starts_with(root))
        .map(|(_, kept)| kept.clone()).collect();
    for kept in affected {
        let mut folder = lock(&kept);
        folder.checked = None;
        folder.prepared = None;
    }
}

/// Check the pre-lock scan without starting a new scan or waiting for
/// one under the writer lock. A failed check leaves the snapshot unused.
pub(super) fn confirm(path: &Path, version: u64, preparing: u64) -> Result<bool, Error> {
    let kept = folder(path);
    let Ok(mut folder) = kept.try_lock() else { return Ok(false) };
    let Some((stamp, scanned)) = &folder.prepared else { return Ok(false) };
    if folder.version != version || *scanned <= preparing || !folder.written.is_empty()
        || directory_stamp(path)?.as_ref() != Some(stamp)
    {
        return Ok(false);
    }
    folder.checked = Some(preparing);
    Ok(true)
}

pub(super) fn version(path: &Path) -> Result<u64, Error> {
    let kept = folder(path);
    let mut kept = lock(&kept);
    check(path, &mut kept, Check::Snapshot)?;
    Ok(kept.version)
}

/// The item files for one owner form a contiguous range in the sorted listing.
pub(super) fn items(path: &Path, owner: &str) -> Result<Vec<PathBuf>, Error> {
    let kept = folder(path);
    let mut kept = lock(&kept);
    check(path, &mut kept, Check::Names)?;
    let prefix = format!("{owner}~");
    Ok(kept.files.range(OsString::from(&prefix)..)
        .take_while(|(name, _)| name.to_str().is_some_and(|name| name.starts_with(&prefix)))
        .map(|(name, _)| path.join(name))
        .collect())
}

/// `folder`'s `.json` files, sorted, as they are now; and its version, which moves on with any
/// change to them (or to what's read of them).
pub(super) fn list(folder: &Path) -> Result<(Vec<PathBuf>, u64), Error> {
    let kept = self::folder(folder);
    let mut kept = lock(&kept);
    check(folder, &mut kept, Check::Names)?;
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
        _ => item_stamp(path)?,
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
    folder.checked.is_some() && folder.checked == held(path)
}

enum Check {
    /// The caller will check each file as it reads it.
    Names,
    /// The caller may reuse parsed rows without opening any file.
    Snapshot,
}

/// Brings `folder`'s list up to date: the whole of it, unless it's trusted, then only what this
/// program wrote there.
fn check(path: &Path, folder: &mut Folder, check: Check) -> Result<(), Error> {
    // A reader can cross a writer acquiring the lock. Never associate a
    // directory stamp from before acquisition with the new writer's hold.
    let hold = held(path);
    let scan = sequence();
    let start = scan_start();
    let directory = directory_stamp(path)?;
    let identity = directory.as_ref().map(|stamp| (stamp.device, stamp.file));
    let listing = folder.prepared.as_ref().filter(|(stamp, _)| Some(stamp) == directory.as_ref());
    let prepared = match (listing, hold) {
        (Some((_, scanned)), Some(writer)) => *scanned > writer,
        (Some(_), None) => match check {
            Check::Names => true,
            Check::Snapshot => {
                // Reuse the listing without rebuilding the map. A write in
                // place or chmod changes only the individual file's stamp.
                let mut unchanged = true;
                for (name, kept) in &folder.files {
                    if item_stamp(&path.join(name))? != kept.stamp {
                        unchanged = false;
                        break;
                    }
                }
                if unchanged {
                    folder.prepared = directory.clone().filter(|stamp| stamp.predates_scan(start)).map(|stamp| (stamp, scan));
                }
                unchanged
            }
        },
        _ => false,
    };
    if prepared || (hold.is_some() && folder.checked == hold && identity == folder.identity) {
        while let Some(name) = folder.written.first().cloned() {
            let stamp = item_stamp(&path.join(&name))?;
            folder.written.remove(&name);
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
        folder.checked = hold;
        return Ok(());
    }
    folder.prepared = None;
    folder.checked = None;
    let mut names = files::list_checked(path)?;
    names.retain(|name| name.to_str().is_some_and(|name| name.ends_with(".json")));
    let mut files = BTreeMap::new();
    let mut changed = names.len() != folder.files.len();
    for name in names {
        let stamp = item_stamp(&path.join(&name))?;
        let Some(stamp) = stamp else { continue };
        let kept = folder.files.get(&name).filter(|kept| {
            kept.stamp.as_ref() == Some(&stamp) && !folder.written.contains(&name)
        }).cloned();
        changed |= kept.is_none();
        files.insert(name, kept.unwrap_or(Kept { stamp: Some(stamp), read: None }));
    }
    if changed || files.len() != folder.files.len() {
        folder.version += 1;
    }
    folder.files = files;
    folder.written.clear();
    folder.identity = identity;
    folder.prepared = directory.filter(|stamp| stamp.predates_scan(start)).map(|stamp| (stamp, scan));
    folder.checked = hold;
    Ok(())
}
