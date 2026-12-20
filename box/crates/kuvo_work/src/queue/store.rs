use super::{copies::files::{Folder, Pending}, migration, status};
use kuvo_store::{
    files,
    format::{self, Fields, ObjectFormat},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use thiserror::Error;

pub(super) const QUEUE: ObjectFormat = ObjectFormat::additive("Work Queue owner file");
pub(super) const LABELS: ObjectFormat = ObjectFormat::additive("Work Queue labels");
pub(super) const COLORS: [&str; 10] = [
    "coral", "orange", "amber", "lime", "mint", "sky", "indigo", "violet", "pink", "graphite",
];

#[derive(Debug, Error)]
pub(super) enum Error {
    #[error(transparent)]
    Format(#[from] format::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("{0}")]
    Migration(String),
    #[error("The Work Queue is still updating its copy. Try again in a moment.")]
    Transition,
    #[error("The Work Queue is still starting.")]
    Starting,
    #[error("The Work Queue is busy. Try again in a moment.")]
    Busy,
}

#[cfg(test)]
pub(super) fn exclusive(
    path: &Path,
    wait: std::time::Duration,
) -> io::Result<kuvo_store::locks::OwnedLock> {
    kuvo_store::locks::OwnedLock::acquire(path, wait).map_err(|error| {
        if error.kind() == io::ErrorKind::WouldBlock {
            return io::Error::new(
                io::ErrorKind::WouldBlock,
                "Kuvo Code is updating its link. Try again in a moment.",
            );
        }
        error
    })
}

/// The queue's writer lock (`.lock`), held while its files are changed. One held a second or more
/// is logged with what held it, for how long and how many queue files it read meanwhile.
#[must_use]
pub(crate) struct QueueLock {
    file: Option<kuvo_store::locks::LineLock>,
    root: PathBuf,
    hold: u64,
    since: std::time::Instant,
    by: &'static std::panic::Location<'static>,
    reads: u64,
}

impl QueueLock {
    #[track_caller]
    pub(super) fn take(root: &Path, wait: std::time::Duration) -> io::Result<Self> {
        Self::take_by(root, wait, std::panic::Location::caller(), super::memory::sequence())
    }

    pub(super) fn take_by(root: &Path, wait: std::time::Duration, by: &'static std::panic::Location<'static>, hold: u64) -> io::Result<Self> {
        let file = kuvo_store::locks::LineLock::acquire(&root.join(".lock"), wait).map_err(|error| {
            if error.kind() == io::ErrorKind::WouldBlock {
                return io::Error::new(io::ErrorKind::WouldBlock, "Kuvo Code is updating its link. Try again in a moment.");
            }
            error
        })?;
        super::memory::hold(root, hold);
        Ok(Self {
            file: Some(file),
            root: root.to_owned(),
            hold,
            since: std::time::Instant::now(),
            by,
            reads: reads(),
        })
    }
}

impl Drop for QueueLock {
    fn drop(&mut self) {
        let notify = super::memory::release(&self.root, self.hold);
        let held = self.since.elapsed();
        let files_read = reads().saturating_sub(self.reads);
        drop(self.file.take());
        if notify {
            notify_readers();
        }
        if held >= *LONG_HOLD {
            eprintln!(
                "{} Work Queue: held for {:.3} s by {}:{} ({} queue files read meanwhile).",
                // Round the full timestamp (not truncated milliseconds) for the diagnostic log.
                jiff::Timestamp::now().round(jiff::Unit::Millisecond).unwrap_or_else(|_| jiff::Timestamp::now()),
                held.as_secs_f64(),
                self.by.file(),
                self.by.line(),
                files_read,
            );
        }
    }
}

/// How long a hold is before it's logged: a second (every hold, with `KUVO_TEST_QUEUE_HOLDS` set,
/// for a test that measures them).
static LONG_HOLD: std::sync::LazyLock<std::time::Duration> = std::sync::LazyLock::new(|| {
    if std::env::var_os("KUVO_TEST_QUEUE_HOLDS").is_some() {
        std::time::Duration::ZERO
    } else {
        std::time::Duration::from_secs(1)
    }
});

/// Queue files (owner headers and items) this program read from disk.
static READS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(super) fn reads() -> u64 {
    READS.load(std::sync::atomic::Ordering::Relaxed)
}

/// A queue file is read from disk.
pub(super) fn read_one() {
    READS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

#[derive(Clone)]
pub(super) struct Store {
    pub root: PathBuf,
    startup: tokio::sync::watch::Sender<Startup>,
    /// The items as last read, with the stamps of the files they were read from: read again only
    /// after one of them changed. A busy coordinator's queue of a thousand items
    /// was parsed again five times for each change in the conversation list (#5165). (A
    /// stopgap: the items are to have one owner in memory, and rounds to run for their own
    /// inputs, #5264.)
    parsed: Arc<Mutex<Option<Parsed>>>,
    /// The read copy of the main computer's items, read as `parsed` is (`copies`).
    copied: Arc<Mutex<Option<Parsed>>>,
    /// A read crossing an authority rename must not mix the two snapshots.
    transition_epoch: Arc<std::sync::atomic::AtomicU64>,
    /// The pending transition's journal as last read, with the journals written or taken away in
    /// this process and its file's stamp then (`stable_read`).
    journal: Arc<Mutex<Option<(u64, files::FileStamp, Arc<PendingRead>)>>>,
}

/// Ordinary readers may use a standalone Store immediately; the resident opens its store
/// after the server can answer. No reader waits on a cold parse while holding an async worker.
#[derive(Clone, Default)]
enum Startup {
    Pending,
    #[default]
    Ready,
    Unsupported { family: String, found: String, current: u32 },
}

/// A pending journal as reads take it: what it makes of the queue, and each folder's items read
/// under it, once. (Nothing else writes the files it leaves alone while it's pending: every queue
/// writer holds the queue's lock and finishes a pending journal before it writes.)
pub(super) struct PendingRead {
    pending: Pending,
    own: std::sync::OnceLock<Arc<Vec<Item>>>,
    copy: std::sync::OnceLock<Arc<Vec<Item>>>,
}

impl PendingRead {
    /// A folder's items under this journal, read the first time they're asked for.
    fn folder(
        once: &std::sync::OnceLock<Arc<Vec<Item>>>,
        read: impl FnOnce() -> Result<Arc<Vec<Item>>, Error>,
    ) -> Result<Arc<Vec<Item>>, Error> {
        if let Some(items) = once.get() {
            return Ok(items.clone());
        }
        let items = read()?;
        Ok(once.get_or_init(|| items).clone())
    }
}

/// Readers briefly sample the journal on either side of a read. Only a
/// retry holds the turn throughout, to guarantee progress even when
/// transitions follow one another without a gap.
static JOURNAL_TURN: std::sync::RwLock<()> = std::sync::RwLock::new(());

/// The journals written or taken away in this process: with a journal's file stamp, which
/// journal a read took (a stamp alone can repeat, in an inode just freed within one clock tick).
static JOURNALS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Held while a transition's journal is written or taken away.
pub(super) fn journal_turn() -> std::sync::RwLockWriteGuard<'static, ()> {
    let turn = JOURNAL_TURN.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    JOURNALS.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    turn
}

/// A transition's journal, for a read.
enum Journal {
    /// None pending.
    Clear,
    /// One pending, and what it makes of the queue (which journal, to see it's still the one).
    Pending((u64, files::FileStamp), Arc<PendingRead>),
    /// One being replaced, or that can't be read: wait for it.
    Unsettled,
}

pub(super) struct TransitionGuard<'a>(&'a std::sync::atomic::AtomicU64);
impl Drop for TransitionGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }
}

/// All the items as `items` gives them, with the Work Queue writes made here and the stamps of the
/// files when they were read. (The count catches a file written again within one tick of the
/// file system's clock into an inode just freed, with its old size: a stamp alone can't.)
struct Parsed {
    /// The folder's version (`memory::list`) they were made at.
    version: u64,
    all: Arc<Vec<Item>>,
    /// The rows they were made of, by owner, in order.
    rows: Vec<(Arc<str>, Arc<super::storage::Row>)>,
    headers_complete: bool,
    /// A member resolves handoffs and deletions by ID before applying a delta.
    copy_owners: Arc<HashMap<String, Arc<str>>>,
    /// No ID is in two of them.
    unique: bool,
}

/// The Work Queue writes this program made.
static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl Store {
    pub fn new(home: &Path) -> Self {
        Self::at(home.join("run").join("work-queue"))
    }

    pub fn at(root: PathBuf) -> Self {
        Self {
            root,
            startup: tokio::sync::watch::channel(Startup::Ready).0,
            parsed: Arc::default(),
            copied: Arc::default(),
            transition_epoch: Arc::default(),
            journal: Arc::default(),
        }
    }

    pub(super) fn deferred(home: &Path) -> Self {
        let mut store = Self::new(home);
        store.startup = tokio::sync::watch::channel(Startup::Pending).0;
        store
    }

    pub(super) fn check_ready(&self) -> Result<(), Error> {
        match &*self.startup.borrow() {
            Startup::Pending => Err(Error::Starting),
            Startup::Unsupported { family, found, current } => Err(format::Error::Unsupported {
                family: family.clone(), found: found.clone(), current: *current,
            }.into()),
            Startup::Ready => Ok(()),
        }
    }

    pub(super) async fn wait_ready(&self) -> Result<(), Error> {
        let mut startup = self.startup.subscribe();
        let _ = startup.wait_for(|state| !matches!(state, Startup::Pending)).await;
        self.check_ready()
    }

    /// Read the authoritative rows before admitting queue handlers. A future item-file
    /// format holds this service closed, not the other services on this computer.
    pub(super) async fn load(&self, stopping: tokio_util::sync::CancellationToken) {
        let loaded = loop {
            if stopping.is_cancelled() { return; }
            let (store, cancel) = (self.clone(), stopping.clone());
            let loaded = tokio::task::spawn_blocking(move || {
                match migration::try_at_start(&store.root) {
                    Err(error @ (Error::Busy | Error::Format(format::Error::Unsupported { .. }))) => return Err(error),
                    Err(error) => eprintln!("Work Queue: its items couldn't be moved over to statuses yet ({error}): tried again on read."),
                    Ok(()) => {}
                }
                if cancel.is_cancelled() { return Ok(()); }
                store.stable_read(|pending| store.read_shared_items(pending))?;
                // A member's copy is replaceable: an unreadable copy must not
                // pin its queue closed after the main sends a valid one.
                if !cancel.is_cancelled() {
                    if let Err(error) = store.stable_read(|pending| store.read_copy_items(pending)) {
                        eprintln!("Work Queue copy unavailable on startup: {error}");
                    }
                }
                Ok(())
            }).await;
            if matches!(loaded, Ok(Err(Error::Busy))) {
                tokio::select! {
                    () = stopping.cancelled() => return,
                    () = kuvo_os::timer_fires::sleep(kuvo_os::timer_fires::Timer::WorkQueueExchange, std::time::Duration::from_millis(250)) => {},
                }
                continue;
            }
            break loaded;
        };
        if stopping.is_cancelled() { return; }
        let state = match loaded {
            Ok(Err(Error::Format(format::Error::Unsupported { family, found, current }))) => {
                eprintln!("Work Queue unavailable on startup: {} format version {found} is unsupported", family);
                Startup::Unsupported { family, found, current }
            }
            Ok(Err(error)) => {
                // Unreadable owners are refused by each read and write, and can be
                // repaired without a restart, as before.
                eprintln!("Work Queue unavailable on startup: {error}");
                Startup::Ready
            }
            Err(error) => {
                eprintln!("Work Queue startup task: {error}");
                Startup::Ready
            }
            Ok(Ok(())) => Startup::Ready,
        };
        self.startup.send_replace(state);
    }

    /// The items this computer keeps itself, as saved: on the main (or a computer alone), the whole
    /// queue. What its writers change; everything else reads `items`.
    pub fn kept(&self) -> Result<Vec<Item>, Error> {
        self.shared_items().map(|items| items.as_ref().clone())
    }

    /// `kept`, shared: for reading only, without a copy of each. Read again only after a queue
    /// file changed.
    pub(crate) fn shared_items(&self) -> Result<Arc<Vec<Item>>, Error> {
        self.check_ready()?;
        self.migrate_for_read()?;
        self.stable_read(|pending| self.read_shared_items(pending))
    }

    /// A publisher needs a completed edit. An in-flight journal can still
    /// be unwound on a refused local write and must never be mailed.
    pub(super) fn committed_items(&self) -> Result<Arc<Vec<Item>>, Error> {
        self.check_ready()?;
        // Readers can show the original rows after a failed migration.
        // Writers must report that failure before planning or admitting an edit.
        migration::migrate(&self.root)?;
        self.stable_read(|pending| {
            if pending.is_some() {
                return Err(Error::Transition);
            }
            self.read_shared_items(None)
        })
    }

    /// (Before a read, not during one: it may wait for the queue's lock.)
    fn migrate_for_read(&self) -> Result<(), Error> {
        match migration::migrate(&self.root) {
            Err(error @ Error::Format(format::Error::Unsupported { .. })) => return Err(error),
            Err(error) => eprintln!(
                "Work Queue: its items couldn't be moved over to statuses yet ({error}): shown as they are, and tried again."
            ),
            Ok(()) => {}
        }
        Ok(())
    }

    fn read_shared_items(&self, pending: Option<&PendingRead>) -> Result<Arc<Vec<Item>>, Error> {
        let view = pending.and_then(|read| Some((read, read.pending.own.as_ref()?)));
        // COMPAT(2027-03-11): (A computer whose own items went to the main keeps their files where they were, set
        // aside: read no more here, and found as they were by an older version.)
        // (A main taking over reads its whole queue from the journal, its moved one included.)
        // Goes when supported upgrades, restores and rollbacks no longer need the old records.
        if !matches!(view, Some((_, Folder::Exactly(_)))) && super::items::moved_path(self).exists() {
            return Ok(Arc::new(Vec::new()));
        }
        let queues = self.root.join("queues");
        match view {
            Some((read, view)) => PendingRead::folder(&read.own, || Self::parse_folder(&queues, &self.parsed, false, Some(view))),
            None => Self::parse_folder(&queues, &self.parsed, false, None),
        }
    }

    /// The read copy of the main computer's items (`copies`), each marked `on_main`: none on the
    /// main itself, or where there's no main that keeps the queue.
    pub(crate) fn copy_items(&self) -> Result<Arc<Vec<Item>>, Error> {
        self.check_ready()?;
        self.stable_read(|pending| self.read_copy_items(pending))
    }

    /// As committed, without the overlay of the member's own unmerged work.
    /// The caller holds the writer lock and has recovered any journal.
    pub(super) fn copy_owners(&self) -> Result<Arc<HashMap<String, Arc<str>>>, Error> {
        Self::parse_folder(&super::copies::files::copy_queues(self), &self.copied, true, None)?;
        let kept = self.copied.lock().expect("Work Queue items");
        Ok(kept.as_ref().expect("parsed copy").copy_owners.clone())
    }

    fn read_copy_items(&self, read: Option<&PendingRead>) -> Result<Arc<Vec<Item>>, Error> {
        let queues = super::copies::files::copy_queues(self);
        let copy = match read.and_then(|read| Some((read, read.pending.copy.as_ref()?))) {
            Some((read, view)) => PendingRead::folder(&read.copy, || Self::parse_folder(&queues, &self.copied, true, Some(view)))?,
            None => Self::parse_folder(&queues, &self.copied, true, None)?,
        };
        let pending = read.map(|read| &read.pending);
        match std::fs::symlink_metadata(self.root.join("copy-merges")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(copy),
            Err(error) => return Err(error.into()),
            Ok(_) => {}
        }
        // (What the journal leaves: its mark, and an earlier main's rows the main took out gone.)
        let mark = match pending.and_then(|pending| pending.mark.clone()) {
            Some(mark) => mark,
            None => super::copies::files::checked_mark(self)?,
        };
        let Some(mark) = mark else { return Ok(copy) };
        let gone = pending.map_or(&[][..], |pending| &pending.gone[..]);
        let mut pending = super::copies::files::pending_merges(self, &mark.setup)?;
        pending.retain(|row| !row.id().is_some_and(|id| gone.iter().any(|gone| gone == id)));
        if pending.is_empty() { return Ok(copy) }
        let mut items = copy.as_ref().clone();
        let mut positions: HashMap<String, usize> = items.iter().enumerate().map(|(i, item)| (item.id.clone(), i)).collect();
        for row in pending {
            let Some(mut item) = Item::read(&row.owner, &row.item) else { continue };
            item.on_main = true;
            if let Some(index) = positions.get(&item.id).copied() {
                if changed_at(&item) > changed_at(&items[index]) {
                    items[index] = item;
                }
            } else {
                positions.insert(item.id.clone(), items.len());
                items.push(item);
            }
        }
        Ok(Arc::new(items))
    }

    /// Every item this computer shows: the main's queue on the main, its read copy of it elsewhere
    /// (with its own items, until they've moved there), and the changes waiting for the main shown
    /// on them. Lists, `queue_list`, `queue_show` and every lookup read this.
    pub fn items(&self) -> Result<Vec<Item>, Error> {
        self.check_ready()?;
        self.migrate_for_read()?;
        self.stable_read(|pending| self.read_items(pending))
    }

    fn read_items(&self, pending: Option<&PendingRead>) -> Result<Vec<Item>, Error> {
        let own = self.read_shared_items(pending)?;
        let copy = self.read_copy_items(pending)?;
        let mut all = if copy.is_empty() {
            own.as_ref().clone()
        } else {
            let mut positions: HashMap<&str, usize> = HashMap::new();
            let mut all: Vec<Item> = Vec::with_capacity(own.len() + copy.len());
            for item in copy.iter().chain(own.iter()) {
                match positions.get(item.id.as_str()) {
                    Some(&index) if changed_at(&all[index]) >= changed_at(item) => {}
                    Some(&index) => all[index] = item.clone(),
                    None => {
                        positions.insert(&item.id, all.len());
                        all.push(item.clone());
                    }
                }
            }
            all
        };
        super::copies::waiting::overlay(self, &mut all)?;
        Ok(all)
    }

    pub(super) fn transition_guard(&self) -> TransitionGuard<'_> {
        self.transition_epoch.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        TransitionGuard(&self.transition_epoch)
    }

    // The durable journal fences interrupted writes; this per-store epoch
    // catches a live transition that starts and finishes during a read.
    //
    // A read never waits on a transition being written (#5567: a member's first copy of a large
    // queue refused every read for half a minute). A journal is the transition's commit point,
    // replayed after any crash, so a read while one is pending shows what it makes of the queue:
    // the files it doesn't touch, and its own rows for the ones it does. It reads the same
    // whether the transition is half way or not begun, and the same as once it's done.
    fn stable_read<T>(&self, mut read: impl FnMut(Option<&PendingRead>) -> Result<T, Error>) -> Result<T, Error> {
        use std::time::Duration;
        // (Only the time spent waiting counts: a read of a large queue may itself take a while.)
        let mut waited = Duration::ZERO;
        let mut retry = false;
        let turn = || JOURNAL_TURN.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            let reading = turn();
            let generation = JOURNALS.load(std::sync::atomic::Ordering::Acquire);
            let before = self.transition_epoch.load(std::sync::atomic::Ordering::Acquire);
            let read_as = match self.journal()? {
                Journal::Clear if before % 2 == 0 => Some(None),
                Journal::Pending(which, pending) => Some(Some((which, pending))),
                _ => None,
            };
            if let Some(read_as) = read_as {
                // Do not make a member holding the writer lock wait for a
                // large queue view to finish. Check the generation even
                // when there was no journal at either endpoint.
                let protected = retry.then_some(reading);
                let value = read(read_as.as_ref().map(|(_, pending)| pending.as_ref()));
                let _reading = protected.unwrap_or_else(turn);
                // (The same journal throughout, or none: else a transition began or ended meanwhile.)
                let now = self.journal_stamp()?.map(|stamp| (JOURNALS.load(std::sync::atomic::Ordering::Acquire), stamp));
                if generation == JOURNALS.load(std::sync::atomic::Ordering::Acquire)
                    && now == read_as.map(|(which, _)| which)
                    && before == self.transition_epoch.load(std::sync::atomic::Ordering::Acquire) {
                    return value;
                }
                if !retry {
                    retry = true;
                    continue;
                }
            } else {
                drop(reading);
            }
            if waited >= Duration::from_millis(250) {
                return Err(Error::Transition);
            }
            // (Only the moment a transition starts or ends, or one written by another process.)
            // A journal which cannot be read is still a refusal, never empty.
            std::thread::sleep(Duration::from_millis(5));
            waited += Duration::from_millis(5);
        }
    }

    fn journal_stamp(&self) -> Result<Option<files::FileStamp>, Error> {
        Ok(files::file_stamp(&super::copies::files::transition_path(self))?)
    }

    /// The pending transition's journal, read once for each one written.
    fn journal(&self) -> Result<Journal, Error> {
        let journals = JOURNALS.load(std::sync::atomic::Ordering::Acquire);
        let Some(stamp) = self.journal_stamp()? else {
            *self.journal.lock().expect("Work Queue journal") = None;
            return Ok(Journal::Clear);
        };
        if let Some((kept_journals, kept, pending)) = &*self.journal.lock().expect("Work Queue journal")
            && (*kept_journals, kept) == (journals, &stamp)
        {
            return Ok(Journal::Pending((journals, stamp), pending.clone()));
        }
        let Some(bytes) = files::read(&super::copies::files::transition_path(self))? else {
            return Ok(Journal::Unsettled);
        };
        if self.journal_stamp()?.as_ref() != Some(&stamp) {
            return Ok(Journal::Unsettled);
        }
        let Ok(pending) = super::copies::files::pending_of(&bytes) else {
            return Ok(Journal::Unsettled);
        };
        let pending = Arc::new(PendingRead { pending, own: Default::default(), copy: Default::default() });
        *self.journal.lock().expect("Work Queue journal") = Some((journals, stamp.clone(), pending.clone()));
        Ok(Journal::Pending((journals, stamp), pending))
    }

    /// A folder's items: as saved, or with `pending`, as a pending journal leaves them.
    fn parse_folder(
        queues: &Path,
        cache: &Mutex<Option<Parsed>>,
        on_main: bool,
        pending: Option<&Folder>,
    ) -> Result<Arc<Vec<Item>>, Error> {
        if let Some(pending) = pending {
            // (Not kept with the folder's version: its files change as it's written. `PendingRead`
            // keeps it for the journal.)
            return Ok(Arc::new(Self::items_of(Self::pending_items(queues, pending)?, on_main)));
        }
        // (Made again only once the folder's files changed, and then by one reader, the others
        // waiting for it: each item as kept, read once, the ones that didn't change moved over.)
        let mut kept = cache.lock().expect("Work Queue items");
        if let Some(parsed) = &*kept
            && parsed.version == super::memory::version(queues)?
        {
            return Ok(parsed.all.clone());
        }
        let (files, version) = super::memory::list(queues)?;
        let headers_complete = on_main || super::storage::ownerless(&files).is_empty();
        let mut rows = Vec::new();
        for file in super::storage::owner_paths(files)? {
            let Some(owner) = file
                .file_stem()
                .and_then(|name| name.to_str())
                .filter(|name| owner_id(name))
            else {
                continue;
            };
            let Some(owned) = super::storage::owner_rows(&file, owner)? else {
                continue;
            };
            let owner: Arc<str> = owner.into();
            rows.extend(owned.into_iter().map(|row| (owner.clone(), row)));
        }
        let mut ids = HashSet::with_capacity(rows.len());
        let unique = rows.iter().all(|(_, row)| row.value["id"].as_str().is_none_or(|id| ids.insert(id)));
        drop(ids);
        let all = Arc::new(match kept.take() {
            Some(before) if unique => Self::items_again(before, &rows, on_main),
            _ => Self::items_of(Self::owned_items(&rows), on_main),
        });
        let mut copy_owners = HashMap::new();
        if on_main {
            copy_owners.reserve(rows.len());
            for (owner, row) in &rows {
                if let Some(id) = row.value["id"].as_str() {
                    copy_owners.insert(id.to_owned(), owner.clone());
                }
            }
        }
        *kept = Some(Parsed {
            version,
            copy_owners: Arc::new(copy_owners),
            all: all.clone(),
            rows,
            unique,
            headers_complete,
        });
        Ok(all)
    }

    /// Rows already validated by the writer's snapshot. Owners are ordered by header
    /// filename. Once a multi-owner edit saves its first patch the version changes
    /// and subsequent reads go back through storage.
    pub(super) fn current_rows(&self, owner: &str) -> Option<Vec<Arc<super::storage::Row>>> {
        self.current(|parsed| {
            let start = parsed.rows.partition_point(|(name, _)| name.as_ref() < owner);
            parsed.rows[start..]
                .iter()
                .take_while(|(name, _)| name.as_ref() == owner)
                .map(|(_, row)| row.clone())
                .collect()
        })
    }

    /// Reuse the checks made while preparing the immutable snapshot. A
    /// changed directory or an interrupted handoff takes the repair path.
    fn current<T>(&self, read: impl FnOnce(&Parsed) -> T) -> Option<T> {
        let kept = self.parsed.lock().ok()?;
        let parsed = kept.as_ref()?;
        let version = super::memory::version(&self.root.join("queues")).ok()?;
        (parsed.version == version).then(|| read(parsed))
    }

    /// An immutable view can be committed with only a directory check
    /// while locked. A duplicated item or missing header needs repair first.
    pub(super) fn edit_version(&self, items: &Arc<Vec<Item>>) -> Option<u64> {
        let kept = self.parsed.lock().expect("Work Queue items");
        let parsed = kept.as_ref()?;
        (parsed.unique && parsed.headers_complete && Arc::ptr_eq(&parsed.all, items))
            .then_some(parsed.version)
    }

    pub(crate) fn own_ids_unique(&self) -> Option<bool> {
        self.current(|parsed| parsed.unique)
    }

    pub(super) fn headers_complete(&self) -> bool {
        self.current(|parsed| parsed.headers_complete) == Some(true)
    }

    /// The items of `rows`, as kept (`storage::Row::item`), by owner.
    fn owned_items(rows: &[(Arc<str>, Arc<super::storage::Row>)]) -> Vec<(String, Vec<Item>)> {
        let mut owners: Vec<(String, Vec<Item>)> = Vec::new();
        for (owner, row) in rows {
            if owners.last().is_none_or(|(last, _)| **last != **owner) {
                owners.push((owner.to_string(), Vec::new()));
            }
            if let Some(item) = row.item(owner) {
                owners.last_mut().expect("an owner").1.push(item.clone());
            }
        }
        owners
    }

    /// `rows`' items (each ID in one row), as `items_of` makes them, from `before`: an item whose
    /// row didn't change is moved over rather than copied. (With `before` shared with a reader, or
    /// made with an ID in two rows, they're all made again.)
    fn items_again(before: Parsed, rows: &[(Arc<str>, Arc<super::storage::Row>)], on_main: bool) -> Vec<Item> {
        let Parsed { all, rows: was, .. } = before;
        if all.len() != was.len() {
            return Self::items_of(Self::owned_items(rows), on_main);
        }
        let Ok(all) = Arc::try_unwrap(all) else {
            return Self::items_of(Self::owned_items(rows), on_main);
        };
        let mut moved: HashMap<*const super::storage::Row, (Arc<str>, Item)> = was.into_iter()
            .zip(all)
            .map(|((owner, row), item)| (Arc::as_ptr(&row), (owner, item)))
            .collect();
        rows.iter()
            .filter_map(|(owner, row)| match moved.remove(&Arc::as_ptr(row)) {
                Some((was, item)) if was == *owner => Some(item),
                _ => row.item(owner).cloned().map(|mut item| {
                    item.on_main = on_main;
                    item
                }),
            })
            .collect()
    }

    /// Each queue's items once a pending journal is applied, in the order its files will be read
    /// then. The files it rewrites aren't read (they may be half way there): its rows are.
    fn pending_items(queues: &Path, pending: &Folder) -> Result<Vec<(String, Vec<Item>)>, Error> {
        let read = |owner: &str, rows: &[Value]| rows.iter().filter_map(|row| Item::read(owner, row)).collect::<Vec<_>>();
        let mut owners: BTreeMap<String, Vec<Item>> = BTreeMap::new();
        if let Folder::Exactly(rows) = pending {
            owners.extend(rows.iter().filter(|(_, rows)| !rows.is_empty()).map(|(owner, rows)| (owner.clone(), read(owner, rows))));
            return Ok(owners.into_iter().collect());
        }
        let touched = |owner: &str| -> Option<BTreeSet<String>> {
            let Folder::Patched(patches) = pending else { return None };
            let patch = patches.get(owner)?;
            Some(patch.put.iter().filter_map(|row| row["id"].as_str()).map(str::to_owned)
                .chain(patch.remove.iter().cloned()).collect())
        };
        for file in super::storage::owner_paths(queue_files_kept(queues)?)? {
            let Some(owner) = file.file_stem().and_then(|name| name.to_str()).filter(|name| owner_id(name)) else {
                continue;
            };
            if matches!(pending, Folder::Owners(changes) if changes.contains_key(owner)) {
                continue;
            }
            let skip = touched(owner).unwrap_or_default();
            let Some(rows) = super::storage::owner_rows_except(&file, owner, &skip)? else {
                continue;
            };
            // COMPAT(2027-03-11): (A legacy file's own rows: its item files are all made new.)
            // Goes when supported upgrades, restores and rollbacks no longer need the old records.
            let items = rows.iter()
                .filter(|row| !row.value["id"].as_str().is_some_and(|id| skip.contains(id)))
                .filter_map(|row| row.item(owner).cloned())
                .collect();
            owners.insert(owner.to_owned(), items);
        }
        match pending {
            Folder::Owners(changes) => {
                for (owner, rows) in changes {
                    if !rows.is_empty() {
                        owners.insert(owner.clone(), read(owner, rows));
                    }
                }
            }
            Folder::Patched(patches) => {
                for (owner, patch) in patches {
                    // (A queue with no header and nothing put gets none.)
                    if patch.put.is_empty() && !owners.contains_key(owner) {
                        continue;
                    }
                    let items = owners.entry(owner.clone()).or_default();
                    items.extend(read(owner, &patch.put));
                    // (One file per item, read in the order of their names.)
                    items.sort_by(|a, b| a.id.cmp(&b.id));
                }
            }
            Folder::Exactly(_) => {}
        }
        Ok(owners.into_iter().collect())
    }

    /// Items of each queue's rows, the first of an ID in a queue, and the last changed of one in
    /// two queues.
    fn items_of(owners: Vec<(String, Vec<Item>)>, on_main: bool) -> Vec<Item> {
        let mut items: Vec<Option<Item>> = Vec::new();
        let mut positions: HashMap<String, usize> = HashMap::new();
        for (_, rows) in owners {
            let mut seen = HashSet::new();
            for mut item in rows {
                if !seen.insert(item.id.clone()) {
                    continue;
                }
                item.on_main = on_main;
                if let Some(&index) = positions.get(&item.id) {
                    if items[index]
                        .as_ref()
                        .is_some_and(|other| other.updated.at > item.updated.at)
                    {
                        continue;
                    }
                    items[index] = None;
                }
                positions.insert(item.id.clone(), items.len());
                items.push(Some(item));
            }
        }
        items.into_iter().flatten().collect()
    }
}

/// A row's stable fingerprint, unlike DefaultHasher, even across new builds.
pub(super) fn fingerprint(owner: &str, item: &impl Serialize) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(owner.as_bytes());
    hasher.update([0]);
    hasher.update(serde_json::to_vec(item).expect("serializing a saved JSON item"));
    kuvo_wire::keys::encode(&hasher.finalize())
}

/// When an item last changed: its last edit, or its deletion.
pub(super) fn changed_at(item: &Item) -> f64 {
    item.updated.at.max(item.removed.as_ref().map_or(0.0, |removed| removed.at))
}

#[derive(Clone, Serialize)]
pub(super) struct Stamp {
    pub at: f64,
    pub by: Value,
}

impl Stamp {
    fn read(value: Option<&Value>, fallback: &Self) -> Self {
        let Some(value) = value else {
            return fallback.clone();
        };
        let Some(at) = value.get("at").and_then(Value::as_f64) else {
            return fallback.clone();
        };
        Self {
            at,
            by: value
                .get("by")
                .and_then(who)
                .unwrap_or_else(|| fallback.by.clone()),
        }
    }
}

pub(super) fn who(value: &Value) -> Option<Value> {
    let fields = value.as_object()?;
    if fields.get("user").and_then(Value::as_bool) == Some(true) {
        return Some(json!({"user": true}));
    }
    if let (Some(session), Some(name)) = (value["session"].as_str(), value["name"].as_str()) {
        return Some(json!({"session": session, "name": name}));
    }
    let kept: Fields = fields
        .iter()
        .filter(|(key, value)| {
            key.encode_utf16().count() <= 40
                && match value {
                    Value::String(text) => text.encode_utf16().count() <= 200,
                    Value::Number(_) | Value::Bool(_) => true,
                    _ => false,
                }
        })
        .take(10)
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    (!kept.is_empty()).then_some(Value::Object(kept))
}

#[derive(Clone)]
/// (Its large parts are shared by its copies, so a list of every item is copied cheaply: each is
/// copied whole only where it's changed, `Arc::make_mut`.)
pub(super) struct Item {
    pub id: String,
    pub number: Option<f64>,
    pub owner: String,
    pub title: String,
    pub body: Arc<str>,
    pub status: String,
    pub order: f64,
    pub priority: String,
    pub labels: Vec<String>,
    pub created: Stamp,
    pub updated: Stamp,
    pub removed: Option<Stamp>,
    pub notes: Arc<Vec<Value>>,
    pub events: Arc<Vec<Value>>,
    pub files: Vec<Value>,
    pub links: Vec<Value>,
    pub sessions: Vec<Value>,
    pub handed: Vec<Value>,
    pub saved: Arc<Fields>,
    /// A read copy of the main computer's item: changed through the main (`copies`).
    pub on_main: bool,
    /// A change made here waits for the main to take it (`copies::waiting`).
    pub waiting: bool,
    /// Its fingerprint (`fingerprint`), made once for the saved fields it was read with (named
    /// by their address) and shared with each copy of it. (Only the store's own lists are
    /// fingerprinted, and they're never changed: a copy changed to be written isn't.)
    pub(super) digest: Arc<std::sync::OnceLock<(usize, String)>>,
}

impl Item {
    /// The minimum identity without which a saved item cannot be shown or changed.
    fn identity(value: &Value) -> Option<(&str, &str)> {
        let fields = value.as_object()?;
        let id = fields.get("id")?.as_str().filter(|id| item_id(id))?;
        let title = fields.get("title")?.as_str()?;
        Some((id, title))
    }

    pub(super) fn read(owner: &str, value: &Value) -> Option<Self> {
        let saved = value.as_object()?;
        let (id, title) = Self::identity(value)?;
        let (id, title) = (id.to_owned(), title.to_owned());
        let number = positive_integer(&value["number"]);
        let (status, labels) = match value["status"].as_str().filter(|status| !status.is_empty()) {
            Some(status) => {
                let mut seen = HashSet::new();
                let labels = array(saved.get("labels"))
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|id| label_id(id) && seen.insert(*id))
                    .take(20)
                    .map(str::to_owned)
                    .collect();
                (limit(status, 40), labels)
            }
            None => {
                let (status, label) = status::category(value["category"].as_str(), None);
                (
                    status.into(),
                    label.into_iter().map(str::to_owned).collect(),
                )
            }
        };
        let user = Stamp {
            at: 0.0,
            by: json!({"user": true}),
        };
        let created = Stamp::read(saved.get("created"), &user);
        let updated = Stamp::read(saved.get("updated"), &created);
        let removed = value["removed"]["at"]
            .as_f64()
            .map(|_| Stamp::read(saved.get("removed"), &user));
        let list = |key, valid: fn(&Value) -> bool| -> Vec<Value> {
            array(saved.get(key))
                .iter()
                .filter(|entry| valid(entry))
                .cloned()
                .collect()
        };
        let mut events = list("events", |entry| {
            entry["at"].is_number()
                && entry["kind"]
                    .as_str()
                    .is_some_and(|kind| !kind.is_empty() && kind.encode_utf16().count() <= 40)
                && who(&entry["by"]).is_some()
                && entry["by"].to_string().encode_utf16().count() <= 500
                && entry.to_string().encode_utf16().count() <= 2000
        });
        events.drain(..events.len().saturating_sub(50));
        Some(Self {
            id,
            number,
            owner: owner.into(),
            title,
            status,
            labels,
            created,
            updated,
            removed,
            events: Arc::new(events),
            body: value["body"].as_str().unwrap_or_default().into(),
            order: value["order"].as_f64().unwrap_or_default(),
            priority: value["priority"]
                .as_str()
                .filter(|id| status::PRIORITIES.iter().any(|priority| priority.id == *id))
                .unwrap_or("normal")
                .into(),
            notes: Arc::new(list("notes", |entry| {
                entry["at"].is_number() && entry["text"].is_string() && who(&entry["by"]).is_some()
            })),
            files: list("files", |entry| {
                entry["name"].as_str().is_some_and(file_name) && entry["size"].is_number()
            })
            .into_iter()
            .map(|mut entry| {
                // COMPAT(2027-03-11): (A file kept without its type, as an older version kept it: typed by its name,
                // as a file attached now is.)
                // Goes when supported upgrades, restores and rollbacks no longer need the old records.
                if !entry["type"].is_string() {
                    entry["type"] = super::attachments::staging::media_type(entry["name"].as_str().unwrap_or_default()).into();
                }
                entry
            })
            .collect(),
            links: list("links", |entry| entry["url"].is_string()),
            sessions: list("sessions", |entry| {
                entry["session"].as_str().is_some_and(session_id)
            }),
            handed: list("handed", |entry| {
                entry["from"].is_string() && entry["to"].is_string()
            }),
            saved: Arc::new(saved.clone()),
            on_main: false,
            waiting: false,
            digest: Arc::default(),
        })
    }

    /// A changed queue writes the same checked fields it reads, keeping newer fields.
    pub(super) fn normalized(mut self) -> Value {
        let mut saved = Arc::unwrap_or_clone(std::mem::take(&mut self.saved));
        for (key, value) in [
            ("id", self.id.into()),
            ("owner", self.owner.into()),
            ("title", self.title.into()),
            ("body", Value::from(&*self.body)),
            ("status", self.status.into()),
            ("order", self.order.into()),
            ("labels", self.labels.into()),
            ("notes", Arc::unwrap_or_clone(self.notes).into()),
            ("files", self.files.into()),
            ("links", self.links.into()),
            ("sessions", self.sessions.into()),
            ("created", json!(self.created)),
            ("updated", json!(self.updated)),
        ] {
            saved.insert(key.into(), value);
        }
        let number = self.number.map(Value::from);
        let priority = (self.priority != "normal").then(|| self.priority.into());
        let removed = self.removed.map(|removed| json!(removed));
        for (key, value) in [
            ("number", number),
            ("priority", priority),
            ("removed", removed),
            ("category", None),
        ] {
            if let Some(value) = value {
                saved.insert(key.into(), value);
            } else {
                saved.remove(key);
            }
        }
        for (key, checked) in [("events", Arc::unwrap_or_clone(self.events)), ("handed", self.handed)] {
            if saved.get(key).is_some_and(Value::is_array) {
                saved.insert(key.into(), checked.into());
            } else {
                saved.remove(key);
            }
        }
        for name in ["wanted", "importedAs"] {
            if self
                .saved
                .get(name)
                .is_some_and(|value| positive_integer(value).is_none())
            {
                saved.remove(name);
            }
        }
        for name in ["backGranted", "stays"] {
            if saved.get(name).is_some_and(|value| *value != true) {
                saved.remove(name);
            }
        }
        if saved
            .get("doneAt")
            .is_some_and(|value| !value.is_number())
        {
            saved.remove("doneAt");
        }
        if saved
            .get("handedBy")
            .is_some_and(|value| !value.as_str().is_some_and(owner_id))
        {
            saved.remove("handedBy");
        }
        if let Some(fields) = saved
            .get_mut("progress")
            .and_then(Value::as_object_mut)
        {
            fields.retain(|key, value| {
                (key == "note" && value.is_string()) || (key == "value" && value.is_number())
            });
        } else {
            saved.remove("progress");
        }
        if saved
            .get("source")
            .is_some_and(|source| !source["kind"].is_string() || !source["ref"].is_string())
        {
            saved.remove("source");
        }
        Value::Object(saved)
    }

    /// Its fingerprint as the main counts it for its copies (`copies::publish`): made once for
    /// the fields it was read with, again for a copy whose fields were changed since.
    pub(super) fn digest(&self) -> String {
        let fields = Arc::as_ptr(&self.saved) as usize;
        if let Some((made, digest)) = self.digest.get()
            && *made == fields
        {
            return digest.clone();
        }
        let digest = fingerprint(&self.owner, &*self.saved);
        let _ = self.digest.set((fields, digest.clone()));
        digest
    }

    pub fn source(&self) -> Option<&Value> {
        self.saved
            .get("source")
            .filter(|source| source["kind"].is_string() && source["ref"].is_string())
    }

    pub(crate) fn handed_by(&self) -> Option<&str> {
        self.saved
            .get("handedBy")
            .and_then(Value::as_str)
            .filter(|id| owner_id(id))
    }
}

pub(super) fn valid_item(value: &Value) -> bool { Item::identity(value).is_some() }

pub(super) fn positive_integer(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .filter(|number| *number > 0.0 && number.fract() == 0.0)
}

pub(super) fn array(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

pub(super) fn owner_id(id: &str) -> bool {
    id == "usr_you"
        || session_id(id)
        || id.strip_prefix("grp_").is_some_and(|tail| {
            bounded_ascii(tail, 1, 60, |byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit()
            })
        })
}

pub(super) fn session_id(id: &str) -> bool {
    id.strip_prefix("ses_")
        .is_some_and(|tail| bounded_ascii(tail, 1, 60, |byte| byte.is_ascii_alphanumeric()))
}

pub(super) fn item_id(id: &str) -> bool {
    id.strip_prefix("wqi_").is_some_and(|tail| {
        bounded_ascii(tail, 20, 20, |byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
        })
    })
}

pub(super) fn label_id(id: &str) -> bool {
    id.strip_prefix("lbl_")
        .or_else(|| id.strip_prefix("cat_"))
        .is_some_and(|tail| {
            bounded_ascii(tail, 1, 40, |byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'
            })
        })
}

fn bounded_ascii(text: &str, min: usize, max: usize, test: impl Fn(u8) -> bool) -> bool {
    (min..=max).contains(&text.len()) && text.bytes().all(test)
}

pub(super) fn file_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && name.encode_utf16().count() <= 200
        && !name.contains(['/', '\\', '\0'])
}

pub(super) fn plain_name(text: &str) -> String {
    text.split(|ch: char| ch.is_whitespace() || matches!(ch, '\0'..='\u{001f}' | '\u{007f}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

pub(super) fn limit(text: &str, units: usize) -> String {
    let mut used = 0;
    text.chars()
        .take_while(|ch| {
            used += ch.len_utf16();
            used <= units
        })
        .collect()
}

pub(super) fn queue_files(folder: &Path) -> Vec<PathBuf> {
    queue_files_checked(folder).unwrap_or_default()
}

/// A queue folder's files (`queues`, `copy/queues`), as kept in memory (`memory`).
pub(super) fn queue_files_kept(folder: &Path) -> Result<Vec<PathBuf>, Error> {
    Ok(super::memory::list(folder)?.0)
}

pub(super) fn queue_files_checked(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut names = files::list_checked(folder)?;
    names.retain(|name| name.to_str().is_some_and(|name| name.ends_with(".json")));
    names.sort();
    Ok(names.into_iter().map(|name| folder.join(name)).collect())
}

/// An owner document is authoritative. Malformed and temporarily unreadable
/// files both stay in place; neither constitutes permission to start an empty queue.
pub(super) fn read_owner_fields(path: &Path, owner: &str) -> Result<Option<Fields>, Error> {
    super::storage::read_owner(path, owner)
}

pub(super) fn read(path: &Path, schema: ObjectFormat) -> Result<Option<Fields>, Error> {
    match schema.read(path) {
        Ok(record) => Ok(record.map(|record| record.fields)),
        Err(error @ format::Error::Unsupported { .. }) => Err(error.into()),
        Err(_) => Ok(None),
    }
}

pub(super) fn write(path: &Path, schema: ObjectFormat, fields: Fields) -> io::Result<()> {
    // (Counted before, so a read meanwhile is read again; told after, once it's there to read.)
    WRITES.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    let written = files::write_atomic(path, &serde_json::to_vec(&schema.encode(fields))?);
    wrote_files([path]);
    written
}

/// Each Work Queue write this program made, as it's made: for what follows the queue, the copy of
/// the main's and what waits for it included (#5340).
static WRITTEN: std::sync::LazyLock<tokio::sync::watch::Sender<u64>> =
    std::sync::LazyLock::new(|| tokio::sync::watch::channel(0).0);

/// Queue files are about to be written here (`wrote` follows): a read meanwhile is read again.
pub(super) fn writing() {
    WRITES.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
}

/// Queue files are written here, without saying which: every file is checked again.
pub(super) fn wrote(store: &Store) {
    super::memory::unnamed(&store.root);
    wrote_state(&store.root);
}

/// The queue files at `paths` were written or removed here: read again (`memory`).
pub(super) fn wrote_files<'a>(paths: impl IntoIterator<Item = &'a Path>) {
    let mut paths = paths.into_iter().peekable();
    let Some(&first) = paths.peek() else {
        return;
    };
    super::memory::written(paths);
    wrote_state(first);
}

/// A file of the queue's beside its items (a journal, a mark) is written here.
pub(super) fn wrote_state(path: &Path) {
    if !super::memory::defer_notice(path) {
        notify_readers();
    }
}

fn notify_readers() {
    let count = WRITES.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1;
    WRITTEN.send_replace(count);
}

/// Told after each committed batch of Work Queue writes in this process.
pub(super) fn writes() -> tokio::sync::watch::Receiver<u64> {
    WRITTEN.subscribe()
}

#[cfg(test)]
mod costs {
    use super::*;

    #[test]
    fn a_member_writes_while_a_reader_builds_its_view() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let mut reads = 0;
        let result = std::thread::scope(|scope| {
            store
                .stable_read(|_| {
                    reads += 1;
                    if reads == 1 {
                        let (sent, received) = std::sync::mpsc::channel();
                        scope.spawn(move || {
                            let _turn = journal_turn();
                            let _ = sent.send(());
                        });
                        received
                            .recv_timeout(std::time::Duration::from_secs(2))
                            .expect("the journal must not wait for an unrelated view");
                    }
                    Ok(reads)
                })
                .unwrap()
        });
        assert!(result > 1, "a read crossing a journal change must retry");
    }

    /// What the in-memory steps of a change cost at a queue's sizes: run by hand.
    #[test]
    #[ignore = "a measurement: run by hand"]
    fn measure_in_memory_steps() {
        for count in [150usize, 1_500, 6_000] {
            let word = "measured ";
            let rows: Vec<Value> = (0..count).map(|i| {
                let user = json!({"user":true});
                let agent = json!({"session":"ses_generated","name":"Generated work"});
                json!({
                    "id":format!("wqi_{i:020}"), "number":i + 1, "owner":"usr_you", "title":format!("Generated item {i}"),
                    "body":word.repeat(170), "status":"todo", "order":i, "labels":[],
                    "notes":(0..3).map(|n| json!({"at":n,"by":if n % 2 == 0 { &user } else { &agent },"text":word.repeat(35)})).collect::<Vec<_>>(),
                    "events":(0..10).map(|n| json!({"at":n,"by":&agent,"kind":"moved","from":"todo","to":"in-progress"})).collect::<Vec<_>>(),
                    "links":[{"url":format!("https://example.com/work/{i}")}],
                    "sessions":[{"session":"ses_generated","since":1}],
                    "created":{"at":1,"by":&user}, "updated":{"at":1,"by":&user},
                })
            }).collect();
            let bytes: Vec<Vec<u8>> = rows.iter().map(|row| serde_json::to_vec(&json!({"formatVersion":1,"owner":"usr_you","items":[row]})).unwrap()).collect();
            let time = |what: &str, work: &mut dyn FnMut()| {
                let started = std::time::Instant::now();
                for _ in 0..5 { work(); }
                eprintln!("{count:>5} items: {what:<28} {:>8.2} ms", started.elapsed().as_secs_f64() * 1e3 / 5.0);
            };
            time("parse every file", &mut || { std::hint::black_box(bytes.iter().map(|b| serde_json::from_slice::<Value>(b).unwrap()).count()); });
            let items: Vec<Item> = rows.iter().filter_map(|row| Item::read("usr_you", row)).collect();
            time("Item::read of every row", &mut || { std::hint::black_box(rows.iter().filter_map(|row| Item::read("usr_you", row)).count()); });
            time("clone every row", &mut || { std::hint::black_box(rows.clone()); });
            time("clone every Item", &mut || { std::hint::black_box(items.clone()); });
            time("compare every row", &mut || { std::hint::black_box(rows == rows.clone()); });
            time("hash every item", &mut || { std::hint::black_box(items.iter().map(|item| fingerprint(&item.owner, &*item.saved)).count()); });
        }
    }
}
