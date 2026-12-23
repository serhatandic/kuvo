//! The one owner of the queue's items in this program: each folder of queue files (`queues`, and
//! the read copy's `copy/queues`) is kept here in memory, and every reader shares that one view of
//! it. A change costs the files it touches, however many items the queue has.
//!
//! What keeps it true to the disk:
//! - Writes made here name their files under the queue's lock (`written`), and only those are read
//!   again.
//! - Each look compares the folder's own stamp, one lookup: another program's atomic replacement
//!   changes it, and then every file is looked up once.
//! - An edit in place or a changed permission leaves the folder's stamp as it was. The folder's
//!   watcher says which file it was, and a slow look at every file covers a notice that never came
//!   (`follow`).
//! - Whatever moves, replaces or removes files looks those up first (`untouched`, or `all_untouched`
//!   where it's about a whole folder), so an outside edit nothing has told of yet is never lost. One
//!   found by any reader since the queue's lock was taken counts too: what's to be saved may have
//!   been planned before it. Every change of this computer's own items goes through one place that
//!   asks (`copies::files::save_own`), and so does each change of main (`begin_transition`).
//!
//! Locks, always in this order: the queue's own `.lock` (`store::QueueLock`), the journal's turn
//! (`store::journal_turn`), then one folder here. `FOLDERS` and `HOLDS` are held for a lookup only,
//! with nothing taken under them. Nothing in this file takes the queue's lock or waits for a task,
//! and only files are read while a folder is entered, so a folder never waits on the others.
//! Entering a second one, or the same one again, is a mistake that panics (`enter`) instead of
//! waiting for itself.

use super::{
    storage::{self, Header, Row},
    store::{self, Error, Item, Store},
};
use kuvo_os::{
    timer_fires::{self, Timer},
    watch::{Notice, Options, Subscription, WatchHub},
};
use kuvo_store::files::{self, FileStamp};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime},
};

/// How often every file is looked up, for an outside edit no notice told of.
const LOOK_AGAIN: Duration = Duration::from_secs(5 * 60);

#[cfg(test)]
thread_local! {
    pub(super) static DIRECTORY_CLOCK: std::cell::Cell<Option<i128>> = const { std::cell::Cell::new(None) };
    pub(super) static STAMPS_HELD: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Folders looked through whole, and how many of those with the queue's lock held.
    static SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SCANS_HELD: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Files and folders looked up on disk: stamped, listed or read.
    static LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Views made from every file rather than from the changed ones.
    static MADE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn looked_up(_files: usize) {
    #[cfg(test)]
    LOOKUPS.set(LOOKUPS.get() + _files);
}

/// How many files and folders `work` looks up, in this thread.
#[cfg(test)]
pub(super) fn lookups(work: impl FnOnce()) -> usize {
    LOOKUPS.set(0);
    work();
    LOOKUPS.get()
}

fn scan_start() -> SystemTime {
    #[cfg(test)]
    if DIRECTORY_CLOCK.get().is_some() {
        return SystemTime::UNIX_EPOCH + Duration::from_secs(1);
    }
    SystemTime::now()
}

fn directory_stamp(path: &Path) -> std::io::Result<Option<FileStamp>> {
    looked_up(1);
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
    if held(path) {
        STAMPS_HELD.set(STAMPS_HELD.get() + 1);
    }
    looked_up(1);
    files::file_stamp(path)
}

/// A folder's items as its files say, for every reader. What a reader holds never changes: a change
/// is put into a copy of the lists then, and into the lists themselves where no one holds them.
/// An item that didn't change is the same `Arc` in both.
#[derive(Clone)]
pub(super) struct View {
    pub all: Arc<Vec<Arc<Item>>>,
    /// Whose queue each ID is in. (A member resolves handoffs and deletions by ID before it applies
    /// a delta.)
    pub owners: Arc<HashMap<String, Arc<str>>>,
    /// No ID is in two of its rows.
    pub unique: bool,
    /// Every item file's owner has its header.
    pub headers_complete: bool,
    /// No owner's rows are in its own file, as before each had a file of its own.
    split: bool,
}

impl View {
    /// Where an item is in `all`, or belongs: the order of their files' names.
    fn place(&self, owner: &str, id: &str) -> Result<usize, usize> {
        self.all.binary_search_by(|item| (item.owner.as_str(), item.id.as_str()).cmp(&(owner, id)))
    }

    fn take(&mut self, owner: &str, id: &str) {
        if self.owners.get(id).is_some_and(|kept| &**kept == owner) {
            Arc::make_mut(&mut self.owners).remove(id);
            if let Ok(at) = self.place(owner, id) {
                Arc::make_mut(&mut self.all).remove(at);
            }
        }
    }

    fn put(&mut self, owner: &str, id: &str, row: &Row) {
        match (self.place(owner, id), row.item(owner).cloned()) {
            (Ok(at), Some(item)) => Arc::make_mut(&mut self.all)[at] = item,
            (Err(at), Some(item)) => Arc::make_mut(&mut self.all).insert(at, item),
            (Ok(at), None) => drop(Arc::make_mut(&mut self.all).remove(at)),
            (Err(_), None) => {}
        }
        if !self.owners.contains_key(id) {
            Arc::make_mut(&mut self.owners).insert(id.to_owned(), owner.into());
        }
    }
}

#[derive(Clone)]
enum Read {
    Header(Arc<Header>),
    Item(Arc<Row>),
}

/// A `.json` file of the folder: its stamp from before it was read, and what was read.
#[derive(Default)]
struct File {
    stamp: Option<FileStamp>,
    read: Option<Read>,
}

struct Folder {
    /// Whether its items are the main's (the read copy).
    on_main: bool,
    files: BTreeMap<OsString, File>,
    /// The folder's own stamp when `files` was last right (none: every file is to be looked up).
    directory: Option<FileStamp>,
    looked: bool,
    /// Every file was looked up once.
    known: bool,
    /// Files a notice named, to look up again.
    noticed: BTreeSet<OsString>,
    /// Something other than a write named here changed it, and what follows the queue isn't told yet.
    outside: bool,
    /// The files found changed that way since the queue's lock was last taken here, or since
    /// what's planned from them began (`plan_from`, `plan_whole`).
    found: BTreeSet<OsString>,
    view: Option<View>,
    /// The files changed since `view` was made: only these are put into it.
    changed: BTreeSet<OsString>,
    /// Another for each change of its files.
    version: u64,
}

impl Folder {
    fn file_changed(&mut self, name: &OsStr) {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        self.version = NEXT.fetch_add(1, Ordering::Relaxed);
        self.changed.insert(name.to_owned());
    }
}

static FOLDERS: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<Folder>>>>> = LazyLock::new(Default::default);

/// The holds of the queue's lock this program has now, by queue folder (`run/work-queue`).
struct Hold {
    id: u64,
    changed: bool,
}
static HOLDS: LazyLock<Mutex<HashMap<PathBuf, Hold>>> = LazyLock::new(Default::default);

fn guard<T>(kept: &Mutex<T>) -> MutexGuard<'_, T> {
    kept.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

thread_local! {
    static ENTERED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A folder, for this thread alone until it's dropped.
struct Entered<'a>(MutexGuard<'a, Folder>);

/// The only way into a folder.
fn enter(kept: &Mutex<Folder>) -> Entered<'_> {
    assert!(!ENTERED.get(), "a Work Queue folder was entered from inside one");
    let entered = Entered(guard(kept));
    ENTERED.set(true);
    entered
}

impl Drop for Entered<'_> {
    fn drop(&mut self) {
        ENTERED.set(false);
    }
}

impl std::ops::Deref for Entered<'_> {
    type Target = Folder;
    fn deref(&self) -> &Folder {
        &self.0
    }
}

impl std::ops::DerefMut for Entered<'_> {
    fn deref_mut(&mut self) -> &mut Folder {
        &mut self.0
    }
}

fn folder(path: &Path) -> Arc<Mutex<Folder>> {
    guard(&FOLDERS).entry(path.to_owned()).or_insert_with(|| Arc::new(Mutex::new(Folder {
        on_main: path.parent().and_then(Path::file_name).is_some_and(|name| name == "copy"),
        files: BTreeMap::new(),
        directory: None,
        looked: false,
        known: false,
        noticed: BTreeSet::new(),
        outside: false,
        found: BTreeSet::new(),
        view: None,
        changed: BTreeSet::new(),
        version: 0,
    }))).clone()
}

/// The folders kept under a queue's root.
fn folders(root: &Path) -> Vec<(PathBuf, Arc<Mutex<Folder>>)> {
    guard(&FOLDERS).iter().filter(|(path, _)| path.starts_with(root))
        .map(|(path, kept)| (path.clone(), kept.clone())).collect()
}

/// Before the queue's lock at `root` is waited for: what another program changed is found without
/// holding up the other writers. (`hold` looks again, at each folder's own stamp.)
pub(super) fn catch_up(root: &Path) {
    for (path, kept) in folders(root) {
        let mut folder = enter(&kept);
        if folder.known {
            let _ = look(&path, &mut folder);
        }
    }
}

/// This program took the queue's lock at `root`: until `release`, nothing else that takes turns
/// writes there. What another program wrote before is found now, so that from here on the folders'
/// stamps change only for writes named here, and what's found changed is newer than any plan made
/// from an earlier read.
pub(super) fn hold(root: &Path) -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    for (path, kept) in folders(root) {
        let mut folder = enter(&kept);
        if folder.known {
            #[cfg(test)]
            let before = SCANS.get();
            // (What can't be looked up just now is said by the read that needs it.)
            let _ = look(&path, &mut folder);
            #[cfg(test)]
            SCANS_HELD.set(SCANS_HELD.get() + SCANS.get() - before);
        }
        folder.found.clear();
    }
    guard(&HOLDS).insert(root.to_owned(), Hold { id, changed: false });
    id
}

/// This program let go of the queue's lock at `root`. Whether anything was written under it.
pub(super) fn release(root: &Path, hold: u64) -> bool {
    let mut holds = guard(&HOLDS);
    if holds.get(root).is_some_and(|entry| entry.id == hold) {
        return holds.remove(root).is_some_and(|entry| entry.changed);
    }
    false
}

/// Wake subscribers once the entire change is committed and the lock is free.
pub(super) fn defer_notice(path: &Path) -> bool {
    let mut holds = guard(&HOLDS);
    let Some((_, entry)) = holds.iter_mut().find(|(root, _)| path.starts_with(root)) else {
        return false;
    };
    entry.changed = true;
    true
}

/// Whether this program holds the queue's lock over `path` now.
fn held(path: &Path) -> bool {
    guard(&HOLDS).keys().any(|root| path.starts_with(root))
}

/// Files of a queue folder this program just wrote or removed: only these are read again.
pub(super) fn written<'a>(paths: impl IntoIterator<Item = &'a Path>) {
    let mut by_folder: BTreeMap<&Path, Vec<&OsStr>> = BTreeMap::new();
    for path in paths {
        if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
            by_folder.entry(parent).or_default().push(name);
        }
    }
    for (parent, names) in by_folder {
        let Some(kept) = guard(&FOLDERS).get(parent).cloned() else { continue };
        let mut folder = enter(&kept);
        if !folder.looked {
            continue;
        }
        for name in names {
            folder.file_changed(name);
            // (Its stamp alone can repeat, in an inode just freed within one clock tick.)
            folder.files.remove(name);
            folder.found.remove(name);
            match item_stamp(&parent.join(name)) {
                Ok(None) => {}
                Ok(stamp) => {
                    folder.files.insert(name.to_owned(), File { stamp, read: None });
                }
                Err(_) => folder.looked = false,
            }
        }
        match directory_stamp(parent) {
            Ok(stamp) => folder.directory = stamp,
            Err(_) => folder.looked = false,
        }
    }
}

/// The folders under `root` were moved away here: every file is looked up again.
pub(super) fn look_again(root: &Path) {
    for (_, kept) in folders(root) {
        enter(&kept).looked = false;
    }
}

/// As a restart: nothing read before is kept.
#[cfg(test)]
pub(super) fn forget(root: &Path) {
    guard(&FOLDERS).retain(|path, _| !path.starts_with(root));
}

/// Whether these files are still as they were when the queue's lock was taken, or as written here
/// since: looked up just before they're written over or removed. One that isn't is read again from
/// now on: plan the change from it, under the lock taken anew.
pub(super) fn untouched<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Result<bool, Error> {
    let mut same = true;
    for path in paths {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { continue };
        let kept = folder(parent);
        let mut folder = enter(&kept);
        look(parent, &mut folder)?;
        look_at(parent, &mut folder, name)?;
        same &= !folder.found.contains(name);
    }
    Ok(same)
}

/// `untouched` for every file of a folder, one that's new included.
pub(super) fn all_untouched(path: &Path) -> Result<bool, Error> {
    let kept = folder(path);
    let mut folder = enter(&kept);
    look_at_all(path, &mut folder)?;
    Ok(folder.found.is_empty())
}

/// Under the queue's lock, before anything is planned from these files: looked up now, so the plan
/// is made from what's there, and `untouched` says from then on what changed after.
pub(super) fn plan_from<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Result<(), Error> {
    for path in paths {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { continue };
        let kept = folder(parent);
        let mut folder = enter(&kept);
        look(parent, &mut folder)?;
        look_at(parent, &mut folder, name)?;
        folder.found.remove(name);
    }
    Ok(())
}

/// `plan_from` for every file of a folder: where a whole queue moves or is replaced.
pub(super) fn plan_whole(path: &Path) -> Result<(), Error> {
    let kept = folder(path);
    let mut folder = enter(&kept);
    look_at_all(path, &mut folder)?;
    folder.found.clear();
    Ok(())
}

/// Which version of a folder's files is kept here: another after each change of one.
pub(super) fn version(path: &Path) -> Result<u64, Error> {
    let kept = folder(path);
    let mut folder = enter(&kept);
    look(path, &mut folder)?;
    Ok(folder.version)
}

/// `version` once every file was looked up now. (What it finds stays found for a change being made
/// under the queue's lock meanwhile: this may be asked without it.)
pub(super) fn look_over(path: &Path) -> Result<u64, Error> {
    let kept = folder(path);
    let mut folder = enter(&kept);
    look_at_all(path, &mut folder)?;
    Ok(folder.version)
}

/// Every item of a folder, as its files are now.
pub(super) fn view(path: &Path) -> Result<View, Error> {
    let kept = folder(path);
    let mut folder = enter(&kept);
    look(path, &mut folder)?;
    let changed = std::mem::take(&mut folder.changed);
    let view = match folder.view.take() {
        Some(view) if changed.is_empty() => view,
        Some(mut view) => match put_in(path, &mut folder, &mut view, &changed) {
            Ok(true) => view,
            Ok(false) => make(path, &mut folder)?,
            Err(error) => {
                // (Put in once they can be read: the same files again, which changes nothing twice.)
                folder.changed = changed;
                folder.view = Some(view);
                return Err(error);
            }
        },
        None => make(path, &mut folder)?,
    };
    folder.view = Some(view.clone());
    Ok(view)
}

/// An owner's header.
pub(super) fn header(path: &Path, owner: &str) -> Result<Option<Arc<Header>>, Error> {
    let kept = folder(path);
    let mut folder = enter(&kept);
    look(path, &mut folder)?;
    read_header(path, &mut folder, owner)
}

/// An owner's rows, without the items of `skip`: none if it has no header.
pub(super) fn rows(path: &Path, owner: &str, skip: &BTreeSet<String>) -> Result<Option<Vec<Arc<Row>>>, Error> {
    let kept = folder(path);
    let mut folder = enter(&kept);
    look(path, &mut folder)?;
    let skip = skip.iter().map(|id| storage::item_name(owner, id)).collect();
    owner_rows(path, &mut folder, owner, &skip)
}

/// The row of one item file.
pub(super) fn row(path: &Path, owner: &str, id: &str) -> Result<Option<Arc<Row>>, Error> {
    let kept = folder(path);
    let mut folder = enter(&kept);
    look(path, &mut folder)?;
    let name = storage::item_name(owner, id);
    if !folder.files.contains_key(&name) {
        return Ok(None);
    }
    read_row(path, &mut folder, owner, &name).map(Some)
}

/// The item files for one owner.
pub(super) fn items(path: &Path, owner: &str) -> Result<Vec<PathBuf>, Error> {
    let kept = folder(path);
    let mut folder = enter(&kept);
    look(path, &mut folder)?;
    Ok(item_names(&folder, owner).map(|name| path.join(name)).collect())
}

/// The folder's `.json` files, sorted.
pub(super) fn list(path: &Path) -> Result<Vec<PathBuf>, Error> {
    let kept = folder(path);
    let mut folder = enter(&kept);
    look(path, &mut folder)?;
    Ok(folder.files.keys().map(|name| path.join(name)).collect())
}

/// The highest number any file of the folder holds. (One the queue refuses to show counts too, as
/// long as it's JSON: its number is given out all the same.)
fn highest(path: &Path) -> Result<u64, Error> {
    let kept = folder(path);
    let mut folder = enter(&kept);
    look(path, &mut folder)?;
    let names: Vec<OsString> = folder.files.keys().cloned().collect();
    let mut high = 0;
    for name in names {
        let stem = stem(&name).unwrap_or_default().to_owned();
        let read = match stem.split_once('~') {
            Some((owner, _)) => read_row(path, &mut folder, owner, &name).map(|row| row.number()),
            None => read_header(path, &mut folder, &stem).map(|header| header.map_or(0, |header| header.highest())),
        };
        high = high.max(match read {
            Ok(number) => number,
            Err(_) => files::read_json(&path.join(&name))?.map_or(0, |value| storage::highest_in(&value)),
        });
    }
    Ok(high)
}

/// The highest number of the items a home's queue files hold, for its setup's lease. Reads the queue
/// into memory if nothing has yet.
pub fn highest_number(home: &Path) -> std::io::Result<u64> {
    highest(&home.join("run/work-queue/queues")).map_err(std::io::Error::other)
}

/// Brings `folder` up to date with the disk: one lookup, and one for each file a notice named.
fn look(path: &Path, folder: &mut Folder) -> Result<(), Error> {
    // (While this program holds the queue's lock the folder's stamp changes with its own writes,
    // before they're named: `hold` compared it. Asked after the stamp's taken, as a hold ends only
    // once its writes are named here.)
    if folder.looked && !held(path) && directory_stamp(path)? != folder.directory && !held(path) {
        folder.looked = false;
    }
    if !folder.looked {
        return look_at_all(path, folder);
    }
    while let Some(name) = folder.noticed.first().cloned() {
        look_at(path, folder, &name)?;
        folder.noticed.remove(&name);
    }
    Ok(())
}

/// Looks one file up: read again if it changed.
fn look_at(path: &Path, folder: &mut Folder, name: &OsStr) -> Result<(), Error> {
    let stamp = item_stamp(&path.join(name))?;
    if folder.files.get(name).map(|file| &file.stamp) == stamp.is_some().then_some(&stamp) {
        return Ok(());
    }
    folder.file_changed(name);
    folder.outside = true;
    folder.found.insert(name.to_owned());
    if stamp.is_some() {
        folder.files.insert(name.to_owned(), File { stamp, read: None });
    } else {
        folder.files.remove(name);
    }
    Ok(())
}

fn look_at_all(path: &Path, folder: &mut Folder) -> Result<(), Error> {
    #[cfg(test)]
    {
        SCANS.set(SCANS.get() + 1);
        SCANS_HELD.set(SCANS_HELD.get() + usize::from(held(path)));
    }
    let first = !folder.known;
    let start = scan_start();
    let directory = directory_stamp(path)?;
    let mut names = files::list_checked(path)?;
    looked_up(names.len());
    names.retain(|name| is_queue_file(name));
    let listed: BTreeSet<OsString> = names.into_iter().collect();
    let gone: Vec<OsString> = folder.files.keys().filter(|name| !listed.contains(*name)).cloned().collect();
    for name in listed.iter().chain(&gone) {
        look_at(path, folder, name)?;
    }
    // (A stamp as young as the scan can't tell a replacement made just after it: looked at again.)
    folder.directory = directory.filter(|stamp| stamp.predates_scan(start));
    folder.looked = true;
    folder.noticed.clear();
    if first {
        folder.known = true;
        folder.outside = false;
        folder.found.clear();
    }
    Ok(())
}

fn is_queue_file(name: &OsStr) -> bool {
    name.to_str().is_some_and(|name| name.ends_with(".json"))
}

fn stem(name: &OsStr) -> Option<&str> {
    name.to_str()?.strip_suffix(".json")
}

/// An owner's item files: a contiguous range of the sorted names.
fn item_names<'a>(folder: &'a Folder, owner: &str) -> impl Iterator<Item = &'a OsString> + use<'a> {
    let prefix = format!("{owner}~");
    folder.files.range(OsString::from(&prefix)..).map(|(name, _)| name)
        .take_while(move |name| name.to_str().is_some_and(|name| name.starts_with(&prefix)))
}

fn read_header(path: &Path, folder: &mut Folder, owner: &str) -> Result<Option<Arc<Header>>, Error> {
    let name = OsString::from(format!("{owner}.json"));
    let Some(file) = folder.files.get_mut(&name) else { return Ok(None) };
    if let Some(Read::Header(header)) = &file.read {
        return Ok(Some(header.clone()));
    }
    looked_up(1);
    let Some(header) = storage::header_on_disk(&path.join(&name), owner)?.map(Arc::new) else {
        folder.noticed.insert(name);
        return Ok(None);
    };
    file.read = Some(Read::Header(header.clone()));
    Ok(Some(header))
}

fn read_row(path: &Path, folder: &mut Folder, owner: &str, name: &OsStr) -> Result<Arc<Row>, Error> {
    let on_main = folder.on_main;
    let file = folder.files.get_mut(name).expect("a listed item file");
    if let Some(Read::Item(row)) = &file.read {
        return Ok(row.clone());
    }
    looked_up(1);
    match storage::read_item_on_disk(&path.join(name), owner) {
        Ok(value) => {
            let row = Arc::new(Row::new(value, on_main));
            file.read = Some(Read::Item(row.clone()));
            Ok(row)
        }
        Err(error) => {
            folder.noticed.insert(name.to_owned());
            Err(error)
        }
    }
}

fn owner_rows(path: &Path, folder: &mut Folder, owner: &str, skip: &HashSet<OsString>) -> Result<Option<Vec<Arc<Row>>>, Error> {
    let Some(header) = read_header(path, folder, owner)? else { return Ok(None) };
    if header.record.version != 2 {
        return Ok(Some(header.rows(folder.on_main).to_vec()));
    }
    // (Kept rows as they are; the few not read yet are read after, in place.)
    let mut unread = Vec::new();
    let mut rows = Vec::new();
    for name in item_names(folder, owner).filter(|name| !skip.contains(*name)) {
        match &folder.files[name].read {
            Some(Read::Item(row)) => rows.push(Some(row.clone())),
            _ => {
                unread.push((rows.len(), name.clone()));
                rows.push(None);
            }
        }
    }
    for (at, name) in unread {
        rows[at] = Some(read_row(path, folder, owner, &name)?);
    }
    Ok(Some(rows.into_iter().flatten().collect()))
}

/// Puts the `changed` files into `view`, one by one. False where they change more than single items
/// (a queue gone or not split into files, an ID in two queues): it's made anew then.
fn put_in(path: &Path, folder: &mut Folder, view: &mut View, changed: &BTreeSet<OsString>) -> Result<bool, Error> {
    if !(view.unique && view.headers_complete && view.split) {
        return Ok(false);
    }
    let mut here = Vec::new();
    for name in changed {
        let Some(stem) = stem(name) else { continue };
        let (owner, id) = stem.split_once('~').map_or((stem, None), |(owner, id)| (owner, Some(id)));
        if !store::owner_id(owner) {
            continue;
        }
        let Some(id) = id else {
            // (Every item file had its owner's header: the items of a new one changed too.)
            if read_header(path, folder, owner)?.is_none_or(|header| header.record.version != 2) {
                return Ok(false);
            }
            continue;
        };
        let Some(id) = hex::decode(id).ok().and_then(|id| String::from_utf8(id).ok()) else { return Ok(false) };
        if folder.files.contains_key(name) {
            here.push((owner, id, name));
        } else {
            view.take(owner, &id);
        }
    }
    for (owner, id, name) in here {
        if read_header(path, folder, owner)?.is_none_or(|header| header.record.version != 2) {
            return Ok(false);
        }
        let row = read_row(path, folder, owner, name)?;
        if view.owners.get(&id).is_some_and(|other| &**other != owner) {
            return Ok(false);
        }
        view.put(owner, &id, &row);
    }
    Ok(true)
}

/// The view of the folder's files, from each of them: only those not kept here are read.
fn make(path: &Path, folder: &mut Folder) -> Result<View, Error> {
    #[cfg(test)]
    MADE.set(MADE.get() + 1);
    let queues: Vec<Arc<str>> = folder.files.keys()
        .filter_map(|name| stem(name).filter(|stem| store::owner_id(stem)).map(Into::into)).collect();
    let mut items = Vec::with_capacity(folder.files.len());
    let mut owners = HashMap::with_capacity(folder.files.len());
    let none = HashSet::new();
    let (mut headed, mut unique, mut split) = (0, true, true);
    for owner in queues {
        let Some(owned) = owner_rows(path, folder, &owner, &none)? else { continue };
        headed += item_names(folder, &owner).count();
        split &= read_header(path, folder, &owner)?.is_some_and(|header| header.record.version == 2);
        for row in owned {
            if let Some(id) = row.value["id"].as_str() {
                unique &= owners.insert(id.to_owned(), owner.clone()).is_none();
            }
            items.extend(row.item(&owner).cloned());
        }
    }
    let item_files = folder.files.keys()
        .filter(|name| stem(name).and_then(|stem| stem.split_once('~')).is_some_and(|(owner, _)| store::owner_id(owner)))
        .count();
    let all = if unique { items } else { store::winners(items) };
    Ok(View { all: Arc::new(all), owners: Arc::new(owners), unique, headers_complete: headed == item_files, split })
}

/// Notices what other programs change in the queue's folders, for as long as this runs, and wakes
/// what follows the queue then. (Its own writes wake it as they're made.)
pub(super) async fn follow(store: Store) {
    let hub = WatchHub::default();
    let folders = [store.root.join("queues"), super::copies::files::copy_queues(&store)];
    let mut watches: [Option<Subscription>; 2] = [None, None];
    let mut pending: [Pending; 2] = Default::default();
    let mut writes = store::writes();
    let mut failed = false;
    let mut look_again = tokio::time::Instant::now() + LOOK_AGAIN;
    loop {
        if std::mem::take(&mut failed) {
            timer_fires::sleep(Timer::WorkQueueLook, Duration::from_secs(1)).await;
        }
        for (path, watch) in folders.iter().zip(&mut watches) {
            // (One that isn't there yet is made by a write here, or noticed by the next look.)
            if watch.is_none() {
                *watch = hub.subscribe(path, Options::default()).await.ok();
            }
        }
        let [own, copy] = &mut watches;
        let waiting = pending.iter().any(Pending::any);
        tokio::select! {
            notice = notice(own) => failed = pending[0].take(notice, own),
            notice = notice(copy) => failed = pending[1].take(notice, copy),
            changed = writes.changed() => if changed.is_err() { return },
            () = timer_fires::sleep_until(Timer::WorkQueueLook, look_again) => {
                pending = [Pending::All, Pending::All];
                look_again = tokio::time::Instant::now() + LOOK_AGAIN;
            }
            // (A write under way here names its own files as it ends: what was noticed waits for it.)
            () = timer_fires::sleep(Timer::WorkQueueLook, Duration::from_millis(100)), if waiting => {}
        }
        if !pending.iter().any(Pending::any) || held(&store.root) {
            continue;
        }
        let looking = std::mem::take(&mut pending);
        let paths = folders.clone();
        let changed = tokio::task::spawn_blocking(move || {
            paths.iter().zip(looking).fold(false, |changed, (path, pending)| notice_changes(path, pending) || changed)
        }).await;
        if changed.unwrap_or(false) {
            store::changed_outside();
        }
    }
}

/// What a folder's watcher told of that hasn't been looked up yet.
#[derive(Default)]
enum Pending {
    #[default]
    Nothing,
    Files(BTreeSet<OsString>),
    All,
}

impl Pending {
    fn any(&self) -> bool {
        !matches!(self, Self::Nothing)
    }

    /// Whether the watch ended, and is to be made again.
    fn take(&mut self, notice: Option<Notice>, watch: &mut Option<Subscription>) -> bool {
        match notice {
            Some(Notice::Changed { paths }) => {
                let names = paths.into_iter().map(PathBuf::into_os_string).filter(|name| is_queue_file(name));
                match self {
                    Self::All => {}
                    Self::Files(files) => files.extend(names),
                    Self::Nothing => {
                        let files: BTreeSet<_> = names.collect();
                        if !files.is_empty() {
                            *self = Self::Files(files);
                        }
                    }
                }
            }
            Some(Notice::Rescan) => *self = Self::All,
            Some(Notice::Failed(_)) | None => {
                *self = Self::All;
                *watch = None;
                return true;
            }
        }
        false
    }
}

async fn notice(watch: &mut Option<Subscription>) -> Option<Notice> {
    match watch {
        Some(watch) => watch.recv().await,
        None => std::future::pending().await,
    }
}

/// Looks up what was noticed in a folder that's kept here. Whether its items changed.
fn notice_changes(path: &Path, pending: Pending) -> bool {
    let Some(kept) = guard(&FOLDERS).get(path).cloned() else { return false };
    let mut folder = enter(&kept);
    match pending {
        Pending::Nothing => return false,
        Pending::Files(names) => folder.noticed.extend(names),
        Pending::All => folder.looked = false,
    }
    // (One that can't be looked up just now is looked up by the next read, which says why.)
    look(path, &mut folder).is_err() | std::mem::take(&mut folder.outside)
}

#[cfg(test)]
mod tests {
    use super::{super::{copies::files as copies, items, storage, store::Store, waiting}, *};
    use kuvo_engine::QueueItems;
    use serde_json::{Value, json};
    use std::time::Duration;

    fn row(n: usize, title: &str) -> Value {
        json!({
            "id": format!("wqi_{n:020}"), "owner": "usr_you", "number": n + 1, "title": title, "status": "todo", "order": n,
            "created": {"at": 1, "by": {"user": true}}, "updated": {"at": 1, "by": {"user": true}},
        })
    }

    fn queue() -> (tempfile::TempDir, Store) {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        files::write_atomic(&store.root.join("model.json"), br#"{"formatVersion":1,"model":3,"itemFilesReady":true}"#).unwrap();
        (home, store)
    }

    fn fill(folder: &Path, count: usize) {
        let put = (0..count).map(|n| row(n, "Before")).collect();
        let patch = storage::OwnerPatch { put, remove: Vec::new() };
        storage::apply_patches(folder, &BTreeMap::from([("usr_you".to_owned(), patch)]), None).unwrap();
    }

    /// What follows each change here reads: the lists and pages, the publisher and the counts.
    fn everyone_reads(store: &Store, title: &str) {
        for _ in 0..3 {
            assert_eq!(store.items().unwrap()[7].title, title);
            let own = store.committed_items().unwrap();
            assert!(own.is_empty() || own[7].title == title);
            store.copy_items().unwrap();
            assert_eq!(waiting::Kept(store.clone()).waiting(&|_| false), Some(0));
        }
    }

    fn lookups_of_one_change(count: usize, member: bool) -> usize {
        let (_home, store) = queue();
        let mark = |seq| copies::Mark { setup: "lab".into(), main: "main".into(), term: 1, seq };
        if member {
            fill(&copies::copy_queues(&store), count);
            copies::write_mark(&store, &mark(1)).unwrap();
        } else {
            fill(&store.root.join("queues"), count);
        }
        everyone_reads(&store, "Before");
        // (Past a coarse clock's tick, as a queue at rest is.)
        std::thread::sleep(Duration::from_millis(50));
        everyone_reads(&store, "Before");
        LOOKUPS.set(0);
        let lock = items::lock_queue_wait(&store, Duration::from_secs(3)).unwrap();
        if member {
            let changed = copies::Row { owner: "usr_you".into(), item: row(7, "After") };
            copies::apply_marked(&store, mark(2), vec![changed], &[]).unwrap();
        } else {
            copies::save_local_owner(&store, "usr_you", &[row(7, "Before")], &[row(7, "After")]).unwrap();
        }
        drop(lock);
        everyone_reads(&store, "After");
        LOOKUPS.get()
    }

    /// One small change looked up every item's file about 17 times on a main computer.
    #[test]
    fn a_change_looks_up_as_few_files_in_a_large_queue_as_in_a_small_one() {
        for member in [false, true] {
            let counts = [50, 2_000].map(|count| lookups_of_one_change(count, member));
            // (About 23. A read starts over while another test writes a journal, so not exactly;
            // one look at every file would add 50 at least.)
            assert!(counts.iter().all(|count| *count < 60), "{counts:?} lookups with 50 and 2,000 items (member: {member})");
        }
    }

    fn item_file(store: &Store, n: usize) -> PathBuf {
        store.root.join("queues").join(storage::item_name("usr_you", &format!("wqi_{n:020}")))
    }

    /// Another program's edit in place, which leaves the folder's own stamp as it was.
    fn edit_outside(path: &Path, from: &str, to: &str) {
        let text = std::fs::read_to_string(path).unwrap();
        assert!(text.contains(from));
        std::fs::write(path, text.replace(from, to)).unwrap();
    }

    /// Retitles an item as every writer does: read under the queue's lock, then saved.
    /// `meanwhile` happens in between.
    fn change(store: &Store, n: usize, title: &str, meanwhile: impl FnOnce()) -> Result<(), Error> {
        let _lock = items::lock_queue_wait(store, Duration::from_secs(3)).unwrap();
        let rows = storage::owner_rows(&store.root.join("queues/usr_you.json"), "usr_you")?.unwrap();
        let before = rows[n].value.clone();
        let mut after = before.clone();
        after["title"] = title.into();
        meanwhile();
        copies::save_local_owner(store, "usr_you", &[before], &[after])
    }

    fn title(store: &Store, n: usize) -> String {
        store.items().unwrap()[n].title.clone()
    }

    #[test]
    fn a_change_never_writes_over_an_edit_made_outside() {
        let (_home, store) = queue();
        let folder = store.root.join("queues");
        fill(&folder, 5);
        assert_eq!(title(&store, 1), "Before");
        let refused = |n, meanwhile: &dyn Fn()| {
            let result = change(&store, n, "Mine", meanwhile);
            assert!(matches!(result, Err(Error::Busy)), "{result:?}");
        };

        refused(1, &|| edit_outside(&item_file(&store, 1), "Before", "Outside"));
        assert_eq!(title(&store, 1), "Outside", "the refused change shows what's there");
        // A reader told of the edit first makes it known here, but not to the change being made.
        refused(1, &|| {
            edit_outside(&item_file(&store, 1), "Outside", "Again");
            let name = item_file(&store, 1).file_name().unwrap().to_owned();
            assert!(notice_changes(&folder, Pending::Files([name].into())));
            assert_eq!(title(&store, 1), "Again");
        });
        change(&store, 1, "Mine", || {}).unwrap();
        change(&store, 1, "Mine again", || {}).unwrap();
        assert_eq!(title(&store, 1), "Mine again");

        // An edit of another item is no reason to refuse.
        change(&store, 1, "Mine", || edit_outside(&item_file(&store, 4), "Before", "Outside")).unwrap();
        look_again(&store.root);
        assert_eq!((title(&store, 1), title(&store, 4)), ("Mine".into(), "Outside".into()));

        // Taken away, or its owner's file broken: refused too, and left as it is.
        refused(2, &|| std::fs::remove_file(item_file(&store, 2)).unwrap());
        assert!(!item_file(&store, 2).exists());
        let owner = folder.join("usr_you.json");
        assert!(change(&store, 2, "Mine", || std::fs::write(&owner, "{not json").unwrap()).is_err());
        assert_eq!(std::fs::read_to_string(&owner).unwrap(), "{not json");
        assert!(std::fs::read_to_string(item_file(&store, 3)).unwrap().contains("Before"));
        assert!(store.items().is_err());
    }

    /// Changes the queue's rows as `change` does one of them.
    fn change_rows(store: &Store, change: impl FnOnce(&mut Vec<Value>)) -> Result<(), Error> {
        let _lock = items::lock_queue_wait(store, Duration::from_secs(3)).unwrap();
        let rows = storage::owner_rows(&store.root.join("queues/usr_you.json"), "usr_you")?.unwrap();
        let before: Vec<_> = rows.iter().map(|row| row.value.clone()).collect();
        let mut after = before.clone();
        change(&mut after);
        copies::save_local_owner(store, "usr_you", &before, &after)
    }

    /// An edit in place leaves no trace in the folder's stamp, so each file is looked up once more
    /// after the change's own drafts are written, right before it's replaced.
    #[test]
    fn an_edit_made_while_a_change_is_written_is_kept() {
        // One item's change is one file; one of two items has a journal.
        for (items, point) in [(1, "drafted"), (2, "planned"), (2, "journal"), (2, "drafted")] {
            let (_home, store) = queue();
            fill(&store.root.join("queues"), 5);
            assert_eq!(title(&store, 1), "Before");
            let file = item_file(&store, 1);
            storage::kill::once(&store.root, point, 1, move || edit_outside(&file, "Before", "Outside"));
            let journaled = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let seen = journaled.clone();
            storage::kill::at(&store.root, move |reached| seen.store(seen.load(Ordering::SeqCst) || reached == "journal", Ordering::SeqCst));
            let mine = || change_rows(&store, |rows| for row in &mut rows[1..=items] {
                row["title"] = "Mine".into();
            });
            let result = mine();
            assert!(matches!(result, Err(Error::Busy)), "{items} items, edited at {point}: {result:?}");
            assert_eq!((title(&store, 1), title(&store, 2)), ("Outside".into(), "Before".into()), "{items} items, edited at {point}");
            assert!(!copies::transition_pending(&store).unwrap());
            // (After a crash, a journal is finished over whatever is there: none is written for a
            // change planned without the edit.)
            if point == "planned" {
                assert!(!journaled.load(Ordering::SeqCst), "journaled over the edit");
            }
            // Planned again from what's there, it's made.
            mine().unwrap();
            assert_eq!(title(&store, 1), "Mine");
        }
    }

    /// A change refused half way takes back what it wrote, and only that.
    #[test]
    fn taking_a_refused_change_back_keeps_what_was_edited_after_it_wrote() {
        let (_home, store) = queue();
        fill(&store.root.join("queues"), 5);
        assert_eq!(title(&store, 1), "Before");
        // (Items 1 and 2 are written by the time item 3 is about to be removed.)
        let files = [item_file(&store, 1), item_file(&store, 3)];
        storage::kill::once(&store.root, "drafted", 2, move || {
            edit_outside(&files[0], "Mine", "After it");
            edit_outside(&files[1], "Before", "Outside");
        });
        let result = change_rows(&store, |rows| {
            rows[1]["title"] = "Mine".into();
            rows[2]["title"] = "Mine".into();
            rows.remove(3);
        });
        assert!(matches!(result, Err(Error::Busy)), "{result:?}");
        assert!(!copies::transition_pending(&store).unwrap());
        look_again(&store.root);
        assert_eq!([1, 2, 3].map(|n| title(&store, n)), ["After it", "Before", "Outside"].map(String::from));
    }

    /// The writers' lock is for writing: finding what another program changed in a large queue
    /// happens before it's taken.
    #[test]
    fn a_whole_look_at_the_queue_does_not_hold_up_its_writers() {
        let (_home, store) = queue();
        fill(&store.root.join("queues"), 50);
        let settled = || {
            // (Past a coarse clock's tick, as a queue at rest is.)
            std::thread::sleep(Duration::from_millis(50));
            title(&store, 1)
        };
        assert_eq!(settled(), "Before");
        let text = std::fs::read_to_string(item_file(&store, 1)).unwrap().replace("Before", "Outside");
        files::write_atomic(&item_file(&store, 1), text.as_bytes()).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        SCANS.set(0);
        SCANS_HELD.set(0);
        // (Taken as the labels and a handover take it, with nothing read first.)
        drop(store::QueueLock::take(&store.root, Duration::from_secs(3)).unwrap());
        assert!(SCANS.get() > 0, "the replaced file was looked for");
        change(&store, 2, "Mine", || {}).unwrap();
        assert_eq!((title(&store, 1), title(&store, 2)), ("Outside".into(), "Mine".into()));
        assert_eq!(SCANS_HELD.get(), 0, "none with the lock held");
    }

    /// What's kept is brought up to date from the changed files alone, and is then what a reader
    /// starting from nothing makes of all of them.
    #[test]
    fn a_view_kept_up_to_date_is_the_one_made_anew() {
        let (_home, store) = queue();
        let folder = store.root.join("queues");
        fill(&folder, 20);
        let shown = |view: &View| {
            let items: Vec<_> = view.all.iter().map(|item| (item.owner.clone(), item.id.clone(), item.title.clone())).collect();
            let owners: BTreeMap<_, _> = view.owners.iter().map(|(id, owner)| (id.clone(), owner.to_string())).collect();
            (items, owners, view.unique, view.headers_complete, view.split)
        };
        let patch = |put: Vec<Value>, remove: &[usize]| storage::OwnerPatch {
            put, remove: remove.iter().map(|n| format!("wqi_{n:020}")).collect(),
        };
        let owned = |owner: &str, patch| BTreeMap::from([(owner.to_owned(), patch)]);
        let handed = |from: &str, to: &str, n: usize| BTreeMap::from([
            (from.to_owned(), patch(vec![], &[n])), (to.to_owned(), patch(vec![row(n, "Handed")], &[])),
        ]);
        let steps = [
            ("edited", owned("usr_you", patch(vec![row(3, "Edited")], &[]))),
            ("added", owned("usr_you", patch(vec![row(30, "Added"), row(25, "Added")], &[]))),
            ("removed", owned("usr_you", patch(vec![], &[0, 19]))),
            ("handed to a new queue", handed("usr_you", "ses_other", 7)),
            ("handed to a queue before it", handed("usr_you", "grp_team", 8)),
            ("handed back", handed("ses_other", "usr_you", 7)),
            ("all at once", BTreeMap::from([
                ("grp_team".to_owned(), patch(vec![row(40, "New")], &[8])),
                ("usr_you".to_owned(), patch(vec![row(8, "Back"), row(3, "Again")], &[25])),
            ])),
        ];
        for (what, patches) in steps {
            let before = view(&folder).unwrap();
            {
                let _lock = items::lock_queue_wait(&store, Duration::from_secs(3)).unwrap();
                copies::save_own(&store, patches).unwrap();
            }
            MADE.set(0);
            let kept = view(&folder).unwrap();
            assert_eq!(MADE.get(), 0, "{what}: only the changed files are put in");
            let same = |id: &str| [&before, &kept].map(|view| view.all.iter().find(|item| item.id == id).unwrap().clone());
            let [was, is] = same("wqi_00000000000000000005");
            assert!(Arc::ptr_eq(&was, &is), "{what}: an item that didn't change is the same");
            forget(&store.root);
            assert_eq!(shown(&kept), shown(&view(&folder).unwrap()), "{what}");
        }
    }

    /// Waiting for a lock this thread already has would never end.
    #[test]
    fn entering_a_folder_from_inside_one_is_an_error_not_a_wait() {
        let (_home, store) = queue();
        let path = store.root.join("queues");
        fill(&path, 1);
        let kept = folder(&path);
        let inside = enter(&kept);
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| store.items())).is_err());
        drop(inside);
        assert_eq!(title(&store, 0), "Before");
    }

    #[tokio::test]
    async fn an_edit_in_place_is_soon_shown_and_told_of() {
        let (_home, store) = queue();
        fill(&store.root.join("queues"), 5);
        assert_eq!(title(&store, 1), "Before");
        let mut told = store::outside_changes();
        let following = tokio::spawn(follow(store.clone()));
        let mut until = async |what: &str, done: &dyn Fn() -> bool| {
            tokio::time::timeout(Duration::from_secs(20), async {
                while !done() {
                    told.changed().await.unwrap();
                }
            }).await.unwrap_or_else(|_| panic!("{what} wasn't noticed"));
        };
        edit_outside(&item_file(&store, 1), "Before", "Outside");
        until("an edit", &|| title(&store, 1) == "Outside").await;
        edit_outside(&item_file(&store, 1), "Outside", "Outside again");
        until("another edit", &|| title(&store, 1) == "Outside again").await;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let allow = |mode| std::fs::set_permissions(item_file(&store, 3), std::fs::Permissions::from_mode(mode)).unwrap();
            allow(0o000);
            until("a file that can't be read", &|| store.items().is_err()).await;
            allow(0o600);
            until("a file that can be read again", &|| store.items().is_ok()).await;
        }
        std::fs::write(item_file(&store, 2), "{not json").unwrap();
        until("a broken file", &|| store.items().is_err()).await;
        following.abort();
    }

    /// Where no notice comes at all, the slow look at every file finds it.
    #[test]
    fn a_look_at_every_file_finds_an_edit_no_notice_told_of() {
        let (_home, store) = queue();
        let folder = store.root.join("queues");
        fill(&folder, 5);
        assert_eq!(title(&store, 1), "Before");
        assert!(!notice_changes(&folder, Pending::All), "nothing changed");
        edit_outside(&item_file(&store, 1), "Before", "Outside");
        assert!(notice_changes(&folder, Pending::All));
        assert_eq!(title(&store, 1), "Outside");
        assert!(!notice_changes(&folder, Pending::All), "told once");
    }

    /// The setup's lease gives numbers out above the highest one a file holds, shown or not.
    #[test]
    fn the_highest_number_counts_a_row_the_queue_does_not_show() {
        let (home, store) = queue();
        assert_eq!(highest_number(home.path()).unwrap(), 0);
        fill(&store.root.join("queues"), 5);
        assert_eq!(highest_number(home.path()).unwrap(), 5);
        edit_outside(&item_file(&store, 4), "\"number\":5", "\"number\":70");
        look_again(&store.root);
        assert_eq!(highest_number(home.path()).unwrap(), 70);
    }

    /// An older record keeps the highest number given out for its queue beside its items, which may
    /// be gone by now: given out again, it would name two items.
    #[test]
    fn the_highest_number_counts_the_ones_an_older_record_keeps() {
        let (home, store) = queue();
        let folder = store.root.join("queues");
        fill(&folder, 5);
        let older = |fields: Value| {
            files::write_atomic(&folder.join("ses_older.json"), &serde_json::to_vec(&fields).unwrap()).unwrap();
            look_again(&store.root);
            highest_number(home.path()).unwrap()
        };
        let mut record = json!({"formatVersion":1, "owner":"ses_older", "items":[row(10, "Kept")], "number":70});
        assert_eq!(older(record.clone()), 70);
        record["top"] = 80.into();
        assert_eq!(older(record), 80);
        assert_eq!(older(json!({"formatVersion":2, "owner":"ses_older", "top":90})), 90);
        assert_eq!(older(json!({"formatVersion":9, "number":100})), 100, "one this version can't read");
    }
}
