//! Guards for the on-disk lock protocols.

use crate::files;
use kuvo_os::files as platform;
use kuvo_os::process::{self, ProcessIdentity, ProcessState};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

#[derive(serde::Serialize, serde::Deserialize)]
struct Owner {
    #[serde(flatten)]
    process: ProcessIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    boot: Option<String>,
}

// Choose once per process. If we have to write empty markers, another
// thread must never mistake one of ours for a previous use of our PID.
static THIS_OWNER: std::sync::LazyLock<Option<Owner>> = std::sync::LazyLock::new(|| {
    Some(Owner {
        process: ProcessIdentity::read(std::process::id()).ok()??,
        boot: Some(process::boot_id()?.to_owned()),
    })
});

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
        // Finish writing before the directory rename. After a power cut
        // even a lost payload still has the older, usable marker name.
        let draft = files::NewPayload::create(&pending, &marker)?;
        if let Some(owner) = THIS_OWNER.as_ref() {
            draft.file().write_all(&serde_json::to_vec(owner)?)?;
        }
        drop(draft);
        if rehome_pid {
            files::write_new(
                &pending.path().join("pid"),
                std::process::id().to_string().as_bytes(),
            )?;
        }
        // Its last owner can remove the lock between two steps here. As long as
        // ours is still there to put in place, that's a lock let go: look again.
        let vanished = |err: &io::Error| err.kind() == io::ErrorKind::NotFound && pending.path().is_dir();
        with_deadline(wait, Duration::from_millis(10), || {
            // On Windows a lock its owner is removing refuses to be opened
            // until it's gone: busy, as one held.
            match fs::symlink_metadata(path) {
                Ok(meta) if meta.is_dir() => match reap(path, rehome_pid) {
                    Ok(true) => {}
                    Ok(false) => return Ok(None),
                    Err(err) if platform::directory_conflict(&err) || vanished(&err) => return Ok(None),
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
                Err(error) if platform::directory_conflict(&error) || vanished(&error) => Ok(None),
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
        if !owner_gone(&entry.path(), pid, false) {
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

fn read_owner(marker: &Path, pid: u32) -> io::Result<Option<Owner>> {
    let file = platform::open_plain(marker)?;
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    file.take(1025).read_to_end(&mut bytes)?;
    if bytes.len() > 1024 {
        return Ok(None);
    }
    Ok(serde_json::from_slice::<Owner>(&bytes).ok().filter(|owner| {
        owner.process.pid == pid && !owner.process.start_identity.is_empty()
    }))
}

fn owner_gone(marker: &Path, pid: u32, pending: bool) -> bool {
    let Ok(saved) = read_owner(marker, pid) else { return false };
    if let Some(owner) = saved {
        if let (Some(saved), Some(now)) = (owner.boot.as_deref(), process::boot_id())
            && saved != now
        {
            return true;
        }
        return match owner.process.state() {
            ProcessState::Stale => true,
            ProcessState::Live => false,
            ProcessState::Unknown => cannot_own(marker, pid),
        };
    }
    if pid == std::process::id() {
        return !pending && THIS_OWNER.is_some();
    }
    match ProcessIdentity::read(pid) {
        Ok(None) => true,
        Err(_) => cannot_own(marker, pid),
        Ok(Some(current)) => {
            process::different_file_owner(pid, marker) || legacy_gone(marker, &current)
        }
    }
}

/// When the OS won't identify a process, only independent evidence can
/// rule it out as the writer of a lock or a keeper's resident record.
pub fn cannot_own(marker: &Path, pid: u32) -> bool {
    #[cfg(windows)]
    if let Ok(Some(program)) = process::listed_program(pid)
        && let Some(name) = Path::new(&program).file_stem()
    {
        let name = name.to_string_lossy().to_ascii_lowercase();
        if !name.is_empty() && !name.contains("kuvo")
            && !matches!(name.as_str(), "bun" | "node" | "opencode")
        {
            return true;
        }
    }
    process::different_file_owner(pid, marker)
}

// COMPAT(2027-03-11): older writers left only the PID. An mtime can
// predate both boot and process after a clock change. Check the program
// before acting, even on a marker that appears to be from a previous boot.
fn legacy_gone(marker: &Path, current: &ProcessIdentity) -> bool {
    let line = match current.command_line() {
        Ok(None) => return true,
        Err(_) => return cannot_own(marker, current.pid),
        Ok(Some(line)) => line,
    };
    // Only the resident, the bridge and the installers/removers take this
    // lock. The keeper, updater, app and Helper can all reuse its number.
    let resident_role = |verb: &str| {
        matches!(verb, "serve" | "bridge" | "join" | "wipe-member" | "remove-kuvo"
            | "remove-app" | "removal-ended" | "app-deleted")
            || verb.starts_with("install") || verb.starts_with("uninstall")
    };
    if marker.parent().and_then(Path::file_name).is_some_and(|name| name == ".client-owner") {
        return !line.names("kuvo-link")
            && !line.args().get(1).and_then(|arg| arg.to_str()).is_some_and(resident_role);
    }
    let program = match current.executable_path() {
        Ok(None) => return true,
        Err(_) => return false,
        Ok(Some(path)) => path,
    };
    let Some(name) = program.file_stem() else { return false };
    let name = name.to_string_lossy().to_ascii_lowercase();
    if name.contains("kuvo") || std::env::current_exe().is_ok_and(|ours| ours == program) {
        return false;
    }
    // Installers can rename the executable. The released bridge also ran
    // scripts under a runtime, which may itself have a different name.
    let mut args = line.args().iter().filter_map(|arg| arg.to_str());
    if args.any(|arg| resident_role(arg)
        || matches!(arg, "keep" | "repair" | "rehome" | "box" | "wake" | "preserve-before-rust")
        || Path::new(arg).file_name().is_some_and(|file| file.to_string_lossy().starts_with("kuvo-")))
    {
        return false;
    }
    if matches!(name.trim_end_matches(" (deleted)"), "node" | "bun" | "opencode") {
        // Scripted writers of other locks can be in the middle of a
        // write. Require evidence their number was reused as well.
        let Some(written) = marker.metadata().ok().and_then(|m| m.modified().ok()) else { return false };
        let Some(before) = written.checked_add(Duration::from_secs(2)) else { return false };
        return before.elapsed().is_ok_and(|age| age > kuvo_os::clock::since_start())
            || process::process_table().is_ok_and(|rows| rows.iter().any(|p| {
                p.identity == *current && p.started_ms.is_some_and(|ms|
                    std::time::UNIX_EPOCH + Duration::from_millis(ms) > before)
            }));
    }
    true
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
            .filter_map(|marker| Some((claim.join(marker), owner_pid(marker.to_str()?)?)))
            .collect();
        // (A claim still being written has no marker yet: it isn't one to judge.)
        if owners.is_empty()
            || owners
                .iter()
                .any(|(marker, pid)| !owner_gone(marker, *pid, true))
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
pub struct FileLock {
    _file: Held,
    #[cfg(target_os = "linux")]
    _directory: Option<Held>,
}

#[derive(Debug)]
struct Held(File);

impl Drop for Held {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

impl FileLock {
    fn take(path: &Path, lock: impl Fn(&File) -> io::Result<()>) -> io::Result<Self> {
        let acquire = |file| lock(&file).map(|()| Held(file));
        #[cfg(target_os = "linux")]
        let directory = if let Some(folder) = crate::rental::lock_directory(path) {
            files::create_private_dirs(&folder)?;
            Some(acquire(platform::hold_directory(&folder)?)?)
        } else {
            None
        };
        Ok(Self {
            _file: acquire(open_lock(path)?)?,
            #[cfg(target_os = "linux")]
            _directory: directory,
        })
    }
}

/// Kernel-held lock for Rust-only writers. The lock file remains after release.
pub fn try_file_lock(path: &Path) -> io::Result<FileLock> {
    FileLock::take(path, |file| file.try_lock().map_err(io::Error::from))
}

/// Wait for all readers of a retiring resource to leave it.
pub fn file_lock(path: &Path) -> io::Result<FileLock> {
    FileLock::take(path, File::lock)
}

/// In `run`: held while bot changes kept for another computer are edited, or sealed anew.
pub const HELD_EDITS: &str = ".bots-held-edit.lock";

/// `file_lock` that gives up after `wait` with `WouldBlock`: a holder that hangs is an error, and
/// never a hung save. One a killed process held is free at once. It sleeps as it waits: off the
/// async threads only.
pub fn file_lock_within(path: &Path, wait: Duration) -> io::Result<FileLock> {
    lock_within(path, wait, try_file_lock)
}

/// `file_lock_within`, beside others who share it.
pub fn shared_file_lock_within(path: &Path, wait: Duration) -> io::Result<FileLock> {
    lock_within(path, wait, try_shared_file_lock)
}

fn lock_within(path: &Path, wait: Duration, attempt: fn(&Path) -> io::Result<FileLock>) -> io::Result<FileLock> {
    with_deadline(wait, Duration::from_millis(10), || match attempt(path) {
        Ok(lock) => Ok(Some(lock)),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
        Err(error) => Err(error),
    })
    .map_err(|error| files::at("claiming", path, error))
}

/// The turn to change `run/tool-limits.json`, which the tools and the letters both count in.
pub fn tool_limits(run: &Path) -> io::Result<Turn> {
    Turn::take(&run.join("tool-limits.json"), Duration::from_secs(3))
}

/// Hold a published resource open while readers are still using it.
pub fn try_shared_file_lock(path: &Path) -> io::Result<FileLock> {
    FileLock::take(path, |file| file.try_lock_shared().map_err(io::Error::from))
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

#[cfg(all(test, unix))]
#[test]
fn old_owner_is_compared_with_the_marker_writer_even_for_a_different_caller() {
    // Use only the metadata of a root-owned file to stand in for a root
    // marker. PID 1 runs as root on the host. No elevated test needed.
    let file = Path::new("/bin/sh").canonicalize().unwrap();
    if process::of_another_account(1) && platform::owner(&file.metadata().unwrap()) == Some(0) {
        assert!(!cannot_own(&file, 1));
    }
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
