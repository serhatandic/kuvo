//! One native watcher per runtime, shared across logical folder subscriptions.

use crate::platform::{Platform, is_wsl_windows_drive};
use crate::timer_fires::{self, Timer};
#[cfg(target_os = "linux")]
mod mounts;
#[cfg(target_os = "linux")]
pub(crate) use mounts::MountChanges;
mod poll;
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::{
    sync::{broadcast, mpsc, oneshot, watch as state_watch},
    task::JoinHandle,
    time::Instant,
};

#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    pub recursive: bool,
    pub create: bool,
}

#[derive(Clone, Debug)]
pub enum Notice {
    /// Paths are relative to the watched folder. An unknown change is a Rescan.
    Changed {
        paths: Vec<PathBuf>,
    },
    /// Look again after starting, after raising coverage, or when events may have been lost.
    Rescan,
    Failed(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Backend {
    Native,
    Poll,
}

struct Entry {
    id: u64,
    prefer_native: bool,
    notices: broadcast::Sender<Notice>,
    backend: state_watch::Sender<Backend>,
    recursive: bool,
    subscribers: usize,
    interests: Vec<Arc<Targets>>,
    polling: Option<poll::Poll>,
    expiry: u64,
}

enum Command {
    Open {
        folder: PathBuf,
        targets: Arc<Targets>,
        reply: oneshot::Sender<io::Result<Subscription>>,
    },
    Close {
        folder: PathBuf,
        targets: Arc<Targets>,
        id: u64,
        at: Instant,
    },
    Expire {
        folder: PathBuf,
        id: u64,
        expiry: u64,
    },
    Count(oneshot::Sender<usize>),
    Event(Backend, notify::Result<Event>),
    /// A stream handed over to a newer one ends (`Worker::hand_over`).
    Retire(u64),
    #[cfg(target_os = "linux")]
    Mounts(BTreeSet<PathBuf>),
}

/// How long a native stream handed over to a newer one keeps reporting, so that nothing that
/// happened just before the newer one started is lost.
const HANDOVER: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub struct WatchHub {
    commands: mpsc::UnboundedSender<Command>,
}

impl Default for WatchHub {
    fn default() -> Self {
        // One default registry per resident runtime. Services can keep their
        // own subscription handles without opening duplicate native watchers
        // for the same folder (inotify has a per-user instance limit).
        // Weak senders don't extend the lifetime of an exited test/runtime.
        static DEFAULTS: OnceLock<
            Mutex<HashMap<tokio::runtime::Id, mpsc::WeakUnboundedSender<Command>>>,
        > = OnceLock::new();
        let runtime = tokio::runtime::Handle::current().id();
        let mut defaults = DEFAULTS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap();
        defaults.retain(|_, sender| sender.upgrade().is_some_and(|sender| !sender.is_closed()));
        if let Some(commands) = defaults
            .get(&runtime)
            .and_then(mpsc::WeakUnboundedSender::upgrade)
        {
            return Self { commands };
        }
        let hub = Self::new(Duration::from_millis(500), Duration::from_secs(1), false);
        defaults.insert(runtime, hub.commands.downgrade());
        hub
    }
}

impl WatchHub {
    /// Keep one registry in the resident and pass its handle to every folder-watch caller.
    /// A Tokio runtime with time enabled owns the registry's task.
    pub fn new(grace: Duration, poll_interval: Duration, force_poll: bool) -> Self {
        assert!(!poll_interval.is_zero(), "poll interval must be positive");
        let (commands, inbox) = mpsc::unbounded_channel();
        let worker = Worker {
            entries: BTreeMap::new(),
            next_id: 0,
            commands: commands.downgrade(),
            grace,
            poll_interval,
            force_poll,
            native: None,
            native_roots: BTreeMap::new(),
            retiring: BTreeMap::new(),
            handovers: 0,
        };
        tokio::spawn(worker.run(inbox));
        Self { commands }
    }

    /// Includes watchers retained during their reconnection grace period.
    pub async fn watched_folders(&self) -> io::Result<usize> {
        let (reply, response) = oneshot::channel();
        self.send(Command::Count(reply))?;
        response.await.map_err(|_| worker_stopped())
    }

    pub async fn subscribe(
        &self,
        folder: impl AsRef<Path>,
        options: Options,
    ) -> io::Result<Subscription> {
        let targets = Targets { recursive: options.recursive, all: true, ..Targets::default() };
        self.subscribe_to(folder.as_ref(), options.create, targets).await
    }

    async fn subscribe_to(&self, folder: &Path, create: bool, targets: Targets) -> io::Result<Subscription> {
        let folder = folder.to_owned();
        let folder = tokio::task::spawn_blocking(move || {
            if create {
                std::fs::create_dir_all(&folder)?;
            }
            let folder = folder.canonicalize()?;
            if !folder.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::NotADirectory,
                    "watch target must be a folder",
                ));
            }
            Ok(folder)
        })
        .await
        .map_err(io::Error::other)??;
        let (reply, response) = oneshot::channel();
        self.send(Command::Open {
            folder,
            targets: Arc::new(targets),
            reply,
        })?;
        response.await.map_err(|_| worker_stopped())?
    }

    fn send(&self, command: Command) -> io::Result<()> {
        self.commands.send(command).map_err(|_| worker_stopped())
    }
}

fn worker_stopped() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "folder watch registry stopped")
}

struct Worker {
    /// Sorted by their components: the folders under a path follow it (`Worker::under`).
    entries: BTreeMap<PathBuf, Entry>,
    next_id: u64,
    commands: mpsc::WeakUnboundedSender<Command>,
    grace: Duration,
    poll_interval: Duration,
    force_poll: bool,
    native: Option<RecommendedWatcher>,
    native_roots: BTreeMap<PathBuf, bool>,
    /// Streams handed over to a newer one, still reporting until they're retired.
    retiring: BTreeMap<u64, RecommendedWatcher>,
    handovers: u64,
}

impl Worker {
    async fn run(mut self, mut inbox: mpsc::UnboundedReceiver<Command>) {
        #[cfg(target_os = "linux")]
        let _mounts = mounts::listen(self.commands.clone()).await;
        let mut next = None;
        while let Some(command) = match next.take() {
            Some(command) => Some(command),
            None => inbox.recv().await,
        } {
            let configure = match command {
                Command::Open {
                    folder,
                    targets,
                    reply,
                } => {
                    // (Those asked for together, as while Kuvo starts, share one new stream.)
                    let mut asked = vec![(folder, targets, reply)];
                    while let Ok(command) = inbox.try_recv() {
                        let Command::Open { folder, targets, reply } = command else {
                            next = Some(command);
                            break;
                        };
                        asked.push((folder, targets, reply));
                    }
                    asked.retain(|(_, _, reply)| !reply.is_closed());
                    let Some(worker) = self.off_the_runtime(|worker| worker.open(asked)).await else { return };
                    self = worker;
                    false
                }
                Command::Close { folder, id, at, targets } => self.close(folder, id, at, &targets),
                Command::Expire { folder, id, expiry } => {
                    if self.entries.get(&folder).is_some_and(|entry| {
                        entry.id == id && entry.subscribers == 0 && entry.expiry == expiry
                    }) {
                        self.entries.remove(&folder);
                        true
                    } else {
                        false
                    }
                }
                Command::Count(reply) => {
                    let _ = reply.send(self.entries.len());
                    false
                }
                Command::Event(backend, event) => self.report(backend, event),
                #[cfg(target_os = "linux")]
                Command::Mounts(changes) => {
                    let Some(worker) = self.off_the_runtime(|worker| worker.remount(changes)).await else { return };
                    self = worker;
                    false
                }
                Command::Retire(handover) => {
                    if let Some(stream) = self.retiring.remove(&handover) {
                        end(stream);
                    }
                    false
                }
            };
            if configure {
                let Some(worker) = self.off_the_runtime(Self::configure).await else { return };
                self = worker;
            }
        }
        let _ = tokio::task::spawn_blocking(move || drop(self)).await;
    }

    /// Does `work` on a blocking thread. None as the runtime stops, which refuses it: nothing is
    /// watched any more. (A panic in it goes on as it is.)
    async fn off_the_runtime(mut self, work: impl FnOnce(&mut Self) + Send + 'static) -> Option<Self> {
        let done = tokio::task::spawn_blocking(move || {
            work(&mut self);
            self
        });
        match done.await {
            Ok(worker) => Some(worker),
            Err(ended) if ended.is_cancelled() => None,
            Err(panicked) => std::panic::resume_unwind(panicked.into_panic()),
        }
    }

    /// Watch each folder asked for, the streams configured once for them all, and answer.
    fn open(&mut self, asked: Vec<(PathBuf, Arc<Targets>, oneshot::Sender<io::Result<Subscription>>)>) {
        let mut needs_setup = false;
        for (folder, targets, _) in &asked {
            match self.entries.get_mut(folder) {
                Some(entry) => {
                    entry.interests.push(targets.clone());
                    if entry.polling.is_none() && (entry.recursive || !targets.recursive) {
                        continue;
                    }
                    entry.recursive |= targets.recursive;
                }
                None => {
                    self.next_id += 1;
                    let (notices, _) = broadcast::channel(128);
                    let (backend, _) = state_watch::channel(Backend::Native);
                    self.entries.insert(
                        folder.clone(),
                        Entry {
                            id: self.next_id,
                            notices,
                            backend,
                            prefer_native: !self.force_poll && !requires_polling(folder),
                            recursive: targets.recursive,
                            interests: vec![targets.clone()],
                            polling: None,
                            subscribers: 0,
                            expiry: 0,
                        },
                    );
                }
            }
            needs_setup = true;
        }
        if needs_setup {
            self.configure();
        }
        for (folder, targets, reply) in asked {
            let _ = reply.send(self.subscription(folder, targets));
        }
    }

    fn subscription(&mut self, folder: PathBuf, targets: Arc<Targets>) -> io::Result<Subscription> {
        let commands = self.commands.upgrade().ok_or_else(worker_stopped)?;
        let entry = self
            .entries
            .get_mut(&folder)
            .ok_or_else(|| io::Error::other("could not watch folder"))?;
        entry.subscribers += 1;
        Ok(Subscription {
            commands,
            folder,
            id: entry.id,
            rx: entry.notices.subscribe(),
            backend: entry.backend.subscribe(),
            targets,
            initial: true,
        })
    }

    fn callback(&self, backend: Backend) -> impl FnMut(notify::Result<Event>) + Send + 'static {
        let commands = self.commands.clone();
        move |event| {
            // A reader can see a newly created or truncated record before the
            // writer finishes. Linux reports the completed write as an access
            // event; keep that notification, but ignore ordinary reads/opens.
            if event.as_ref().is_ok_and(|event| {
                event.kind.is_access()
                    && !matches!(event.kind,
                        notify::EventKind::Access(notify::event::AccessKind::Close(
                            notify::event::AccessMode::Write)))
            }) {
                return;
            }
            if let Some(commands) = commands.upgrade() {
                let _ = commands.send(Command::Event(backend, event));
            }
        }
    }

    fn configure(&mut self) {
        // notify's inotify backend removes all descendants when unwatching
        // a recursive root. Keep physical recursive watches disjoint; a
        // logical child shares its closest recursive ancestor's coverage.
        let mut native = BTreeMap::new();
        let mut candidates: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.prefer_native)
            .map(|(path, entry)| (path.clone(), entry.recursive))
            .collect();
        candidates.sort_by_key(|(path, _)| path.components().count());
        for (path, recursive) in &candidates {
            if !covered(&native, path, *recursive) {
                native.insert(path.clone(), *recursive);
            }
        }

        let previous = self.native_roots.clone();
        // On macOS changing any root restarts the one FSEvents stream, and what happens while it
        // restarts is lost: every folder it covers would have to be looked at again. A new stream
        // takes over first instead, the old one reporting on a while beside it.
        let handed_over = cfg!(target_os = "macos")
            && self.native.is_some()
            && !native.is_empty()
            && native != self.native_roots
            && self.hand_over(&native);
        if self.native.is_none() && !native.is_empty() {
            self.native = notify::recommended_watcher(self.callback(Backend::Native)).ok();
        }
        if let Some(watcher) = &mut self.native
            && !handed_over
            && native != self.native_roots
        {
            // Batch updates: FSEvents otherwise stops and restarts its stream
            // separately for every root. Remove obsolete coverage first;
            // inotify's recursive unwatch also drops descendant descriptors.
            let mut paths = watcher.paths_mut();
            self.native_roots.retain(|path, recursive| {
                if native.get(path) == Some(recursive) {
                    true
                } else {
                    let _ = paths.remove(path);
                    false
                }
            });
            // Only a successfully registered ancestor covers a child. If a
            // recursive root failed partway through, try each child in turn.
            for (path, recursive) in candidates {
                if covered(&self.native_roots, &path, recursive) {
                    continue;
                }
                match paths.add(&path, mode(recursive)) {
                    Ok(()) => { self.native_roots.insert(path, recursive); }
                    Err(error) => {
                        if self.entries[&path].polling.is_none() {
                            eprintln!("Kuvo couldn't watch a folder natively, checking for changes instead: {:?}", error.kind);
                        }
                        let _ = paths.remove(&path);
                    }
                }
            }
            if paths.commit().is_err() {
                self.native_roots.clear();
                self.native = None;
            }
        }
        if self.native_roots.is_empty() {
            self.native = None;
        }
        self.entries.retain(|path, entry| {
            let mut rearmed = false;
            let backend = if entry.prefer_native && covered(&self.native_roots, path, entry.recursive) {
                entry.polling = None;
                Backend::Native
            } else {
                let mut targets = Targets::default();
                for wanted in &entry.interests {
                    targets.all |= wanted.all;
                    targets.recursive |= wanted.all && wanted.recursive;
                    targets.names.extend(wanted.names.iter().cloned());
                    targets.child_names.extend(wanted.child_names.iter().cloned());
                }
                if entry.polling.as_ref().is_none_or(|poll| !poll.watches(&targets)) {
                    entry.polling = Some(poll::Poll::start(path.clone(), targets, entry.notices.clone(), self.poll_interval));
                    rearmed = true;
                }
                Backend::Poll
            };
            let changed = entry.backend.send_if_modified(|current| {
                if *current == backend {
                    false
                } else {
                    *current = backend;
                    true
                }
            });
            // Reconfiguration can lose notifications. On macOS changing any
            // root restarts the FSEvents stream; elsewhere only overlapping
            // roots lose coverage.
            if changed || rearmed
                || (backend == Backend::Native
                    && previous != self.native_roots
                    && ((cfg!(target_os = "macos") && !handed_over)
                        || previous.iter().chain(self.native_roots.iter()).any(
                            |(root, recursive)| {
                                (previous.get(root) != self.native_roots.get(root))
                                    && (root == path || (*recursive && path.starts_with(root)))
                            },
                        )))
            {
                let _ = entry.notices.send(Notice::Rescan);
            }
            true
        });
    }

    /// A new native stream for `roots`, started before the current one is retired: no moment
    /// goes unwatched. Whether it took over.
    fn hand_over(&mut self, roots: &BTreeMap<PathBuf, bool>) -> bool {
        let Ok(mut next) = notify::recommended_watcher(self.callback(Backend::Native)) else {
            return false;
        };
        let mut watched = BTreeMap::new();
        let mut paths = next.paths_mut();
        for (path, recursive) in roots {
            if paths.add(path, mode(*recursive)).is_ok() {
                watched.insert(path.clone(), *recursive);
            } else {
                let _ = paths.remove(path);
            }
        }
        if paths.commit().is_err() {
            return false;
        }
        if let Some(old) = self.native.replace(next) {
            self.handovers += 1;
            let handover = self.handovers;
            self.retiring.insert(handover, old);
            // (A burst of changes keeps two at most: the one before covers the moment the newest
            // started; older ones are long covered.)
            while self.retiring.len() > 2 {
                if let Some((_, stream)) = self.retiring.pop_first() {
                    end(stream);
                }
            }
            let commands = self.commands.clone();
            tokio::spawn(async move {
                timer_fires::sleep(Timer::FileWatchHandover, HANDOVER).await;
                if let Some(commands) = commands.upgrade() {
                    let _ = commands.send(Command::Retire(handover));
                }
            });
        }
        self.native_roots = watched;
        true
    }

    /// Tells an event to the folders it concerns. The folders are sorted by their components, so
    /// an event looks up only the folders above each of its paths and, for a removal or a rescan,
    /// the run of folders under it: never every folder watched (#5260).
    fn report(&mut self, backend: Backend, event: notify::Result<Event>) -> bool {
        let ours = |entry: &Entry| *entry.backend.borrow() == backend;
        let mut lost = Vec::new();
        match &event {
            // (Events the system dropped, from any folder of the stream: all look again.)
            Ok(event)
                if event.paths.is_empty()
                    || event.need_rescan()
                        && event.info().is_some_and(|info| info.contains("dropped")) =>
            {
                for entry in self.entries.values().filter(|entry| ours(entry)) {
                    let _ = entry.notices.send(Notice::Rescan);
                }
            }
            // What a folder's own events can't say is under that folder: only the folders it
            // overlaps look again. A burst of builds in one project once had every folder
            // watched anywhere look at everything again (#5165).
            Ok(event) if event.need_rescan() => {
                for folder in self.overlapping(&event.paths) {
                    let entry = &self.entries[folder];
                    if ours(entry) {
                        let _ = entry.notices.send(Notice::Rescan);
                    }
                }
            }
            Ok(event) => {
                // A root or ancestor can disappear or be atomically
                // replaced. Discard the stale registration so a retry
                // really watches the new directory, not the old inode.
                if event.kind.is_remove()
                    || matches!(
                        event.kind,
                        notify::EventKind::Modify(notify::event::ModifyKind::Name(
                            notify::event::RenameMode::From
                                | notify::event::RenameMode::Both
                                | notify::event::RenameMode::Any
                                | notify::event::RenameMode::Other
                        ))
                    )
                {
                    let gone: BTreeSet<&Path> = event
                        .paths
                        .iter()
                        .flat_map(|path| self.under(path))
                        .filter(|folder| ours(&self.entries[*folder]))
                        .collect();
                    for folder in gone {
                        let _ = self.entries[folder]
                            .notices
                            .send(Notice::Failed("watched folder moved or removed".into()));
                        lost.push(folder.to_owned());
                    }
                }
                // Each folder above a path, with the paths under it in the event's order.
                let mut changed = BTreeMap::<&Path, Vec<PathBuf>>::new();
                for path in &event.paths {
                    for (folder, entry) in self.above(path) {
                        if !ours(entry) || lost.iter().any(|gone| gone == folder) {
                            continue;
                        }
                        let relative = path.strip_prefix(folder).expect("a folder above the path");
                        if only_opened(relative, &event.kind) {
                            continue;
                        }
                        // ReadDirectoryChangesW watches a directory's contents,
                        // not its own metadata. A recursively watched ancestor
                        // also reports metadata changes to the logical root:
                        // writing a child can change that directory's stamp.
                        // Do not turn those into a change of every named file.
                        if cfg!(windows)
                            && relative.as_os_str().is_empty()
                            && event.kind.is_modify()
                            && !matches!(
                                event.kind,
                                notify::EventKind::Modify(notify::event::ModifyKind::Name(_))
                            )
                        {
                            continue;
                        }
                        changed.entry(folder).or_default().push(relative.to_owned());
                    }
                }
                for (folder, paths) in changed {
                    let _ = self.entries[folder].notices.send(Notice::Changed { paths });
                }
            }
            Err(error) => {
                let folders: Vec<&Path> = if error.paths.is_empty() {
                    self.entries.keys().map(PathBuf::as_path).collect()
                } else {
                    self.overlapping(&error.paths).into_iter().collect()
                };
                for folder in folders {
                    let entry = &self.entries[folder];
                    if ours(entry) {
                        let _ = entry.notices.send(Notice::Failed(error.to_string()));
                        lost.push(folder.to_owned());
                    }
                }
            }
        }
        for path in &lost {
            self.entries.remove(path);
        }
        !lost.is_empty()
    }

    /// The watched folders at or above `path`: one lookup for each of its ancestors.
    fn above<'a>(&'a self, path: &'a Path) -> impl Iterator<Item = (&'a Path, &'a Entry)> + 'a {
        path.ancestors()
            .filter_map(|folder| self.entries.get_key_value(folder))
            .map(|(folder, entry)| (folder.as_path(), entry))
    }

    /// The watched folders at or under `path`: sorted by their components, they follow it.
    fn under<'a>(&'a self, path: &'a Path) -> impl Iterator<Item = &'a Path> + 'a {
        self.entries
            .range::<Path, _>((std::ops::Bound::Included(path), std::ops::Bound::Unbounded))
            .map(|(folder, _)| folder.as_path())
            .take_while(move |folder| folder.starts_with(path))
    }

    /// The watched folders above or under any of `paths`, each once.
    fn overlapping<'a>(&'a self, paths: &'a [PathBuf]) -> BTreeSet<&'a Path> {
        paths
            .iter()
            .flat_map(|path| self.above(path).map(|(folder, _)| folder).chain(self.under(path)))
            .collect()
    }

    fn close(&mut self, folder: PathBuf, id: u64, at: Instant, targets: &Arc<Targets>) -> bool {
        let Some(entry) = self.entries.get_mut(&folder).filter(|entry| entry.id == id) else {
            return false;
        };
        entry.interests.retain(|target| !Arc::ptr_eq(target, targets));
        entry.subscribers -= 1;
        if entry.subscribers != 0 {
            return entry.polling.is_some();
        }
        entry.expiry += 1;
        let expiry = entry.expiry;
        let deadline = at + self.grace;
        let commands = self.commands.clone();
        tokio::spawn(async move {
            timer_fires::sleep_until(Timer::FileWatchGrace, deadline).await;
            if let Some(commands) = commands.upgrade() {
                let _ = commands.send(Command::Expire { folder, id, expiry });
            }
        });
        false
    }
}

/// Ends a stream a newer one took over from, beside the registry: it waits for macOS's file
/// watcher, seconds when that's busy, and a folder asked for meanwhile waited with it.
fn end(stream: RecommendedWatcher) {
    tokio::task::spawn_blocking(move || drop(stream));
}

/// What opening and closing a SQLite database does to the files beside it, with no change to its
/// content: its shared memory (`history.sqlite-shm`) changes as it's read, and its log is made empty
/// by the first to open it and removed by the last to close it, folded into the database by then.
/// Linux also says that a file open for writing was closed, written or not: what was written to a
/// database was told as it was. Told as a change, each reader's own look asked for another.
fn only_opened(path: &Path, kind: &notify::EventKind) -> bool {
    let of_a_database = |end: &str| {
        path.file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(end))
            .is_some_and(|database| [".db", ".sqlite", ".sqlite3"].iter().any(|kind| database.ends_with(kind)))
    };
    of_a_database("-shm")
        || (kind.is_create() || kind.is_remove() || kind.is_access()) && of_a_database("-wal")
        || kind.is_access() && of_a_database("")
}

fn mode(recursive: bool) -> RecursiveMode {
    if recursive {
        RecursiveMode::Recursive
    } else {
        RecursiveMode::NonRecursive
    }
}

fn covered(roots: &BTreeMap<PathBuf, bool>, folder: &Path, recursive: bool) -> bool {
    roots.get(folder).is_some_and(|deep| *deep || !recursive)
        || roots
            .iter()
            .any(|(root, deep)| *deep && folder.starts_with(root))
}

pub struct Subscription {
    commands: mpsc::UnboundedSender<Command>,
    folder: PathBuf,
    id: u64,
    rx: broadcast::Receiver<Notice>,
    backend: state_watch::Receiver<Backend>,
    targets: Arc<Targets>,
    initial: bool,
}

impl Subscription {
    pub fn backend(&self) -> Backend {
        *self.backend.borrow()
    }

    /// A notice already delivered, if there's one: never waits. (A watch that stopped says it
    /// failed.)
    pub fn try_recv(&mut self) -> Option<Notice> {
        if std::mem::take(&mut self.initial) {
            return Some(Notice::Rescan);
        }
        loop {
            match self.rx.try_recv() {
                Ok(Notice::Changed { mut paths }) if !self.targets.recursive => {
                    paths.retain(|path| path.components().count() <= 1);
                    if !paths.is_empty() {
                        return Some(Notice::Changed { paths });
                    }
                }
                Ok(notice) => return Some(notice),
                Err(broadcast::error::TryRecvError::Lagged(_)) => return Some(Notice::Rescan),
                Err(broadcast::error::TryRecvError::Empty) => return None,
                Err(broadcast::error::TryRecvError::Closed) => {
                    return Some(Notice::Failed("folder watch stopped".into()));
                }
            }
        }
    }

    pub async fn recv(&mut self) -> Option<Notice> {
        if std::mem::take(&mut self.initial) {
            return Some(Notice::Rescan);
        }
        loop {
            match self.rx.recv().await {
                Ok(Notice::Changed { mut paths }) if !self.targets.recursive => {
                    paths.retain(|path| path.components().count() <= 1);
                    if !paths.is_empty() {
                        return Some(Notice::Changed { paths });
                    }
                }
                Ok(notice) => return Some(notice),
                Err(broadcast::error::RecvError::Lagged(_)) => return Some(Notice::Rescan),
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Close {
            folder: self.folder.clone(),
            targets: self.targets.clone(),
            id: self.id,
            at: Instant::now(),
        });
    }
}

fn requires_polling(path: &Path) -> bool {
    (Platform::current() == Platform::Wsl && is_wsl_windows_drive(path)) || network_filesystem(path)
}

#[cfg(target_os = "linux")]
fn network_filesystem(path: &Path) -> bool {
    // NFS, SMB/CIFS, 9p (including DrvFS), Ceph, AFS, Coda, NCP, and FUSE mounts.
    rustix::fs::statfs(path).is_ok_and(|stat| {
        matches!(
            stat.f_type as u64 & 0xffff_ffff,
            0x6969
                | 0x517b
                | 0xff53_4d42
                | 0xfe53_4d42
                | 0x0102_1997
                | 0x00c3_6400
                | 0x5346_414f
                | 0x7375_7245
                | 0x564c
                | 0x6573_5546
        )
    })
}

#[cfg(target_os = "macos")]
fn network_filesystem(path: &Path) -> bool {
    use std::{ffi::CString, mem::MaybeUninit, os::unix::ffi::OsStrExt};
    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    let mut result = MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: path is NUL-terminated and result holds writable statfs storage.
    let status = unsafe { libc::statfs(path.as_ptr(), result.as_mut_ptr()) };
    // SAFETY: statfs initialized the result if it succeeded.
    status == 0 && unsafe { result.assume_init() }.f_flags & (libc::MNT_LOCAL as u32) == 0
}

#[cfg(windows)]
fn network_filesystem(path: &Path) -> bool {
    use std::{
        os::windows::ffi::OsStrExt,
        path::{Component, Prefix},
    };
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    if matches!(prefix.kind(), Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _)) {
        return true;
    }
    let root: Vec<_> = prefix
        .as_os_str()
        .encode_wide()
        .chain([b'\\' as u16, 0])
        .collect();
    // SAFETY: root is a NUL-terminated drive root. DRIVE_REMOTE is 4.
    unsafe { GetDriveTypeW(root.as_ptr()) == 4 }
}

/// Watch the parents of specific files, not the files' inodes (an atomic replacement is a change).
/// For a missing directory watch the first existing ancestor, then rebind when it appears. This
/// has no timer apart from the watcher backend's platform fallback. Dropping the set releases
/// every subscription.
pub struct FileSet {
    hub: WatchHub,
    paths: Vec<PathBuf>,
    folders: Vec<(PathBuf, bool)>,
    stable_roots: Vec<PathBuf>,
    child_files: Option<(PathBuf, BTreeSet<std::ffi::OsString>)>,
    watches: BTreeMap<PathBuf, (Targets, JoinHandle<()>)>,
    tx: mpsc::UnboundedSender<()>,
    rx: mpsc::UnboundedReceiver<()>,
    written: Written,
}
/// What tells one content of the named files from the next, without opening them.
#[derive(Default)]
struct Written {
    files: Vec<Option<(u64, std::time::SystemTime)>>,
    /// One was written within a tick of the clock before this was read: the next write can leave
    /// it looking the same.
    just_now: bool,
}

impl Written {
    fn read(paths: &[PathBuf]) -> Self {
        const TICK: Duration = Duration::from_millis(50);
        let now = std::time::SystemTime::now();
        let files: Vec<_> = paths
            .iter()
            .map(|path| {
                // (A reader leaves an empty log beside a database that had none: the same.)
                let meta = std::fs::metadata(path).ok().filter(|meta| meta.len() > 0)?;
                Some((meta.len(), meta.modified().ok()?))
            })
            .collect();
        let just_now = files.iter().flatten().any(|(_, at)| match now.duration_since(*at) {
            Ok(ago) => ago < TICK,
            Err(ahead) => ahead.duration() < TICK,
        });
        Self { files, just_now }
    }
}
#[derive(Default, PartialEq, Eq, Clone)]
struct Targets {
    names: BTreeSet<PathBuf>,
    all: bool,
    recursive: bool,
    child_names: BTreeSet<std::ffi::OsString>,
}

impl Targets {
    fn matches(&self, path: &Path) -> bool {
        self.all
            || path.as_os_str().is_empty()
            || self.names.iter().any(|name| name.starts_with(path))
            || (!self.child_names.is_empty()
                && (path.components().count() <= 1
                    || path
                        .components()
                        .nth(1)
                        .is_some_and(|name| self.child_names.contains(name.as_os_str()))))
    }
}

impl FileSet {
    pub fn new(hub: WatchHub) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            hub,
            paths: Vec::new(),
            folders: Vec::new(),
            stable_roots: Vec::new(),
            child_files: None,
            watches: BTreeMap::new(),
            tx,
            rx,
            written: Written::default(),
        }
    }
    pub fn clear(&mut self) {
        self.paths.clear();
        self.folders.clear();
        self.stable_roots.clear();
        self.child_files = None;
        for (_, (_, task)) in std::mem::take(&mut self.watches) {
            task.abort();
        }
    }
    pub async fn changed(&mut self) {
        let _ = self.rx.recv().await;
        while self.rx.try_recv().is_ok() {}
        self.bind();
    }
    /// `changed`, but not where the files named (`set_files`) are as they were. Linux also tells of
    /// an SQLite database that was only read: its reader sets the permissions of the log beside it,
    /// and closes it as open for writing. Whoever reads one at each change would go on for good.
    pub async fn written(&mut self) {
        loop {
            self.changed().await;
            let now = Written::read(&self.paths);
            let before = std::mem::replace(&mut self.written, now);
            if before.just_now || before.files != self.written.files {
                return;
            }
        }
    }
    pub fn set_files(&mut self, paths: Vec<PathBuf>) {
        self.written = Written::read(&paths);
        self.set_targets(paths, Vec::new());
    }
    /// Watch named files and directory contents. A folder receives its own shallow or recursive
    /// watch when present; until then, it is watched as a name in its nearest existing ancestor.
    pub fn set_targets(&mut self, paths: Vec<PathBuf>, folders: Vec<(PathBuf, bool)>) {
        self.paths = paths;
        self.folders = folders;
        self.stable_roots.clear();
        self.child_files = None;
        self.bind();
    }
    /// `set_targets`, unless these are the targets set already: they're bound as they are, and
    /// `changed` binds them again after each change it tells, so nothing is looked at again.
    /// Whether they were bound. (A wake-up round asked for the same 800 files each time, and
    /// looked at each twice: #5260.) Only for targets that aren't symbolic links: a link's target
    /// appearing where nothing was watched tells nothing, so those want `set_targets` each time.
    pub fn retarget(&mut self, paths: Vec<PathBuf>, folders: Vec<(PathBuf, bool)>) -> bool {
        if self.paths == paths
            && self.folders == folders
            && self.stable_roots.is_empty()
            && self.child_files.is_none()
        {
            return false;
        }
        self.set_targets(paths, folders);
        true
    }
    /// Keep a removable folder's named files on its stable parent, rather than
    /// holding a native watch handle inside the folder itself.
    pub fn set_files_at_roots(&mut self, paths: Vec<PathBuf>, roots: Vec<PathBuf>) {
        self.paths = paths;
        self.folders.clear();
        self.stable_roots = roots;
        self.child_files = None;
        self.bind();
    }
    /// Watch a stable parent recursively for direct child folders appearing
    /// or disappearing, and named files or subtrees within those children. Never keep
    /// handles inside a removable child (on Windows that prevents renames).
    pub fn set_child_files(
        &mut self,
        folder: PathBuf,
        names: impl IntoIterator<Item = impl Into<std::ffi::OsString>>,
    ) {
        self.paths.clear();
        self.folders.clear();
        self.stable_roots.clear();
        self.child_files = Some((folder, names.into_iter().map(Into::into).collect()));
        self.bind();
    }

    fn bind(&mut self) {
        let mut wanted = BTreeMap::<PathBuf, Targets>::new();
        fn named(wanted: &mut BTreeMap<PathBuf, Targets>, mut path: PathBuf) {
            while let Some(parent) = path.parent() {
                if parent.is_dir() {
                    if let Some(name) = path.file_name() {
                        wanted
                            .entry(parent.to_owned())
                            .or_default()
                            .names
                            .insert(name.into());
                    }
                    break;
                }
                path = parent.to_owned();
            }
        }
        fn rooted(wanted: &mut BTreeMap<PathBuf, Targets>, path: PathBuf, roots: &[PathBuf]) {
            if let Some(root) = roots
                .iter()
                .filter(|root| path.starts_with(root))
                .max_by_key(|root| root.components().count())
            {
                named(wanted, root.clone());
                if root.is_dir() {
                    let target = wanted.entry(root.clone()).or_default();
                    target.recursive = true;
                    target
                        .names
                        .insert(path.strip_prefix(root).expect("selected root").to_owned());
                }
            } else {
                named(wanted, path);
            }
        }
        for path in &self.paths {
            rooted(&mut wanted, path.clone(), &self.stable_roots);
            if std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
                && let Ok(target) = path.canonicalize()
            {
                rooted(&mut wanted, target, &self.stable_roots);
            }
        }
        for (folder, recursive) in &self.folders {
            // Watch both its name (for replacement/removal) and its contents while it exists.
            named(&mut wanted, folder.clone());
            if folder.is_dir() {
                let target = wanted.entry(folder.clone()).or_default();
                target.all = true;
                target.recursive |= *recursive;
            }
        }
        if let Some((folder, names)) = &self.child_files {
            named(&mut wanted, folder.clone());
            if folder.is_dir() {
                let target = wanted.entry(folder.clone()).or_default();
                target.recursive = true;
                target.child_names.extend(names.iter().cloned());
            }
        }
        self.watches.retain(|folder, (names, task)| {
            let same = wanted.get(folder) == Some(names) && !task.is_finished();
            if !same {
                task.abort();
            }
            same
        });
        for (folder, names) in wanted {
            if self.watches.contains_key(&folder) {
                continue;
            }
            let (hub, tx, target, names_for_task) = (
                self.hub.clone(),
                self.tx.clone(),
                folder.clone(),
                names.clone(),
            );
            let task = tokio::spawn(async move {
                let mut retry = Duration::from_secs(1);
                loop {
                    match hub
                        .subscribe_to(&target, false, names_for_task.clone())
                        .await
                    {
                        Ok(mut sub) => {
                            // Re-read once the actual watch is armed, closing the registration/read race.
                            let _ = tx.send(());
                            retry = Duration::from_secs(1);
                            while let Some(notice) = sub.recv().await {
                                match notice {
                                    Notice::Changed { paths }
                                        if !paths
                                            .iter()
                                            .any(|path| names_for_task.matches(path)) =>
                                    {
                                        continue;
                                    }
                                    Notice::Failed(_) => {
                                        let _ = tx.send(());
                                        break;
                                    }
                                    _ => {
                                        let _ = tx.send(());
                                    }
                                }
                            }
                            // The failed subscription is dropped before rearming. An ordinary
                            // change or rescan keeps its original native watch running.
                        }
                        Err(_) => {
                            let _ = tx.send(());
                        }
                    }
                    timer_fires::sleep(Timer::FileWatchRecovery, retry).await;
                    retry = (retry * 2).min(Duration::from_secs(60));
                }
            });
            self.watches.insert(folder, (names, task));
        }
    }
}
impl Drop for FileSet {
    fn drop(&mut self) {
        self.clear();
    }
}

/// Which watched folders an event reaches: those above (or at) its paths, as their own paths
/// relative to each; a removal also ends those under it. Driven through the registry's own
/// event handling, with no native stream.
#[cfg(test)]
mod report_tests {
    use super::*;
    use notify::event::{CreateKind, EventKind, Flag, ModifyKind, RemoveKind, RenameMode};

    struct Registry {
        worker: Worker,
        _commands: mpsc::UnboundedSender<Command>,
    }

    impl Registry {
        fn new() -> Self {
            let (commands, _inbox) = mpsc::unbounded_channel();
            let worker = Worker {
                entries: Default::default(),
                next_id: 0,
                commands: commands.downgrade(),
                grace: Duration::from_millis(500),
                poll_interval: Duration::from_secs(1),
                force_poll: false,
                native: None,
                native_roots: BTreeMap::new(),
                retiring: BTreeMap::new(),
                handovers: 0,
            };
            Self { worker, _commands: commands }
        }

        fn watch(&mut self, folder: &str, backend: Backend) -> broadcast::Receiver<Notice> {
            let (notices, rx) = broadcast::channel(128);
            self.worker.next_id += 1;
            self.worker.entries.insert(
                PathBuf::from(folder),
                Entry {
                    id: self.worker.next_id,
                    prefer_native: true,
                    notices,
                    backend: state_watch::channel(backend).0,
                    recursive: true,
                    subscribers: 1,
                    interests: Vec::new(),
                    polling: None,
                    expiry: 0,
                },
            );
            rx
        }

        fn event(&mut self, kind: EventKind, paths: &[&str]) -> bool {
            let event = paths
                .iter()
                .fold(Event::new(kind), |event, path| event.add_path(PathBuf::from(path)));
            self.worker.report(Backend::Native, Ok(event))
        }

        fn watched(&self) -> Vec<&Path> {
            let mut all: Vec<_> = self.worker.entries.keys().map(PathBuf::as_path).collect();
            all.sort();
            all
        }
    }

    /// What's been told, as text: `changed a, b`, `rescan`, `failed`.
    fn told(rx: &mut broadcast::Receiver<Notice>) -> Vec<String> {
        let mut all = Vec::new();
        while let Ok(notice) = rx.try_recv() {
            all.push(match notice {
                Notice::Changed { paths } => format!(
                    "changed {}",
                    paths.iter().map(|path| path.display().to_string()).collect::<Vec<_>>().join(", ")
                ),
                Notice::Rescan => "rescan".into(),
                Notice::Failed(_) => "failed".into(),
            });
        }
        all
    }

    const CREATED: EventKind = EventKind::Create(CreateKind::File);

    #[test]
    fn a_change_reaches_every_folder_above_it_with_its_own_relative_path() {
        let mut registry = Registry::new();
        let mut project = registry.watch("/home/ada/project", Backend::Native);
        let mut nested = registry.watch("/home/ada/project/src", Backend::Native);
        let mut sibling = registry.watch("/home/ada/project-two", Backend::Native);
        let mut prefix = registry.watch("/home/ada/project/sr", Backend::Native);
        let mut below = registry.watch("/home/ada/project/src/lib/deep", Backend::Native);
        let mut polled = registry.watch("/home/ada", Backend::Poll);
        registry.event(CREATED, &["/home/ada/project/src/lib/a.rs", "/home/ada/project/README"]);
        assert_eq!(told(&mut project), ["changed src/lib/a.rs, README"]);
        assert_eq!(told(&mut nested), ["changed lib/a.rs"]);
        assert!(told(&mut sibling).is_empty(), "a name sharing the folder's first letters");
        assert!(told(&mut prefix).is_empty(), "a folder whose name the change's begins with");
        assert!(told(&mut below).is_empty(), "a folder under the change");
        assert!(told(&mut polled).is_empty(), "another stream's folder");
        // A change to the watched folder itself is told to it as its own (empty) path.
        registry.event(CREATED, &["/home/ada/project/src"]);
        assert_eq!(told(&mut nested), ["changed "]);
        assert_eq!(told(&mut project), ["changed src"]);
    }

    #[test]
    fn paths_are_matched_as_they_are_spelled() {
        let mut registry = Registry::new();
        let mut lower = registry.watch("/home/ada/project", Backend::Native);
        let mut upper = registry.watch("/home/ada/Project", Backend::Native);
        registry.event(CREATED, &["/home/ada/Project/a.txt"]);
        assert!(told(&mut lower).is_empty());
        assert_eq!(told(&mut upper), ["changed a.txt"]);
    }

    #[test]
    fn a_removal_ends_the_folders_under_it_and_is_a_change_above() {
        let mut registry = Registry::new();
        let mut home = registry.watch("/home/ada", Backend::Native);
        let mut project = registry.watch("/home/ada/project", Backend::Native);
        let mut nested = registry.watch("/home/ada/project/src", Backend::Native);
        let mut sibling = registry.watch("/home/ada/project-two", Backend::Native);
        let mut polled = registry.watch("/home/ada/project/docs", Backend::Poll);
        let lost = registry.event(EventKind::Remove(RemoveKind::Folder), &["/home/ada/project"]);
        assert!(lost, "the registry is configured again");
        assert_eq!(told(&mut project), ["failed"]);
        assert_eq!(told(&mut nested), ["failed"]);
        assert_eq!(told(&mut home), ["changed project"]);
        assert!(told(&mut sibling).is_empty());
        assert!(told(&mut polled).is_empty(), "another stream's folder hears its own removal");
        assert_eq!(
            registry.watched(),
            [Path::new("/home/ada"), Path::new("/home/ada/project/docs"), Path::new("/home/ada/project-two")]
        );
        // A rename away ends them too; one into place is only a change.
        let mut moved = registry.watch("/home/ada/old", Backend::Native);
        registry.event(EventKind::Modify(ModifyKind::Name(RenameMode::To)), &["/home/ada/old"]);
        assert_eq!(told(&mut moved), ["changed "]);
        registry.event(EventKind::Modify(ModifyKind::Name(RenameMode::From)), &["/home/ada/old"]);
        assert_eq!(told(&mut moved), ["failed"]);
        assert_eq!(told(&mut home), ["changed old", "changed old"]);
        // A folder no longer watched is told nothing more.
        registry.event(CREATED, &["/home/ada/old/a.txt", "/home/ada/project/a.txt"]);
        assert!(told(&mut moved).is_empty());
        assert!(told(&mut project).is_empty());
        assert_eq!(told(&mut home), ["changed old/a.txt, project/a.txt"]);
    }

    #[test]
    fn a_rescan_reaches_the_folders_above_and_under_its_path() {
        let mut registry = Registry::new();
        let mut home = registry.watch("/home/ada", Backend::Native);
        let mut project = registry.watch("/home/ada/project", Backend::Native);
        let mut nested = registry.watch("/home/ada/project/src", Backend::Native);
        let mut sibling = registry.watch("/home/ada/project-two", Backend::Native);
        let mut polled = registry.watch("/home/ada/project/docs", Backend::Poll);
        let rescan = Event::new(EventKind::Other)
            .set_flag(Flag::Rescan)
            .add_path(PathBuf::from("/home/ada/project"));
        assert!(!registry.worker.report(Backend::Native, Ok(rescan)));
        assert_eq!(told(&mut home), ["rescan"]);
        assert_eq!(told(&mut project), ["rescan"]);
        assert_eq!(told(&mut nested), ["rescan"]);
        assert!(told(&mut sibling).is_empty());
        // An error about a path fails the same folders, and they're watched no more.
        let error = notify::Error::generic("lost").add_path(PathBuf::from("/home/ada/project"));
        assert!(registry.worker.report(Backend::Native, Err(error)));
        assert_eq!(told(&mut home), ["failed"]);
        assert_eq!(told(&mut nested), ["failed"]);
        assert!(told(&mut sibling).is_empty());
        assert!(told(&mut polled).is_empty(), "another stream's folder");
        assert_eq!(registry.watched(), [Path::new("/home/ada/project/docs"), Path::new("/home/ada/project-two")]);
        // Events the system dropped: every folder of the stream looks again.
        let dropped = Event::new(EventKind::Other);
        registry.worker.report(Backend::Native, Ok(dropped));
        assert_eq!(told(&mut sibling), ["rescan"]);
        assert!(told(&mut polled).is_empty());
        // An error that names no path ends every folder of its stream, and only those.
        assert!(registry.worker.report(Backend::Native, Err(notify::Error::generic("stopped"))));
        assert_eq!(told(&mut sibling), ["failed"]);
        assert!(told(&mut polled).is_empty());
        assert_eq!(registry.watched(), [Path::new("/home/ada/project/docs")]);
    }

    /// Kuvo asks for dozens of folders as it starts. Each once got a stream of its own from macOS,
    /// and waited for an older one to end: many seconds while its file watcher was busy.
    #[tokio::test(flavor = "multi_thread")]
    async fn folders_asked_for_together_change_the_stream_once() {
        let temp = tempfile::tempdir().unwrap();
        let mut registry = Registry::new();
        let mut watching = Vec::new();
        for round in 0..2 {
            let (mut asked, mut answers) = (Vec::new(), Vec::new());
            for n in 0..20 {
                let folder = temp.path().canonicalize().unwrap().join(format!("{round}-{n}"));
                std::fs::create_dir(&folder).unwrap();
                let (reply, answer) = oneshot::channel();
                asked.push((folder, Arc::new(Targets { all: true, ..Targets::default() }), reply));
                answers.push(answer);
            }
            registry.worker.open(asked);
            for answer in answers {
                let watch = answer.await.unwrap().unwrap();
                assert_eq!(watch.backend(), Backend::Native);
                watching.push(watch);
            }
        }
        assert_eq!(registry.watched().len(), 40);
        assert_eq!(registry.worker.handovers, u64::from(cfg!(target_os = "macos")));
    }

    /// Kuvo stops while a folder is being opened or let go: the watch ends without a panic, which
    /// would be counted as a crash.
    #[test]
    fn the_watch_ends_quietly_as_its_runtime_stops() {
        let stopped = tokio::runtime::Runtime::new().unwrap();
        let handle = stopped.handle().clone();
        stopped.shutdown_background();
        let running = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let folder = PathBuf::from("folder");
        let (reply, mut answer) = oneshot::channel();
        let open = Command::Open { folder: folder.clone(), targets: Arc::default(), reply };
        let expire = Command::Expire { folder, id: 1, expiry: 0 };
        for command in [open, expire] {
            let mut registry = Registry::new();
            let _notices = registry.watch("folder", Backend::Native);
            registry.worker.entries.values_mut().for_each(|entry| entry.subscribers = 0);
            let (commands, inbox) = mpsc::unbounded_channel();
            assert!(commands.send(command).is_ok());
            running.block_on(async {
                // (What it starts now is refused, as in a runtime that's stopping.)
                let _stopping = handle.enter();
                registry.worker.run(inbox).await;
            });
            assert!(commands.is_closed());
        }
        assert!(matches!(answer.try_recv(), Err(oneshot::error::TryRecvError::Closed)));
    }

    /// Reading a thousand databases (a look at everything) writes each one's shared memory. Told,
    /// they'd fill a folder's 128 waiting notices, which means looking at everything again.
    #[test]
    fn reading_databases_is_no_change() {
        let mut registry = Registry::new();
        let mut sessions = registry.watch("/home/ada/sessions", Backend::Native);
        let mut shared = registry.watch("/home/ada/sessions/posix-shm", Backend::Native);
        let data = EventKind::Modify(ModifyKind::Data(notify::event::DataChange::Content));
        for n in 0..1000 {
            registry.event(data, &[&format!("/home/ada/sessions/ses_{n}/messages-v1.sqlite-shm")]);
        }
        assert!(sessions.try_recv().is_err(), "a read was told as a change");
        registry.event(data, &["/home/ada/sessions/ses_1/messages-v1.sqlite-wal"]);
        assert_eq!(told(&mut sessions), ["changed ses_1/messages-v1.sqlite-wal"]);
        // The first to open one makes an empty log, and the last to close removes it: what the log had
        // is a change to the database by then.
        for kind in [EventKind::Create(notify::event::CreateKind::File), EventKind::Remove(RemoveKind::File)] {
            registry.event(kind, &["/home/ada/sessions/ses_1/messages-v1.sqlite-wal"]);
        }
        let closed = EventKind::Access(notify::event::AccessKind::Close(notify::event::AccessMode::Write));
        for name in ["messages-v1.sqlite", "messages-v1.sqlite-wal"] {
            registry.event(closed, &[&format!("/home/ada/sessions/ses_1/{name}")]);
        }
        assert!(sessions.try_recv().is_err(), "a read was told as a change");
        registry.event(closed, &["/home/ada/sessions/ses_1/agent.json"]);
        assert_eq!(told(&mut sessions), ["changed ses_1/agent.json"]);
        registry.event(data, &["/home/ada/sessions/ses_1/messages-v1.sqlite"]);
        assert_eq!(told(&mut sessions), ["changed ses_1/messages-v1.sqlite"]);
        // Any other name of that ending is a file like any other.
        registry.event(data, &["/home/ada/sessions/ses_1/config.test-shm"]);
        assert_eq!(told(&mut sessions), ["changed ses_1/config.test-shm"]);
        registry.event(EventKind::Remove(RemoveKind::Folder), &["/home/ada/sessions/posix-shm"]);
        assert_eq!(told(&mut sessions), ["changed posix-shm"]);
        assert_eq!(told(&mut shared), ["failed"]);
    }

    /// The cost of telling one change to ~200 watched folders, as on a busy Mac mini (#5260).
    /// `cargo test -p kuvo_os --lib watch::report_tests::cost -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement"]
    fn cost_of_a_change_among_200_watched_folders() {
        let mut registry = Registry::new();
        let mut kept = Vec::new();
        for project in 0..40 {
            let root = format!("/Users/ada/Projects/project-{project:02}");
            for folder in ["", "/.git", "/src", "/box/crates", "/docs"] {
                kept.push(registry.watch(&format!("{root}{folder}"), Backend::Native));
            }
        }
        assert_eq!(registry.worker.entries.len(), 200);
        let paths: Vec<String> = (0..1000)
            .map(|n| format!("/Users/ada/Projects/project-{:02}/box/crates/kuvo_os/src/file{n}.rs", n % 40))
            .collect();
        let rounds = 20_000;
        let started = std::time::Instant::now();
        for round in 0..rounds {
            registry.event(CREATED, &[&paths[round % paths.len()]]);
            if round % 100 == 0 {
                for rx in &mut kept {
                    while rx.try_recv().is_ok() {}
                }
            }
        }
        let each = started.elapsed() / rounds as u32;
        println!("watch report: {each:?} per change among 200 watched folders");
    }
}

#[cfg(test)]
mod file_set_tests {
    use super::*;

    #[test]
    fn child_file_selection_does_not_report_a_bots_unrelated_work() {
        let target = Targets {
            recursive: true,
            child_names: ["bot.json".into(), "session".into()].into(),
            ..Targets::default()
        };
        assert!(target.matches(Path::new("bot_ada")));
        assert!(target.matches(Path::new("bot_ada/bot.json")));
        assert!(target.matches(Path::new("bot_ada/session")));
        assert!(!target.matches(Path::new("bot_ada/memory.json")));
        assert!(!target.matches(Path::new("bot_ada/files/bot.json")));
    }

    /// What a change tells within a while; false if it tells nothing.
    async fn told(files: &mut FileSet) -> bool {
        tokio::time::timeout(Duration::from_secs(10), files.changed()).await.is_ok()
    }

    #[tokio::test]
    async fn the_same_targets_are_not_bound_again_and_new_ones_are_watched() {
        let dir = tempfile::tempdir().unwrap();
        let (first, second) = (dir.path().join("first"), dir.path().join("second"));
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&second).unwrap();
        let note = dir.path().join("note");
        let mut files = FileSet::new(WatchHub::new(
            Duration::from_millis(100),
            Duration::from_secs(1),
            false,
        ));
        assert!(files.retarget(vec![note.clone()], vec![(first.clone(), false)]));
        assert!(told(&mut files).await, "the first watches are armed");
        while told_soon(&mut files).await {}
        assert!(!files.retarget(vec![note.clone()], vec![(first.clone(), false)]));
        // Another folder: bound, and a change in it is told.
        assert!(files.retarget(vec![note.clone()], vec![(first.clone(), false), (second.clone(), false)]));
        assert!(told(&mut files).await, "the second watch is armed");
        while told_soon(&mut files).await {}
        std::fs::write(second.join("wake.json"), b"{}").unwrap();
        assert!(told(&mut files).await, "a change in the new folder");
        // A folder taken away is no longer watched.
        assert!(files.retarget(vec![note.clone()], vec![(first.clone(), false)]));
        while told_soon(&mut files).await {}
        std::fs::write(second.join("later.json"), b"{}").unwrap();
        assert!(!told_soon(&mut files).await, "a change in the folder no longer watched");
        std::fs::write(&note, b"on").unwrap();
        assert!(told(&mut files).await, "a change to a named file still watched");
    }

    /// Whether a change is told within a short while.
    async fn told_soon(files: &mut FileSet) -> bool {
        tokio::time::timeout(Duration::from_secs(2), files.changed()).await.is_ok()
    }

    #[test]
    fn rooted_file_selection_receives_an_ancestor_removal_without_other_files() {
        let target = Targets {
            recursive: true,
            names: [PathBuf::from("bot_ada/workspace/brief.pdf")].into(),
            ..Targets::default()
        };
        assert!(target.matches(Path::new("bot_ada")));
        assert!(target.matches(Path::new("bot_ada/workspace")));
        assert!(target.matches(Path::new("bot_ada/workspace/brief.pdf")));
        assert!(!target.matches(Path::new("bot_ada/workspace/other.pdf")));
        assert!(!target.matches(Path::new("bot_ben")));
    }
}
