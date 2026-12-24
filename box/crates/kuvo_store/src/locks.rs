//! Guards for the on-disk lock protocols.

use crate::files;
use kuvo_os::files as platform;
use kuvo_os::process::{ProcessIdentity, ProcessState};
use std::{
    fs::{self, File, Metadata},
    io,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant, SystemTime},
};

/// Publishes a unique PID marker with the directory. Only a dead owner can
/// be reclaimed. Dropping the guard releases only the marker it published.
#[derive(Debug)]
pub struct OwnedLock {
    path: PathBuf,
    marker: String,
    rehome_pid: bool,
}

impl OwnedLock {
    pub fn acquire(path: &Path, wait: Duration) -> io::Result<Self> {
        Self::take(path, wait, false)
    }

    /// The signed Mac key handover tool authenticates its parent with this
    /// PID file. Publish it together with the unique owner marker.
    #[cfg(target_os = "macos")]
    pub fn acquire_rehome(path: &Path, wait: Duration) -> io::Result<Self> {
        Self::take(path, wait, true)
    }

    fn take(path: &Path, wait: Duration, rehome_pid: bool) -> io::Result<Self> {
        let parent = files::parent(path)?;
        files::create_private_dirs(parent)?;
        let mut token = [0; 8];
        getrandom::fill(&mut token).map_err(io::Error::other)?;
        let marker = format!("owner-{}-{}", std::process::id(), hex::encode(token));
        let mut prefix = path
            .file_name()
            .ok_or(io::ErrorKind::InvalidInput)?
            .to_os_string();
        prefix.push(".pending-");
        let pending = tempfile::Builder::new()
            .prefix(&prefix)
            .tempdir_in(parent)?;
        platform::restrict_folder(pending.path())?;
        if rehome_pid {
            let identity = ProcessIdentity::read(std::process::id())?.ok_or_else(|| {
                io::Error::other("couldn't identify the process taking the rehome lock")
            })?;
            let bytes = serde_json::to_vec(&identity).map_err(io::Error::other)?;
            files::write_new(&pending.path().join(&marker), &bytes)?;
            files::write_new(
                &pending.path().join("pid"),
                std::process::id().to_string().as_bytes(),
            )?;
        } else {
            let file = File::create(pending.path().join(&marker))?;
            platform::private_file(&file)?;
        }
        with_deadline(wait, Duration::from_millis(10), || {
            // On Windows a lock its owner is removing refuses to be opened
            // until it's gone: busy, as one held.
            match fs::symlink_metadata(path) {
                Ok(meta) if meta.is_dir() => match reap(path, rehome_pid) {
                    Ok(true) => {}
                    Ok(false) => return Ok(None),
                    Err(err) if platform::directory_conflict(&err) => return Ok(None),
                    Err(err) => return Err(err),
                },
                Ok(_) => return Ok(None),
                Err(err) if err.kind() == io::ErrorKind::NotFound => (),
                Err(err) if platform::directory_conflict(&err) => return Ok(None),
                Err(err) => return Err(err),
            }
            match fs::rename(pending.path(), path) {
                Ok(()) => Ok(Some(Self {
                    path: path.into(),
                    marker: marker.clone(),
                    rehome_pid,
                })),
                Err(error) if platform::directory_conflict(&error) => Ok(None),
                Err(error) => Err(error),
            }
        })
        .map_err(|err| files::at("claiming", path, err))
    }
}

fn reap(path: &Path, rehome_pid: bool) -> io::Result<bool> {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error),
    };
    let mut empty = true;
    for entry in entries {
        empty = false;
        let entry = entry?;
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(owner_pid) else {
            continue;
        };
        let saved = rehome_pid
            .then(|| files::read(&entry.path()).ok().flatten())
            .flatten()
            .and_then(|bytes| serde_json::from_slice::<ProcessIdentity>(&bytes).ok())
            .filter(|identity| identity.pid == pid);
        let gone = saved.map_or_else(
            || matches!(ProcessIdentity::read(pid), Ok(None)),
            |identity| identity.state() == ProcessState::Stale,
        );
        if !gone {
            return Ok(false);
        }
        // Only the waiter that removes this particular marker can remove the directory.
        // The layout lock serializes rehome reclaimers. Keep the owner marker
        // until the last deletion so a kill during reclamation can retry it.
        if rehome_pid {
            let _ = fs::remove_file(path.join("pid"));
        }
        if fs::remove_file(entry.path()).is_ok() {
            return Ok(fs::remove_dir(path).is_ok());
        }
        return Ok(false);
    }
    Ok(empty && fs::remove_dir(path).is_ok())
}

fn owner_pid(marker: &str) -> Option<u32> {
    let (pid, token) = marker.strip_prefix("owner-")?.split_once('-')?;
    if pid.starts_with('0')
        || !pid.bytes().all(|b| b.is_ascii_digit())
        || token.len() != 16
        || !token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    pid.parse().ok()
}

impl Drop for OwnedLock {
    fn drop(&mut self) {
        if self.rehome_pid && self.path.join(&self.marker).is_file() {
            let _ = fs::remove_file(self.path.join("pid"));
        }
        if fs::remove_file(self.path.join(&self.marker)).is_ok() {
            let _ = fs::remove_dir(&self.path);
        }
    }
}

/// Remove the unfinished claims a killed claimer left beside an owned lock (`<name>.pending-*`):
/// only those whose every owner marker names a process that's gone. Returns how many went.
pub fn sweep_abandoned_claims(path: &Path) -> io::Result<usize> {
    let parent = files::parent(path)?;
    let mut prefix = path
        .file_name()
        .ok_or(io::ErrorKind::InvalidInput)?
        .to_os_string();
    prefix.push(".pending-");
    let prefix = prefix.to_string_lossy().into_owned();
    let mut removed = 0;
    for name in files::list_checked(parent)? {
        if !name.to_str().is_some_and(|name| name.starts_with(&prefix)) {
            continue;
        }
        let claim = parent.join(&name);
        if !fs::symlink_metadata(&claim).is_ok_and(|meta| meta.is_dir()) {
            continue;
        }
        // (A claim its live claimer has just finished or dropped is gone by now: nothing to do.)
        let markers = match fs::read_dir(&claim) {
            Ok(entries) => entries
                .filter_map(|entry| entry.ok().map(|entry| entry.file_name()))
                .collect::<Vec<_>>(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let owners: Vec<_> = markers
            .iter()
            .filter_map(|marker| marker.to_str().and_then(owner_pid))
            .collect();
        // (A claim still being written has no marker yet: it isn't one to judge.)
        if owners.is_empty()
            || owners
                .iter()
                .any(|pid| !matches!(ProcessIdentity::read(*pid), Ok(None)))
        {
            continue;
        }
        files::remove_tree_synced(&claim)?;
        removed += 1;
    }
    Ok(removed)
}

/// A lock on an open file, let go when it's dropped. It's unlocked, not only closed: a program
/// being started just then has a copy of every open file until it execs, and closing this one alone
/// would leave the lock held till then, so the holder's own next try would find it busy.
#[derive(Debug)]
#[must_use = "the lock is let go when this is dropped"]
pub struct FileLock(File);

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Kernel-held lock for Rust-only writers. The lock file remains after release.
pub fn try_file_lock(path: &Path) -> io::Result<FileLock> {
    let file = open_lock(path)?;
    file.try_lock().map_err(io::Error::from)?;
    Ok(FileLock(file))
}

/// Wait for all readers of a retiring resource to leave it.
pub fn file_lock(path: &Path) -> io::Result<FileLock> {
    let file = open_lock(path)?;
    file.lock()?;
    Ok(FileLock(file))
}

/// Hold a published resource open while readers are still using it.
pub fn try_shared_file_lock(path: &Path) -> io::Result<FileLock> {
    let file = open_lock(path)?;
    file.try_lock_shared().map_err(io::Error::from)?;
    Ok(FileLock(file))
}

fn open_lock(path: &Path) -> io::Result<File> {
    if cfg!(windows)
        && matches!(fs::symlink_metadata(path), Ok(info) if info.file_type().is_symlink())
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    platform::no_follow(File::options().create(true).truncate(false).read(true).write(true))
        .open(path)
}

#[derive(Clone, Copy, Debug)]
pub enum OnBusy {
    Proceed,
    Refuse,
}

/// COMPAT(2027-03-11): A folder kept as a lock (`mkdir`), the protocol the TypeScript box and `kuvo-wake` share: one
/// left by a holder killed outright is taken over once it's `stale`. Dropping the guard removes
/// only the folder it made: one another process took over since (this one held past the stale
/// limit) stays theirs. Both remove through `remove_dir_if`, so of several that find one stale, or
/// its holder back at that moment, none removes the folder the next holder made.
/// An older version removes by path alone: beside one, only `STALE_SETTLE` keeps them apart.
/// Goes once no supported upgrade, repair or rollback can reach this older installation.
#[derive(Debug)]
pub struct StaleLock {
    path: PathBuf,
    identity: Option<FolderIdentity>,
}

/// What tells one folder from another made at the same path later: its inode (which Linux may
/// give the next one again), and when it was made where the system says.
#[derive(Clone, Copy, Debug)]
struct FolderIdentity {
    id: u64,
    made: Option<SystemTime>,
}

/// How far apart two reads of one folder's making may be and still be that folder: a network
/// mount may give it at another precision, or not at all, from one read to the next. Another
/// process makes its own only past a stale limit, seconds later.
const SAME_MAKING: Duration = Duration::from_secs(1);

/// How long a stale lock removed is left before it's made again, so a process on an older version
/// that found it stale at the same moment removes the stale one, not the one made after it.
const STALE_SETTLE: Duration = Duration::from_millis(10);

impl FolderIdentity {
    fn of(meta: &Metadata) -> Option<Self> {
        Some(Self { id: platform::directory_id_of(meta)?, made: meta.created().ok() })
    }

    fn same(self, other: Self) -> bool {
        let apart = |a: SystemTime, b: SystemTime| a.duration_since(b).unwrap_or_else(|early| early.duration());
        self.id == other.id
            && match (self.made, other.made) {
                (Some(one), Some(other)) => apart(one, other) < SAME_MAKING,
                _ => true,
            }
    }
}

impl StaleLock {
    pub fn acquire(
        path: &Path,
        stale: Duration,
        wait: Duration,
        on_busy: OnBusy,
    ) -> io::Result<Option<Self>> {
        Self::acquire_judging(path, wait, on_busy, |folder| older(folder, stale))
    }

    /// `acquire`, with what says a folder found there is stale.
    fn acquire_judging(
        path: &Path,
        wait: Duration,
        on_busy: OnBusy,
        stale: impl Fn(&Metadata) -> bool,
    ) -> io::Result<Option<Self>> {
        files::create_private_dirs(files::parent(path)?)?;
        let make = || match fs::create_dir(path) {
            Ok(()) => Ok(Some(Self {
                path: path.into(),
                identity: fs::metadata(path).ok().and_then(|meta| FolderIdentity::of(&meta)),
            })),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(None),
            Err(error) => Err(error),
        };
        match with_deadline(wait, STALE_SETTLE, || {
            if let Some(guard) = make()? {
                return Ok(Some(guard));
            }
            // One left past the stale limit is removed, and made again on the next try, a moment
            // on (`STALE_SETTLE`), not at once. It's judged again as it's removed: another may have
            // taken it over since.
            if fs::metadata(path).is_ok_and(|folder| stale(&folder)) {
                let _ = platform::remove_dir_if(path, &stale);
            }
            Ok(None)
        }) {
            Ok(guard) => Ok(Some(guard)),
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock
                    && matches!(on_busy, OnBusy::Proceed) =>
            {
                Ok(None)
            }
            Err(error) => Err(files::at("claiming", path, error)),
        }
    }

    /// The lock now if it's free (or stale), without waiting on a holder: none if it's held or
    /// can't be made. A stale one is taken over after `STALE_SETTLE`.
    pub fn take(path: &Path, stale: Duration) -> Option<Self> {
        let once = || Self::acquire(path, stale, Duration::ZERO, OnBusy::Proceed).ok().flatten();
        once().or_else(|| {
            // (Gone now: a stale one this try removed, or its holder let go.)
            if path.symlink_metadata().is_ok() {
                return None;
            }
            thread::sleep(STALE_SETTLE);
            once()
        })
    }
}

impl Drop for StaleLock {
    fn drop(&mut self) {
        let Some(made) = self.identity else { return };
        let _ = platform::remove_dir_if(&self.path, |folder| {
            FolderIdentity::of(folder).is_some_and(|now| made.same(now))
        });
    }
}

/// The old engine launcher and adoption command share this PID marker protocol.
#[derive(Debug)]
pub struct LaunchLock {
    lock: PathBuf,
    holder: PathBuf,
    pid: String,
}

impl LaunchLock {
    pub fn acquire(run: &Path, stale: Duration, wait: Duration) -> io::Result<Self> {
        files::create_private_dirs(run)?;
        let lock = run.join(".launching");
        let holder = run.join(".launching.pid");
        let pid = std::process::id().to_string();
        with_deadline(wait, Duration::from_millis(100), || {
            match fs::create_dir(&lock) {
                Ok(()) => {
                    if let Err(error) = files::write_atomic(&holder, format!("{pid}\n").as_bytes())
                    {
                        let _ = fs::remove_dir(&lock);
                        return Err(error);
                    }
                    Ok(Some(Self {
                        lock: lock.clone(),
                        holder: holder.clone(),
                        pid: pid.clone(),
                    }))
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    break_launch_lock(run, &lock, &holder, &pid, stale);
                    Ok(None)
                }
                Err(error) => Err(error),
            }
        })
        .map_err(|error| files::at("claiming the engine launch lock at", &lock, error))
    }
}

impl Drop for LaunchLock {
    fn drop(&mut self) {
        if said(&self.holder).as_deref() == Some(&self.pid) && fresh_claim(&self.lock, &self.holder)
        {
            let _ = fs::remove_file(&self.holder);
            let _ = fs::remove_dir(&self.lock);
        }
    }
}

/// COMPAT(2027-03-11): A released machine's launcher only removes an empty, five-minute-old
/// directory. Keep a recorded owner inside it while its data is moved.
/// Goes once no supported upgrade, repair or rollback can reach this older installation.
pub struct ReleasedLaunch {
    path: PathBuf,
    owner: ProcessIdentity,
}

impl ReleasedLaunch {
    const MARKER: &str = "released-install.json";

    #[cfg(unix)]
    pub fn acquire(run: &Path) -> io::Result<Self> {
        files::create_private_dirs(run)?;
        let path = run.join(".launching");
        let owner = ProcessIdentity::read(std::process::id())?
            .ok_or_else(|| io::Error::other("The installer cannot identify itself."))?;
        let pending = tempfile::Builder::new()
            .prefix(".launching.pending-")
            .tempdir_in(run)?;
        files::write_new(
            &pending.path().join(Self::MARKER),
            &serde_json::to_vec(&owner)?,
        )?;
        // COMPAT(2027-03-11): Do not replace an empty legacy launch lock, or leave an unowned one
        // if the installer dies between creating the directory and its marker.
        // Goes when all supported peers, clients and rollback releases use the replacement.
        if let Err(error) = platform::place_exclusive(pending.path(), &path) {
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error);
            }
            if !Self::read_owner(&path)?.is_some_and(|old| old.state() == ProcessState::Stale) {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "Another installation change is under way.",
                ));
            }
            Self::retire(&path)?;
            platform::place_exclusive(pending.path(), &path).map_err(|error| {
                if error.kind() == io::ErrorKind::AlreadyExists {
                    io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "Another installation change is under way.",
                    )
                } else {
                    error
                }
            })?;
        }
        Ok(Self { path, owner })
    }

    fn read_owner(path: &Path) -> io::Result<Option<ProcessIdentity>> {
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        }
        let marker = path.join(Self::MARKER);
        if !fs::symlink_metadata(&marker).is_ok_and(|meta| meta.is_file()) {
            return Ok(None);
        }
        Ok(files::read(&marker)?
            .map(|bytes| serde_json::from_slice(&bytes))
            .transpose()?)
    }

    pub fn owns(&self, path: &Path) -> bool {
        self.path == path && Self::read_owner(path).ok().flatten().as_ref() == Some(&self.owner)
    }

    fn retire(path: &Path) -> io::Result<()> {
        let aside = tempfile::Builder::new()
            .prefix(".launching.retired-")
            .tempdir_in(files::parent(path)?)?
            .keep();
        let retired = aside.join("lock");
        if let Err(error) = fs::rename(path, &retired) {
            let _ = fs::remove_dir(&aside);
            return Err(error);
        }
        fs::remove_file(retired.join(Self::MARKER))?;
        fs::remove_dir(retired)?;
        fs::remove_dir(aside)
    }
}

impl Drop for ReleasedLaunch {
    fn drop(&mut self) {
        if self.owns(&self.path) {
            let _ = Self::retire(&self.path);
        }
    }
}

fn said(file: &Path) -> Option<String> {
    files::text_of(file)
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

fn changed(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|meta| meta.modified()).ok()
}

fn fresh_claim(dir: &Path, marker: &Path) -> bool {
    changed(dir)
        .zip(changed(marker))
        .is_some_and(|(dir, marker)| dir <= marker)
}

fn older_than(path: &Path, age: Duration) -> bool {
    fs::metadata(path).is_ok_and(|meta| older(&meta, age))
}

fn older(meta: &Metadata, age: Duration) -> bool {
    meta.modified()
        .ok()
        .and_then(|time| time.elapsed().ok())
        .is_some_and(|elapsed| elapsed > age)
}

fn launching(pid: &str) -> bool {
    pid.parse::<u32>()
        .ok()
        .filter(|&pid| pid > 0)
        .is_some_and(|pid| {
            pid == std::process::id() || platform::launcher_runs(pid).unwrap_or(true)
        })
}

fn gone_holder(lock: &Path, holder: &Path) -> Option<String> {
    said(holder).filter(|pid| fresh_claim(lock, holder) && !launching(pid))
}

fn break_launch_lock(run: &Path, lock: &Path, holder: &Path, pid: &str, stale: Duration) {
    if gone_holder(lock, holder).is_none() && !older_than(lock, stale) {
        return;
    }
    let breaking = run.join(".launching.breaking");
    let taker_path = breaking.join("pid");
    let taker = said(&taker_path);
    let expiry = Duration::from_secs(60);
    let abandoned = match &taker {
        Some(owner) => !launching(owner),
        None => older_than(&breaking, expiry),
    };
    if abandoned && !retire_breaker(run, &breaking, taker, pid, expiry) {
        return;
    }
    if fs::create_dir(&breaking).is_err() {
        return;
    }
    if files::write_atomic(&taker_path, format!("{pid}\n").as_bytes()).is_err() {
        let _ = fs::remove_dir(&breaking);
        return;
    }
    if let Some(gone) = gone_holder(lock, holder) {
        let aside = run.join(format!(".launching.pid.{pid}"));
        if fs::rename(holder, &aside).is_ok() {
            if said(&aside).as_deref() == Some(&gone) {
                if fresh_claim(lock, &aside) {
                    let _ = fs::remove_dir(lock);
                }
            } else {
                let _ = fs::hard_link(&aside, holder);
            }
            let _ = fs::remove_file(aside);
        }
    } else if older_than(lock, stale) {
        let _ = fs::remove_file(holder);
        let _ = fs::remove_dir(lock);
    }
    if said(&taker_path).as_deref() == Some(pid) {
        let _ = fs::remove_file(taker_path);
        let _ = fs::remove_dir(breaking);
    }
}

fn retire_breaker(
    run: &Path,
    breaking: &Path,
    taker: Option<String>,
    pid: &str,
    expiry: Duration,
) -> bool {
    let name = match &taker {
        Some(owner) if owner.bytes().all(|b| b.is_ascii_digit()) => owner.clone(),
        _ => platform::directory_id(breaking).map_or_else(|| "n".into(), |id| format!("n{id}")),
    };
    let prefix = ".launching.breaking.gone-";
    for marker in files::list_of(run)
        .into_iter()
        .filter(|name| name.to_string_lossy().starts_with(prefix))
    {
        let marker = run.join(marker);
        if older_than(&marker, expiry) {
            let _ = fs::remove_dir(marker);
        }
    }
    if fs::create_dir(run.join(format!("{prefix}{name}"))).is_err() {
        return false;
    }
    let aside = run.join(format!(".launching.breaking.{pid}"));
    if fs::rename(breaking, &aside).is_err() {
        return false;
    }
    if said(&aside.join("pid")) != taker {
        if !breaking.exists() {
            let _ = fs::rename(aside, breaking);
        }
        return false;
    }
    let _ = fs::remove_file(aside.join("pid"));
    let _ = fs::remove_dir(aside);
    true
}

fn with_deadline<T>(
    wait: Duration,
    interval: Duration,
    mut attempt: impl FnMut() -> io::Result<Option<T>>,
) -> io::Result<T> {
    let start = Instant::now();
    loop {
        if let Some(guard) = attempt()? {
            return Ok(guard);
        }
        let remaining = wait.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        thread::sleep(interval.min(remaining));
    }
}

/// An `OwnedLock` for this process's writers, taken in turn: each waits behind the ones in this
/// process that asked before it (as long as each holds it is how long the next waits), and only
/// then for another process's hold, up to its `wait`. So a refusal (`WouldBlock`) means another
/// process held it all that while, not this one's own writers: but for a `wait` of zero, which
/// waits for no one, and a turn not come in `LINE_LIMIT`, which can only be a mistake (one holder
/// asking again, or holding it while it waits for something that waits for it).
#[derive(Debug)]
pub struct LineLock {
    // (The file lock is let go before the turn, so the next in line finds it free.)
    _file: OwnedLock,
    _turn: Turn,
}

impl LineLock {
    pub fn acquire(path: &Path, wait: Duration) -> io::Result<Self> {
        let turn = Turn::take(path, if wait.is_zero() { Duration::ZERO } else { LINE_LIMIT })?;
        Ok(Self {
            _file: OwnedLock::acquire(path, wait)?,
            _turn: turn,
        })
    }
}

/// This process's place in line for one lock path. On its own (with no file), for what only one
/// program changes.
#[derive(Debug)]
pub struct Turn(std::sync::Arc<Line>);

/// How long a writer waits for its turn behind this process's own: far longer than any hold.
pub const LINE_LIMIT: Duration = Duration::from_secs(120);

/// The tickets given out for one lock path in this process, the one whose turn it is, and the
/// ones given up while waiting (skipped when their turn comes).
#[derive(Debug, Default)]
struct Line {
    tickets: std::sync::Mutex<Tickets>,
    next: std::sync::Condvar,
}

#[derive(Debug, Default)]
struct Tickets {
    given: u64,
    serving: u64,
    given_up: std::collections::BTreeSet<u64>,
}

impl Tickets {
    fn advance(&mut self) {
        self.serving += 1;
        while self.given_up.remove(&self.serving) {
            self.serving += 1;
        }
    }
}

impl Turn {
    /// The line for `path`: one per lock, however its path is spelled.
    fn line(path: &Path) -> io::Result<std::sync::Arc<Line>> {
        static LINES: std::sync::LazyLock<
            std::sync::Mutex<std::collections::HashMap<PathBuf, std::sync::Arc<Line>>>,
        > = std::sync::LazyLock::new(Default::default);
        let parent = files::parent(path)?;
        files::create_private_dirs(parent)?;
        let key = fs::canonicalize(parent)?.join(path.file_name().ok_or(io::ErrorKind::InvalidInput)?);
        Ok(LINES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(key)
            .or_default()
            .clone())
    }

    pub fn take(path: &Path, limit: Duration) -> io::Result<Self> {
        let line = Self::line(path)?;
        let mut tickets = line.tickets.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let busy = || io::Error::new(io::ErrorKind::WouldBlock, "another writer in this program holds the lock");
        if limit.is_zero() && tickets.serving != tickets.given {
            return Err(busy());
        }
        let mine = tickets.given;
        tickets.given += 1;
        let until = std::time::Instant::now() + limit;
        while tickets.serving != mine {
            let left = until.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                tickets.given_up.insert(mine);
                return Err(busy());
            }
            tickets = line.next.wait_timeout(tickets, left).unwrap_or_else(std::sync::PoisonError::into_inner).0;
        }
        drop(tickets);
        Ok(Self(line))
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.0.tickets.lock().unwrap_or_else(std::sync::PoisonError::into_inner).advance();
        self.0.next.notify_all();
    }
}

/// One async writer's lock per path. Share this value among that writer's tasks
/// so same-process work waits its turn before applying the cross-process deadline.
#[derive(Clone, Debug)]
pub struct SerialLock {
    path: PathBuf,
    turns: std::sync::Arc<tokio::sync::Semaphore>,
}

impl SerialLock {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            turns: std::sync::Arc::new(tokio::sync::Semaphore::new(1)),
        }
    }

    pub async fn acquire(
        &self,
        stale: Duration,
        wait: Duration,
        on_busy: OnBusy,
    ) -> io::Result<SerialGuard> {
        let turn = self
            .turns
            .clone()
            .acquire_owned()
            .await
            .map_err(io::Error::other)?;
        let path = self.path.clone();
        // The blocking job keeps the turn if its waiting task is cancelled.
        tokio::task::spawn_blocking(move || {
            let file = StaleLock::acquire(&path, stale, wait, on_busy)?;
            Ok(SerialGuard {
                _file: file,
                _turn: turn,
            })
        })
        .await
        .map_err(io::Error::other)?
    }
}

#[derive(Debug)]
pub struct SerialGuard {
    // Release the directory before starting the next local operation.
    _file: Option<StaleLock>,
    _turn: tokio::sync::OwnedSemaphorePermit,
}

#[cfg(test)]
mod line {
    use super::*;

    /// This program's writers take their turn in the order they asked; one that won't wait
    /// (no `wait`) is told no while another of them holds it, as by another program.
    #[test]
    fn writers_in_one_program_take_their_turn_in_order() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(".lock");
        let first = LineLock::acquire(&path, Duration::from_secs(3)).unwrap();
        assert_eq!(LineLock::acquire(&path, Duration::ZERO).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        let order = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let waiting: Vec<_> = (0..4).map(|n| {
            let (asking, order) = (path.clone(), order.clone());
            let waiter = thread::spawn(move || {
                let _held = LineLock::acquire(&asking, Duration::from_secs(3)).unwrap();
                order.lock().unwrap().push(n);
            });
            // (Each asks before the next.)
            let line = Turn::line(&path).unwrap();
            while { let tickets = line.tickets.lock().unwrap(); tickets.given - tickets.serving } < n + 2 {
                thread::yield_now();
            }
            waiter
        }).collect();
        drop(first);
        for waiter in waiting {
            waiter.join().unwrap();
        }
        assert_eq!(*order.lock().unwrap(), [0, 1, 2, 3]);
        assert!(LineLock::acquire(&path, Duration::ZERO).is_ok());
    }
}

#[cfg(test)]
mod takeover {
    use super::*;
    use std::cell::{Cell, RefCell};

    const PAST: Duration = Duration::from_millis(1);

    /// A lock folder a killed holder left, past `PAST`, and when it was made.
    fn left_behind(lock: &Path) -> SystemTime {
        fs::create_dir(lock).unwrap();
        thread::sleep(Duration::from_millis(20));
        changed(lock).unwrap()
    }

    /// Two wait for one stale lock, and the first takes it over just after the second judged it
    /// stale: as it looked at the path, and as it was about to remove it. The second leaves the
    /// first's lock alone, and has it only once the first lets go.
    #[test]
    fn of_two_that_find_a_lock_stale_the_second_waits_for_the_first() {
        for overtaken_at in [1, 2] {
            let folder = tempfile::tempdir().unwrap();
            let lock = folder.path().join(".firing");
            let left = left_behind(&lock);
            let (judged, first, waited) = (Cell::new(0), RefCell::new(None), Cell::new(false));
            let second = StaleLock::acquire_judging(&lock, Duration::from_secs(10), OnBusy::Refuse, |found| {
                judged.set(judged.get() + 1);
                let stale = found.modified().unwrap() == left;
                if judged.get() == overtaken_at {
                    assert!(stale, "judged before it's taken over");
                    *first.borrow_mut() = Some(StaleLock::take(&lock, PAST).expect("stale: the first's now"));
                } else if let Some(held) = first.borrow_mut().take() {
                    assert!(!stale && lock.is_dir(), "the first's lock is there, and fresh");
                    waited.set(true);
                    drop(held);
                    assert!(!lock.exists(), "the first let go");
                }
                stale
            })
            .unwrap()
            .expect("free once the first let go");
            assert!(waited.get(), "the second had it while the first did");
            assert!(StaleLock::take(&lock, Duration::from_secs(300)).is_none(), "the second holds it");
            drop(second);
            assert!(!lock.exists());
        }
    }

    /// The second gives up at its deadline rather than take the first's lock.
    #[test]
    fn a_second_that_wont_wait_is_refused_and_leaves_the_firsts_lock() {
        for overtaken_at in [1, 2] {
            let folder = tempfile::tempdir().unwrap();
            let lock = folder.path().join(".firing");
            let left = left_behind(&lock);
            let (judged, first) = (Cell::new(0), RefCell::new(None));
            let second = StaleLock::acquire_judging(&lock, Duration::ZERO, OnBusy::Refuse, |found| {
                judged.set(judged.get() + 1);
                let stale = found.modified().unwrap() == left;
                if judged.get() == overtaken_at {
                    *first.borrow_mut() = StaleLock::take(&lock, PAST);
                }
                stale
            });
            assert_eq!(second.unwrap_err().kind(), io::ErrorKind::WouldBlock);
            assert!(first.borrow().is_some() && lock.is_dir(), "the first's lock stays");
            drop(first);
            assert!(!lock.exists(), "and is the first's to let go");
        }
    }

    /// While one removes a stale lock, neither another waiter nor its holder, back late, removes
    /// it too: by then the path could be the next holder's. One killed at it holds nothing up.
    #[cfg(unix)]
    #[test]
    fn only_one_at_a_time_removes_a_stale_lock() {
        let folder = tempfile::tempdir().unwrap();
        let lock = folder.path().join(".firing");
        let late = StaleLock::take(&lock, PAST).expect("free");
        thread::sleep(Duration::from_millis(20));
        let removing = File::open(&lock).unwrap();
        removing.try_lock().unwrap();
        assert!(StaleLock::take(&lock, PAST).is_none(), "another is removing it");
        drop(late);
        assert!(lock.is_dir(), "left to the one removing it");
        drop(removing);
        let next = StaleLock::take(&lock, PAST).expect("stale, and no one's removing it");
        drop(next);
        assert!(!lock.exists());
    }
}

#[cfg(test)]
mod folder_identity {
    use super::*;

    /// A read of the folder's making at another precision, or without it (a network mount), is
    /// still the folder this holder made; one made after the stale limit, or another inode, isn't.
    #[test]
    fn a_lock_folder_is_its_holders_however_its_making_reads() {
        let made = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let ours = FolderIdentity { id: 7, made: Some(made) };
        let coarser = FolderIdentity { id: 7, made: Some(made + Duration::from_millis(999)) };
        assert!(ours.same(coarser) && coarser.same(ours));
        assert!(ours.same(FolderIdentity { id: 7, made: None }));
        assert!(!ours.same(FolderIdentity { id: 7, made: Some(made + Duration::from_secs(10)) }));
        assert!(!ours.same(FolderIdentity { id: 8, made: Some(made) }));
    }
}
