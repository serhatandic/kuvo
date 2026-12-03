//! The box's record of what its agents made (`artifacts/`), matching `artifacts/store.ts` 1:1.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::{self, File},
    io::{self, BufRead, BufReader, Write},
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

use hmac::{Hmac, Mac};
use jiff::Timestamp;
use kuvo_store::format::ObjectFormat;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;
#[path = "store_types.rs"]
mod types;
pub use types::*;
#[path = "store_reads.rs"]
mod reads;
#[path = "store_upkeep.rs"]
mod upkeep;

use super::{
    budget::budget_confirmation,
    diff::{from_patch, unified},
    index::ArtifactIndex,
    kinds::{Kind, basename, is_binary, is_text, kind_of, strip_folder_prefix, type_of},
    paths::real_of,
    policy::{CopyPolicy, DiskProbe, NoCopy},
    turnfiles::in_scratch,
};

type HmacSha256 = Hmac<Sha256>;

const ARTIFACT_INDEX_FORMAT: ObjectFormat = ObjectFormat::additive("Artifact index");
pub(crate) const ARTIFACT_SETTINGS_FORMAT: ObjectFormat =
    ObjectFormat::additive("Artifact storage settings");
pub(crate) const COPY_LIMIT: u64 = 25 * 1024 * 1024;
pub(crate) const DEFAULT_BUDGET: u64 = 1024 * 1024 * 1024;
const LINE_LIMIT: usize = 1024 * 1024;
const PATCH_LIMIT: usize = 100_000;
const OUTSIDE_WINDOW_MS: i64 = 5 * 60_000;

pub type Clock = Arc<dyn Fn() -> Timestamp + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp { size: u64, mtime_ms: i64, ctime_ms: i64, ino: u64 }

impl FileStamp {
    fn of(meta: &fs::Metadata) -> Self {
        let mtime_ms = meta.modified().ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_millis() as i64);
        let ctime_ms = kuvo_os::files::changed_ms(meta).unwrap_or(mtime_ms);
        Self { size: meta.len(), mtime_ms, ctime_ms, ino: kuvo_os::files::inode(meta) }
    }

    fn could_be_rewritten(&self, at_ms: i64) -> bool {
        let latest = self.mtime_ms.max(self.ctime_ms);
        let coarse = self.mtime_ms % 1000 == 0 || self.ctime_ms % 1000 == 0;
        at_ms - latest < if coarse { 2000 } else { 100 }
    }
}

#[derive(Clone)]
struct LookedFile { stamp: FileStamp, bytes: Option<Vec<u8>> }
#[derive(Clone)]
enum LookOutcome { Missing, Unreadable, File(LookedFile) }
#[derive(Clone)]
enum Waiting { Read, Seen { seen: LookOutcome, at_ms: i64 }, Before(Vec<u8>) }
#[derive(Clone, Copy)]
struct CopyEntry { uses: u64, size: u64 }
#[derive(Clone, Copy)]
struct RecordedStamp { stamp: FileStamp, at_ms: i64 }
struct ReadFile { hash: String, size: u64, bytes: Option<Vec<u8>>, private: Option<NoCopy> }
enum ReadOutcome { Missing, Unreadable, File(ReadFile) }

#[derive(Serialize, Deserialize)]
struct JournalLine {
    a: ArtifactHeader,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    v: Option<Version>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RestoreIntent {
    id: String,
    source: u64,
    before_n: u64,
    before_hash: Option<String>,
    hash: String,
    size: u64,
    at: String,
}

struct StoreInner {
    root: PathBuf,
    bots: Option<PathBuf>,
    default_budget: Option<u64>,
    chosen_budget: Option<u64>,
    clock: Clock,
    policy: CopyPolicy,
    key: [u8; 32],
    artifacts: ArtifactIndex,
    next_compaction: usize,
    journal_consistent: bool,
    restoring: bool,
    copies: HashMap<String, CopyEntry>,
    copy_bytes: u64,
    waiting: HashMap<String, VecDeque<Waiting>>,
    recorded: HashMap<String, RecordedStamp>,
    files: HashMap<String, String>,
    changes: broadcast::Sender<Artifact>,
}

#[derive(Clone)]
pub struct ArtifactStore {
    deferred: Arc<Deferred>,
    policy: CopyPolicy,
    write_lock: Arc<tokio::sync::Mutex<()>>,
}

struct Deferred {
    root: PathBuf,
    options: StoreOptions,
    sessions: Option<PathBuf>,
    inner: OnceLock<Arc<Mutex<StoreInner>>>,
    opening: Mutex<()>,
    changes: broadcast::Sender<Artifact>,
    tidying: Arc<tokio::sync::watch::Sender<bool>>,
}

struct WaitingGuard { inner: Arc<Mutex<StoreInner>>, paths: Vec<String> }

impl Drop for WaitingGuard {
    fn drop(&mut self) {
        let mut guard = self.inner.lock().unwrap();
        for path in &self.paths {
            if let Some(q) = guard.waiting.get_mut(path) {
                q.pop_front();
                if q.is_empty() { guard.waiting.remove(path); }
            }
        }
    }
}

fn valid_copy_hash(hash: &str) -> bool {
    hash.strip_prefix("sha256:").is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn kinds_kept_whole(kind: Kind) -> bool { matches!(kind, Kind::Memory | Kind::Skill) }
fn wall_ms() -> i64 { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64) }

fn valid_picture_session(session: &str) -> bool {
    session.strip_prefix("ses_").is_some_and(|s| !s.is_empty() && s.len() <= 120
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
}

impl ArtifactStore {
    pub fn open(root: impl AsRef<Path>, options: StoreOptions) -> Result<Self, StoreError> {
        let store = Self::deferred(root, options, None);
        store.ensure_open()?;
        Ok(store)
    }

    /// A subscription is useful before the first recording, but it must not create
    /// an artifact store. Open the history (and read citations) on actual use.
    pub fn deferred(root: impl AsRef<Path>, options: StoreOptions, sessions: Option<PathBuf>) -> Self {
        let root = root.as_ref().to_path_buf();
        let policy = options.disk.clone().map_or_else(|| CopyPolicy::for_folder(root.clone()), CopyPolicy::new);
        let (changes, _) = broadcast::channel(256);
        Self {
            deferred: Arc::new(Deferred {
                root, options, sessions, inner: OnceLock::new(), opening: Mutex::new(()), changes,
                tidying: Arc::new(tokio::sync::watch::Sender::new(false)),
            }),
            policy,
            write_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    pub fn ensure_open(&self) -> Result<(), StoreError> { self.inner().map(|_| ()) }

    /// Passive empty copies need no database. An existing history must still be
    /// read and any format refusal retained when a real reader asks for it.
    pub fn ensure_history(&self) -> Result<(), StoreError> {
        if self.deferred.inner.get().is_some() || !matches!(fs::metadata(&self.deferred.root), Err(e) if e.kind() == io::ErrorKind::NotFound) {
            self.ensure_open()?;
        }
        Ok(())
    }

    fn history(&self) -> Option<&Arc<Mutex<StoreInner>>> {
        self.ensure_history().ok()?;
        self.deferred.inner.get()
    }

    fn inner(&self) -> Result<&Arc<Mutex<StoreInner>>, StoreError> {
        let d = &self.deferred;
        if let Some(inner) = d.inner.get() { return Ok(inner); }
        let _opening = d.opening.lock().unwrap();
        if let Some(inner) = d.inner.get() { return Ok(inner); }
        let root = d.root.clone();
        let mut options = d.options.clone();
        let citations = d.sessions.as_ref().map(|sessions| {
            let prev = super::prepare::load_citation_checkpoints(&root);
            let (shown, checkpoints) = super::prepare::citation_update(sessions, &prev);
            options.shown.extend(shown);
            (prev, checkpoints)
        });
        kuvo_store::files::create_private_dirs(&root.join("log"))?;
        kuvo_store::files::create_private_dirs(&root.join("copies"))?;
        for name in ["log", "copies"] {
            kuvo_store::files::sync_folder_through(&root.join(name), root.parent().unwrap_or(&root))?;
        }
        let chosen_budget = read_settings(&root)?.get("budget").and_then(Value::as_u64);
        let key = key_in(&root)?;
        let artifacts = ArtifactIndex::open(root.join("log"), &root.join("index-v1.sqlite"))?;
        let restoring = root.join("restore-intent.json").try_exists()?;
        let mut inner = StoreInner {
            root,
            bots: options.bots,
            default_budget: options.budget,
            chosen_budget,
            clock: options.clock.unwrap_or_else(|| Arc::new(system_clock)),
            policy: self.policy.clone(),
            key,
            artifacts,
            next_compaction: 0,
            journal_consistent: true,
            restoring,
            copies: HashMap::new(),
            copy_bytes: 0,
            waiting: HashMap::new(),
            recorded: HashMap::new(),
            files: HashMap::new(),
            changes: d.changes.clone(),
        };
        inner.load(&options.shown)?;
        inner.resume_restore().map_err(io::Error::other)?;
        inner.restoring = false;
        resolve_files(&mut inner);
        if let Some((prev, checkpoints)) = citations && prev != checkpoints {
            super::prepare::save_citation_checkpoints(&d.root, &checkpoints);
        }
        let tidy = !upkeep::tidied(&d.root);
        let shared = d.inner.get_or_init(|| Arc::new(Mutex::new(inner)));
        if tidy { self.tidy_in_background(shared.clone()); }
        Ok(shared)
    }

    /// Tidy the record once, on its own thread, holding the store's writes back only while it
    /// drops a chunk or compacts.
    fn tidy_in_background(&self, shared: Arc<Mutex<StoreInner>>) {
        let (write_lock, tidying) = (self.write_lock.clone(), self.deferred.tidying.clone());
        tidying.send_replace(true);
        // (Done however it ends, a panic too: nothing waits for it forever.)
        struct Done(Arc<tokio::sync::watch::Sender<bool>>);
        impl Drop for Done { fn drop(&mut self) { self.0.send_replace(false); } }
        let spawned = std::thread::Builder::new().name("outputs-tidy".into()).spawn(move || {
            let _done = Done(tidying);
            upkeep::tidy(&shared, &write_lock);
        });
        if spawned.is_err() { self.deferred.tidying.send_replace(false); }
    }

    /// Wait until the one-time tidy of the record (if this open started one) is done.
    pub async fn tidied(&self) {
        let mut tidying = self.deferred.tidying.subscribe();
        let _ = tidying.wait_for(|running| !running).await;
    }

    pub fn id_of(path: &str) -> String { format!("art_{}", &hex::encode(Sha256::digest(path.as_bytes()))[..24]) }
    pub fn subscribe(&self) -> broadcast::Receiver<Artifact> { self.deferred.changes.subscribe() }
    pub fn get(&self, id: &str) -> Option<Artifact> { self.history()?.lock().unwrap().artifacts.get(id) }
    pub fn at(&self, path: &str) -> Option<Artifact> { self.get(&Self::id_of(path)) }
    pub fn can_restore(&self, header: &ArtifactHeader) -> bool { self.history().is_some_and(|inner| inner.lock().unwrap().can_restore(header)) }
    pub async fn settled(&self) { let _ = self.write_lock.lock().await; }
    pub fn bytes(&self, id: &str, n: u64) -> Option<Option<Vec<u8>>> { self.history()?.lock().unwrap().bytes(id, n) }
    pub fn list(&self, scope: &Scope, limit: usize, before: Option<&str>) -> (Vec<Summary>, Option<String>) {
        self.history().map_or_else(Default::default, |inner| inner.lock().unwrap().list(scope, limit, before))
    }
    pub fn session_outputs(&self, sessions: Option<&[String]>) -> Vec<Summary> {
        self.history().map_or_else(Vec::new, |inner| inner.lock().unwrap().session_outputs(sessions))
    }
    pub fn timeline(&self, scope: &Scope, limit: usize, before: Option<&str>) -> (Vec<(ArtifactHeader, Version)>, Option<String>) {
        self.timeline_projected(scope, limit, before, |header, version| (header.clone(), version))
    }
    pub(crate) fn timeline_projected<T>(&self, scope: &Scope, limit: usize, before: Option<&str>, project: impl FnMut(&ArtifactHeader, Version) -> T) -> (Vec<T>, Option<String>) {
        self.history().map_or_else(Default::default, |inner| inner.lock().unwrap().timeline(scope, limit, before, project))
    }
    pub fn storage(&self) -> Result<StorageInfo, StoreError> { Ok(self.inner()?.lock().unwrap().storage()?) }
    pub fn set_budget(&self, bytes: u64, confirmed: bool) -> Result<Option<String>, StoreError> {
        self.inner()?.lock().unwrap().set_budget(bytes, confirmed)
    }
    pub(crate) fn clear_older(&self, before: Option<&str>) -> Result<usize, StoreError> { Ok(self.inner()?.lock().unwrap().clear_older(before)?) }

    pub fn resolve_files(&self) {
        if let Some(inner) = self.history() { resolve_files(&mut inner.lock().unwrap()); }
    }

    /// Whether `path` matches what the record already has or will record from queued work.
    pub fn as_seen(&self, path: &str) -> bool {
        let now = stat_file_stamp(Path::new(path));
        let Some(inner) = self.history() else { return !matches!(now, StatStamp::File(_)); };
        let inner = inner.lock().unwrap();
        if let Some(last) = inner.waiting.get(path).and_then(VecDeque::back) {
            return match last {
                Waiting::Read => true,
                Waiting::Before(before) => matches!(now, StatStamp::File(st) if st.size == before.len() as u64)
                    && matches!(look(Path::new(path)), LookOutcome::File(f) if f.bytes.as_deref() == Some(before.as_slice())),
                Waiting::Seen { seen, at_ms } => match (seen, now) {
                    (LookOutcome::Missing, StatStamp::Missing) => true,
                    (LookOutcome::File(seen_f), StatStamp::File(now_st)) if seen_f.stamp == now_st => {
                        !seen_f.stamp.could_be_rewritten(*at_ms) || match look(Path::new(path)) {
                            LookOutcome::File(read_f) => match (&read_f.bytes, &seen_f.bytes) {
                                (Some(a), Some(b)) => a == b,
                                _ => read_f.stamp == seen_f.stamp,
                            },
                            _ => false,
                        }
                    }
                    _ => false,
                },
            };
        }
        let artifact = inner.artifacts.get(&Self::id_of(path));
        match now {
            StatStamp::Unreadable => true,
            StatStamp::Missing => artifact.is_none_or(|a| a.gone.is_some()),
            StatStamp::File(now_st) => {
                let Some(artifact) = artifact else { return false };
                let Some(latest) = artifact.versions.last() else { return false };
                if artifact.gone.is_some() || latest.size != now_st.size { return false; }
                if let Some(rec) = inner.recorded.get(path) {
                    if rec.stamp != now_st { return false; }
                    if !rec.stamp.could_be_rewritten(rec.at_ms) { return true; }
                }
                match inner.read_file(Path::new(path), None) {
                    ReadOutcome::Unreadable => true,
                    ReadOutcome::File(read) => latest.hash.as_deref() == Some(&read.hash),
                    ReadOutcome::Missing => false,
                }
            }
        }
    }

    fn enqueue_waiting(&self, paths: &[String], waits: Option<Waiting>) -> Option<WaitingGuard> {
        let shared = self.inner().ok()?;
        let Some(waits) = waits else {
            return Some(WaitingGuard { inner: shared.clone(), paths: Vec::new() });
        };
        let mut inner = shared.lock().unwrap();
        for path in paths {
            inner.waiting.entry(path.clone()).or_default().push_back(waits.clone());
        }
        Some(WaitingGuard { inner: shared.clone(), paths: paths.to_vec() })
    }

    /// The files retained alongside a conversation include inline pictures which
    /// never appeared as a file-writing tool call. Discover them in their own
    /// session folder (including transcript-pictures), without following links.
    /// Kuvo's paste paths have a fresh random directory per file, and transcript
    /// pictures have their hash in the filename. These retained originals are
    /// immutable; the preview verifies the hash even if something edits one.
    /// Existing records are left untouched; old pictures keep their file time.
    pub async fn reconcile_output_pictures(&self, sessions: Option<&[String]>) -> io::Result<()> {
        let Some(sessions) = sessions else { return Ok(()) };
        let root = self.attachment_root();
        let sessions = sessions.to_vec();
        let found = tokio::task::spawn_blocking(move || -> io::Result<_> {
            let mut found = Vec::new();
            for session in sessions {
                if !valid_picture_session(&session) { continue; }
                let mut dirs = vec![root.join(&session)];
                while let Some(dir) = dirs.pop() {
                    match fs::symlink_metadata(&dir) {
                        Ok(m) if m.is_dir() => {},
                        Ok(_) => continue,
                        Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                        Err(e) => return Err(e),
                    }
                    for entry in fs::read_dir(dir)? {
                        let entry = entry?;
                        let kind = entry.file_type()?;
                        if kind.is_dir() {
                            dirs.push(entry.path());
                        } else if kind.is_file() {
                            let path = entry.path();
                            let name = path.to_string_lossy();
                            if kind_of(&name, None, false) != Kind::Image { continue; }
                            let at = entry.metadata()?.modified().ok()
                                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                                .and_then(|t| Timestamp::from_millisecond(t.as_millis() as i64).ok());
                            found.push((session.clone(), path, at));
                        }
                    }
                }
            }
            Ok(found)
        }).await.map_err(io::Error::other)??;
        if found.is_empty() { return Ok(()) }
        let lock = self.write_lock.clone().lock_owned().await;
        let store = self.clone();
        let missing = tokio::task::spawn_blocking(move || -> io::Result<_> {
            let inner = store.inner().map_err(io::Error::other)?.lock().unwrap();
            let mut missing = Vec::new();
            for (session, path, at) in found {
                if inner.artifacts.get_checked(&Self::id_of(&path.to_string_lossy()))?.is_none_or(|a|
                    !a.where_.sessions.contains(&session) || !a.versions.iter().any(|v| v.before != Some(true))) {
                    missing.push((session, path, at));
                }
            }
            Ok(missing)
        }).await.map_err(io::Error::other)??;
        if missing.is_empty() { return Ok(()) }
        self.policy.learn(&missing.iter().map(|(_, path, _)| path.clone()).collect::<Vec<_>>()).await;
        let store = self.clone();
        tokio::task::spawn_blocking(move || -> io::Result<()> {
            let _lock = lock;
            for (session, path, at) in missing {
                let made = Made {
                    via: "attachment".into(),
                    where_: MadeWhere { session: Some(session.clone()), ..Default::default() },
                    at,
                    ..Default::default()
                };
                let mut inner = store.inner().map_err(io::Error::other)?.lock().unwrap();
                let name = path.to_string_lossy();
                inner.change_now(&name, &made, None);
                if !inner.artifacts.get_checked(&Self::id_of(&name))?.is_some_and(|a|
                    a.where_.sessions.contains(&session) && a.versions.iter().any(|v| v.before != Some(true))) {
                    return Err(io::Error::other("A conversation picture could not be recorded"));
                }
            }
            Ok(())
        }).await.map_err(io::Error::other)?
    }

    pub(crate) fn attachment_root(&self) -> PathBuf {
        self.deferred.root.with_file_name("attachments")
    }

    pub(crate) fn is_retained_picture(&self, path: &str, session: &str) -> bool {
        valid_picture_session(session) && Path::new(path).starts_with(self.attachment_root().join(session))
    }

    pub fn change(&self, path: &str, made: Made) -> impl std::future::Future<Output = Option<Artifact>> + Send + 'static {
        let (at_ms, seen, path) = (wall_ms(), look(Path::new(path)), path.to_owned());
        let wait = self.enqueue_waiting(std::slice::from_ref(&path), Some(Waiting::Seen { seen: seen.clone(), at_ms }));
        let this = self.clone();
        async move {
            let _wait = wait?;
            let _lock = this.write_lock.lock().await;
            this.policy.learn(&[PathBuf::from(&path)]).await;
            this.inner().ok()?.lock().unwrap().change_now(&path, &made, Some((seen, at_ms)))
        }
    }

    pub fn change_all(&self, paths: &[String], made: Made) -> impl std::future::Future<Output = ()> + Send + 'static {
        let paths = paths.to_vec();
        let wait = (!paths.is_empty()).then(|| self.enqueue_waiting(&paths, Some(Waiting::Read))).flatten();
        let this = self.clone();
        async move {
            let Some(_wait) = wait else { return };
            let _lock = this.write_lock.lock().await;
            let pb: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
            this.policy.learn(&pb).await;
            for path in &paths {
                let Ok(inner) = this.inner() else { break; };
                let _ = inner.lock().unwrap().change_now(path, &made, None);
                if paths.len() > 1 { tokio::task::yield_now().await; }
            }
        }
    }

    pub fn before(&self, path: &str, bytes: Vec<u8>, bot: Option<String>, at: Option<Timestamp>) -> impl std::future::Future<Output = ()> + Send + 'static {
        let path = path.to_owned();
        let should_wait = {
            self.inner().is_ok_and(|inner| {
                let inner = inner.lock().unwrap();
                inner.artifacts.get(&Self::id_of(&path)).is_none() && !inner.waiting.contains_key(&path)
            })
        };
        let wait = self.enqueue_waiting(std::slice::from_ref(&path), should_wait.then(|| Waiting::Before(bytes.clone())));
        let this = self.clone();
        async move {
            let Some(_wait) = wait else { return; };
            let _lock = this.write_lock.lock().await;
            this.policy.learn(&[PathBuf::from(&path)]).await;
            let Ok(inner) = this.inner() else { return; };
            let mut inner = inner.lock().unwrap();
            let when = at.unwrap_or_else(|| (inner.clock)());
            inner.before_now(&path, &bytes, bot.as_deref(), when);
        }
    }

    pub async fn pin(&self, id: &str, pinned: Option<(PinBy, Option<String>)>) -> Option<Artifact> {
        let path = self.get(id).map(|a| PathBuf::from(&a.path));
        let _lock = self.write_lock.lock().await;
        if let Some(path) = path { self.policy.learn(&[path]).await; }
        self.history()?.lock().unwrap().pin_now(id, pinned)
    }

    pub async fn restore(&self, id: &str, n: u64, at: Option<Timestamp>) -> Result<Artifact, String> {
        let path = self.get(id).map(|a| PathBuf::from(&a.path));
        let _lock = self.write_lock.lock().await;
        if let Some(path) = path { self.policy.learn(&[path]).await; }
        let mut inner = self.inner().map_err(|e| e.to_string())?.lock().unwrap();
        let when = at.unwrap_or_else(|| (inner.clock)());
        inner.restore_now(id, n, when)
    }

    pub fn shown(&self, path: &str, made: Made) -> impl std::future::Future<Output = Option<Artifact>> + Send + 'static {
        let path = path.to_owned();
        let wait = self.enqueue_waiting(std::slice::from_ref(&path), Some(Waiting::Read));
        let this = self.clone();
        async move {
            let _wait = wait?;
            let _lock = this.write_lock.lock().await;
            this.policy.learn(&[PathBuf::from(&path)]).await;
            this.inner().ok()?.lock().unwrap().shown_now(&path, &made)
        }
    }

    pub async fn check_gone(&self, id: &str) -> Option<Artifact> {
        let _lock = self.write_lock.lock().await;
        self.history()?.lock().unwrap().check_gone_now(id)
    }

    pub async fn image_preview(&self, id: &str, n: u64) -> Option<Option<Vec<u8>>> {
        let copy = self.bytes(id, n)?;
        if copy.is_some() { return Some(copy); }
        let (path, hash) = {
            let inner = self.history()?.lock().unwrap();
            let artifact = inner.artifacts.get(id)?;
            let version = artifact.versions.last()?;
            let hash = version.hash.as_deref().filter(|h| h.starts_with("sha256:"));
            if artifact.kind != Kind::Image || version.n != n || hash.is_none() || version.reason.is_some_and(NoCopy::is_private) {
                return Some(None);
            }
            (PathBuf::from(&artifact.path), hash.unwrap().to_owned())
        };
        self.policy.learn(std::slice::from_ref(&path)).await;
        match self.history()?.lock().unwrap().read_file(&path, None) {
            ReadOutcome::File(file) if file.hash == hash => Some(file.bytes),
            _ => Some(None),
        }
    }
}

fn resolve_files(inner: &mut StoreInner) {
        let mut after = String::new();
        loop {
            let batch = inner.artifacts.paths(&after);
            let Some((last_id, _)) = batch.last() else { break };
            after = last_id.clone();
            for (id, path) in batch {
                if !inner.files.contains_key(&id)
                    && let Some(real) = real_of(Path::new(&path))
                {
                    let real_str = real.to_string_lossy().into_owned();
                    if real_str != path { inner.files.insert(id, real_str); }
                }
            }
        }
    }

enum StatStamp { Missing, Unreadable, File(FileStamp) }

fn is_not_found(err: &io::Error) -> bool {
    matches!(err.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory)
}

fn stat_file_stamp(path: &Path) -> StatStamp {
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() => StatStamp::File(FileStamp::of(&meta)),
        Ok(_) => StatStamp::Missing,
        Err(err) if is_not_found(&err) => StatStamp::Missing,
        Err(_) => StatStamp::Unreadable,
    }
}

fn look(path: &Path) -> LookOutcome {
    let meta = match fs::metadata(path) {
        Ok(meta) if meta.is_file() => meta,
        Ok(_) => return LookOutcome::Missing,
        Err(err) if is_not_found(&err) => return LookOutcome::Missing,
        Err(_) => return LookOutcome::Unreadable,
    };
    let mut stamp = FileStamp::of(&meta);
    if stamp.size > COPY_LIMIT {
        return LookOutcome::File(LookedFile { stamp, bytes: None });
    }
    match fs::read(path) {
        Ok(bytes) => {
            stamp.size = bytes.len() as u64;
            LookOutcome::File(LookedFile { stamp, bytes: Some(bytes) })
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => LookOutcome::Missing,
        Err(_) => LookOutcome::Unreadable,
    }
}

fn key_in(root: &Path) -> io::Result<[u8; 32]> {
    let file = root.join("key");
    if let Ok(bytes) = fs::read(&file) && let Ok(key) = <[u8; 32]>::try_from(bytes) {
        return Ok(key);
    }
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).map_err(io::Error::other)?;
    kuvo_store::files::write_secret(&file, &key)?;
    Ok(key)
}

fn read_settings(root: &Path) -> Result<Map<String, Value>, StoreError> {
    let Some(raw) = kuvo_store::files::text_of(&root.join("settings.json")) else { return Ok(Map::new()) };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else { return Ok(Map::new()) };
    if !val.is_object() { return Ok(Map::new()); }
    Ok(ARTIFACT_SETTINGS_FORMAT.decode(val)?.fields)
}

fn encode_journal_line(header: &ArtifactHeader, version: Option<&Version>) -> io::Result<String> {
    let Value::Object(fields) = serde_json::to_value(JournalLine { a: header.clone(), v: version.cloned() }).map_err(io::Error::other)? else {
        unreachable!();
    };
    serde_json::to_string(&ARTIFACT_INDEX_FORMAT.encode(fields)).map_err(io::Error::other)
}

impl StoreInner {
    fn now(&self) -> Timestamp { (self.clock)() }
    fn budget(&self) -> u64 { self.chosen_budget.or(self.default_budget).unwrap_or(DEFAULT_BUDGET) }

    fn copy_path(&self, hash: &str) -> PathBuf {
        let hex = hash.strip_prefix("sha256:").unwrap_or(hash);
        self.root.join("copies").join(&hex[..hex.len().min(2)]).join(hex)
    }

    fn keep_copy(&self, hash: &str, bytes: &[u8]) -> io::Result<()> {
        let file = self.copy_path(hash);
        if let Some(saved) = kuvo_store::files::read(&file)? {
            if saved != bytes { return Err(io::Error::new(io::ErrorKind::InvalidData, "Artifact copy does not match its saved hash")); }
            return kuvo_store::files::sync_file_through(&file, &self.root);
        }
        kuvo_store::files::write_atomic_through(&file, bytes, &self.root)
    }

    fn use_copy(&mut self, hash: &str, size: u64, delta: i64) {
        if !hash.starts_with("sha256:") { return; }
        let entry = self.copies.entry(hash.to_owned()).or_insert(CopyEntry { uses: 0, size });
        if entry.uses == 0 && delta > 0 { self.copy_bytes = self.copy_bytes.saturating_add(entry.size); }
        entry.uses = if delta > 0 { entry.uses.saturating_add(delta as u64) } else { entry.uses.saturating_sub((-delta) as u64) };
        if entry.uses > 0 { return; }
        let removed_size = entry.size;
        self.copies.remove(hash);
        self.copy_bytes = self.copy_bytes.saturating_sub(removed_size);
        let _ = kuvo_store::files::remove_file_synced(&self.copy_path(hash));
    }

    fn told(&self, artifact: Artifact) -> Artifact {
        let _ = self.changes.send(artifact.clone());
        artifact
    }

    fn write_entry(&mut self, artifact: &Artifact, version: Option<&Version>) -> io::Result<()> {
        if !self.journal_consistent || (!self.restoring && self.root.join("restore-intent.json").try_exists()?) {
            return Err(io::Error::other("The artifact journal must be reopened before another write"));
        }
        // Copy accounting and the index fold use the same authoritative prior
        // row. There is one writer under the store lock; don't deserialize its
        // growing version history a second time inside the same operation.
        let previous = self.artifacts.get_checked(&artifact.id)?;
        let previous_version = version.and_then(|v| previous.as_ref()?.versions.iter().find(|old| old.n == v.n));
        let kept = |v: &Version| v.kept.then(|| v.hash.clone()).flatten().map(|hash| (hash, v.size));
        let old_copy = previous_version.and_then(kept);
        let new_copy = version.and_then(kept);
        if let Some((hash, _)) = &new_copy {
            if !valid_copy_hash(hash) { return Err(io::ErrorKind::InvalidData.into()) }
            kuvo_store::files::sync_file_through(&self.copy_path(hash), &self.root)?;
        }
        let line = format!("{}\n", encode_journal_line(&artifact.header, version)?);
        let log_file = self.root.join("log").join(format!("{}.jsonl", &stamp(self.now())[..7]));
        let result = kuvo_store::files::append_journal_record(&log_file, line.as_bytes())
            .and_then(|()| self.artifacts.appended(previous, artifact, version, true));
        let lines = match result {
            Ok(lines) => lines,
            Err(error) => {
                // No reclaim or further confirmations against an uncertain
                // index. Reopening replays the durable journal.
                self.journal_consistent = false;
                return Err(error);
            }
        };
        if old_copy != new_copy {
            if let Some((hash, size)) = new_copy { self.use_copy(&hash, size, 1); }
            if let Some((hash, size)) = old_copy { self.use_copy(&hash, size, -1); }
        }
        if lines >= self.next_compaction { self.check_compaction(lines); }
        if !self.files.contains_key(&artifact.id)
            && let Some(real) = real_of(Path::new(&artifact.path))
        {
            let real_str = real.to_string_lossy().into_owned();
            if real_str != artifact.path { self.files.insert(artifact.id.clone(), real_str); }
        }
        Ok(())
    }

    fn can_restore(&self, header: &ArtifactHeader) -> bool {
        self.bots.as_ref().is_some_and(|b| strip_folder_prefix(&header.path, &b.to_string_lossy()).is_some())
            || header.where_.project.as_deref().is_some_and(|p| strip_folder_prefix(&header.path, p).is_some())
    }

    fn read_file(&self, path: &Path, seen: Option<LookOutcome>) -> ReadOutcome {
        let looked = match seen.unwrap_or_else(|| look(path)) {
            LookOutcome::Missing => return ReadOutcome::Missing,
            LookOutcome::Unreadable => return ReadOutcome::Unreadable,
            LookOutcome::File(file) => file,
        };
        let privacy = self.policy.privacy(path);
        let Some(bytes) = looked.bytes else {
            return ReadOutcome::File(ReadFile {
                hash: format!("stat:{}:{}", looked.stamp.size, looked.stamp.mtime_ms),
                size: looked.stamp.size,
                bytes: None,
                private: privacy,
            });
        };
        if let Some(privacy) = privacy {
            let mut mac = HmacSha256::new_from_slice(&self.key).expect("32-byte key");
            mac.update(&bytes);
            return ReadOutcome::File(ReadFile {
                hash: format!("keyed:{}", hex::encode(mac.finalize().into_bytes())),
                size: looked.stamp.size,
                bytes: None,
                private: Some(privacy),
            });
        }
        ReadOutcome::File(ReadFile {
            hash: format!("sha256:{}", hex::encode(Sha256::digest(&bytes))),
            size: looked.stamp.size,
            bytes: Some(bytes),
            private: None,
        })
    }

    fn no_copy(&self, artifact: &Artifact, readable: bool) -> Option<NoCopy> {
        if !readable { return Some(NoCopy::TooBig); }
        let always = artifact.pinned.is_some() || kinds_kept_whole(artifact.kind);
        (!always && artifact.kind == Kind::Code && self.policy.in_git(Path::new(&artifact.path))).then_some(NoCopy::Git)
    }

    fn refine(kind: Kind, bytes: Option<&[u8]>) -> Kind {
        if kind == Kind::Code && bytes.is_some_and(is_binary) { Kind::File } else { kind }
    }

    fn note(artifact: &mut Artifact, made: &Made) -> bool {
        let mut changed = false;
        let mut push_unique = |vec: &mut Vec<String>, val: &Option<String>| {
            if let Some(v) = val && !vec.contains(v) { vec.push(v.clone()); changed = true; }
        };
        push_unique(&mut artifact.where_.bots, &made.where_.bot);
        push_unique(&mut artifact.where_.sessions, &made.where_.session);
        push_unique(&mut artifact.where_.groups, &made.where_.group);
        if let Some(project) = &made.where_.project && artifact.where_.project.is_none() {
            artifact.where_.project = Some(project.clone());
            changed = true;
        }
        changed
    }

    fn same_turn(latest: &Version, made: &Made, now: Timestamp) -> bool {
        if latest.before == Some(true) || made.separate || latest.via.iter().any(|v| v == "restore" || v == "replaced") {
            return false;
        }
        match (&made.turn, &latest.turn) {
            (Some(a), Some(b)) => a.session == b.session && a.message == b.message,
            (None, None) if made.by.kind == latest.by.kind && made.by.kind != WhoKind::Agent => {
                parse_millis(&latest.at).is_some_and(|prev| now.as_millisecond() - prev < OUTSIDE_WINDOW_MS)
            }
            _ => false,
        }
    }

    fn change_now(&mut self, path: &str, made: &Made, looked: Option<(LookOutcome, i64)>) -> Option<Artifact> {
        let now = made.at.unwrap_or_else(|| self.now());
        let (seen, at_ms) = looked.unwrap_or_else(|| (look(Path::new(path)), wall_ms()));
        let seen_stamp = match &seen { LookOutcome::File(f) => Some(f.stamp), _ => None };
        let read = match self.read_file(Path::new(path), Some(seen)) {
            ReadOutcome::Unreadable => return None,
            ReadOutcome::Missing => {
                self.recorded.remove(path);
                let mut artifact = self.artifacts.get(&ArtifactStore::id_of(path))?;
                if artifact.versions.last().is_some_and(|v| v.status == VersionStatus::Deleted) { return None; }
                artifact.gone = Some(stamp(now));
                Self::note(&mut artifact, made);
                return self.add_version(artifact, PendingVersion::deleted(), made, now, None);
            }
            ReadOutcome::File(read) => read,
        };

        let mut artifact = self.artifacts.get(&ArtifactStore::id_of(path)).unwrap_or_else(|| {
            let kind = Self::refine(kind_of(path, self.bots.as_deref(), made.download), read.bytes.as_deref());
            let binary = read.bytes.as_deref().is_some_and(is_binary);
            Artifact::from_header(ArtifactHeader {
                id: ArtifactStore::id_of(path),
                path: path.to_owned(),
                name: basename(path).to_owned(),
                kind,
                mime: type_of(path, binary).to_owned(),
                where_: Where::default(),
                pinned: None,
                gone: None,
                shown: None,
                living: None,
                git: self.policy.in_git(Path::new(path)).then_some(true),
                updated: stamp(now),
            }, Vec::new())
        });

        let unchanged = artifact.versions.last().is_some_and(|latest| {
            latest.hash.as_deref() == Some(read.hash.as_str())
                && (artifact.gone.is_none() || latest.status != VersionStatus::Deleted)
        });
        if unchanged {
            if let Some(st) = seen_stamp { self.recorded.insert(path.to_owned(), RecordedStamp { stamp: st, at_ms }); }
            let back = artifact.gone.take().is_some();
            if made.keep
                && let Some(latest) = artifact.versions.last_mut()
                && !latest.kept
                && let Some(bytes) = &read.bytes
                && !latest.reason.is_some_and(NoCopy::is_private)
            {
                self.keep_copy(&read.hash, bytes).ok()?;
                latest.kept = true;
                latest.reason = None;
                let snap = latest.clone();
                self.write_entry(&artifact, Some(&snap)).ok()?;
            }
            let noted = Self::note(&mut artifact, made);
            let same_turn = artifact.versions.last().is_some_and(|l| Self::same_turn(l, made, now));
            if same_turn && made.via != "shell" && made.via != "outside"
                && let Some(latest) = artifact.versions.last_mut()
                && !latest.via.contains(&made.via)
            {
                latest.via.push(made.via.clone());
                let snap = latest.clone();
                self.write_entry(&artifact, Some(&snap)).ok()?;
                return Some(self.told(artifact));
            }
            if noted || back {
                self.write_entry(&artifact, None).ok()?;
                return Some(self.told(artifact));
            }
            return None;
        }

        artifact.gone = None;
        Self::note(&mut artifact, made);
        let reason = read.private.or_else(|| {
            if made.keep { read.bytes.is_none().then_some(NoCopy::TooBig) } else { self.no_copy(&artifact, read.bytes.is_some()) }
        });
        // Conversation attachments already have their own retention policy.
        // Index their hash and path without creating a second durable copy.
        let keep = reason.is_none() && made.via != "attachment";
        if keep && let Some(bytes) = &read.bytes && self.keep_copy(&read.hash, bytes).is_err() {
            return None;
        }
        let patch = (reason == Some(NoCopy::Git))
            .then(|| made.patch.as_deref().map(|p| truncate_chars(p, PATCH_LIMIT)))
            .flatten();
        let status = match artifact.versions.last() {
            Some(l) if l.status != VersionStatus::Deleted => VersionStatus::Modified,
            _ => VersionStatus::Added,
        };
        let added = self.add_version(
            artifact,
            PendingVersion { status, hash: Some(read.hash), size: read.size, kept: keep, reason, patch, restored: None },
            made,
            now,
            keep.then_some(read.bytes.as_deref()).flatten(),
        );
        if added.is_some() && let Some(st) = seen_stamp {
            self.recorded.insert(path.to_owned(), RecordedStamp { stamp: st, at_ms });
        }
        added
    }

    fn before_now(&mut self, path: &str, bytes: &[u8], bot: Option<&str>, at: Timestamp) {
        if self.artifacts.get(&ArtifactStore::id_of(path)).is_some()
            || bytes.len() as u64 > COPY_LIMIT
            || self.policy.privacy(Path::new(path)).is_some()
        {
            return;
        }
        let kind = Self::refine(kind_of(path, self.bots.as_deref(), false), Some(bytes));
        if !kinds_kept_whole(kind)
            && ((kind == Kind::Code && self.policy.in_git(Path::new(path))) || self.policy.low_on(bytes.len() as u64))
        {
            return;
        }
        let hash = format!("sha256:{}", hex::encode(Sha256::digest(bytes)));
        if self.keep_copy(&hash, bytes).is_err() { return; }
        let at_str = stamp(at);
        let version = Version {
            n: 0,
            at: at_str.clone(),
            size: bytes.len() as u64,
            hash: Some(hash.clone()),
            kept: true,
            before: Some(true),
            ..Default::default()
        };
        let artifact = Artifact::from_header(ArtifactHeader {
            id: ArtifactStore::id_of(path),
            path: path.to_owned(),
            name: basename(path).to_owned(),
            kind,
            mime: type_of(path, is_binary(bytes)).to_owned(),
            where_: Where { bots: bot.into_iter().map(str::to_owned).collect(), ..Default::default() },
            pinned: None,
            gone: None,
            shown: None,
            living: None,
            git: None,
            updated: at_str,
        }, vec![version.clone()]);
        self.recorded.remove(path);
        let _ = self.write_entry(&artifact, Some(&version));
    }

    fn pin_now(&mut self, id: &str, pinned: Option<(PinBy, Option<String>)>) -> Option<Artifact> {
        let mut artifact = self.artifacts.get(id)?;
        artifact.pinned = pinned.as_ref().map(|(by, note)| Pinned { by: *by, at: stamp(self.now()), note: note.clone() });
        self.write_entry(&artifact, None).ok()?;
        if pinned.is_some()
            && let Some(latest) = artifact.versions.last()
            && !latest.kept
            && (latest.reason == Some(NoCopy::Git)
                || latest.reason.is_none() && latest.via.iter().any(|via| via == "attachment"))
            && let Some(expected_hash) = latest.hash.clone()
            && let ReadOutcome::File(read) = self.read_file(Path::new(&artifact.path), None)
            && let Some(bytes) = read.bytes
            && read.hash == expected_hash
            && self.keep_copy(&read.hash, &bytes).is_ok()
        {
            if let Some(latest_mut) = artifact.versions.last_mut() {
                latest_mut.kept = true;
                latest_mut.reason = None;
                let snap = latest_mut.clone();
                self.write_entry(&artifact, Some(&snap)).ok()?;
            }
        }
        Some(self.told(artifact))
    }

    fn restore_now(&mut self, id: &str, n: u64, at: Timestamp) -> Result<Artifact, String> {
        let artifact = self.artifacts.get(id).ok_or_else(|| "There's no such version.".to_owned())?;
        let version = artifact.versions.iter().find(|v| v.n == n).cloned()
            .ok_or_else(|| "There's no such version.".to_owned())?;
        if !self.can_restore(&artifact.header) {
            return Err("It's outside its bot's folder and its project, so it isn't put back from here.".to_owned());
        }
        let target = Path::new(&artifact.path);
        let _job = self.job_restore_lock(target)?;
        let bytes = match self.bytes(id, n) {
            Some(Some(bytes)) => bytes,
            _ => return Err(if version.status == VersionStatus::Deleted {
                "That version is a deletion: there's nothing to put back."
            } else {
                "That version's copy isn't kept, so it can't be put back."
            }.to_owned()),
        };
        if _job.is_some() {
            validate_job_restore(&bytes)?;
        }
        let made = Made {
            by: Who { kind: WhoKind::You, ..Default::default() },
            via: "replaced".into(),
            separate: true,
            keep: true,
            at: Some(at),
            ..Default::default()
        };
        if !self.journal_consistent || self.root.join("restore-intent.json").try_exists().map_err(|e| e.to_string())? {
            return Err("An earlier artifact change is still being kept. Restart Kuvo and try again.".into());
        }
        // Capture the actual current file, not merely the last listed version.
        let before_hash = self.restore_fingerprint(target)?;
        self.change_now(&artifact.path, &made, None);
        if !self.journal_consistent {
            return Err("What's there now couldn't be kept.".into());
        }
        let before = self.artifacts.get_checked(id).map_err(|e| e.to_string())?
            .and_then(|a| a.versions.last().cloned()).ok_or("What's there now couldn't be kept.")?;
        let compatible = match &before_hash {
            Some(hash) => before.kept && before.hash.as_ref() == Some(hash),
            None => before.status == VersionStatus::Deleted,
        };
        if !compatible || self.restore_fingerprint(target)? != before_hash {
            return Err("What's there now can't be kept, so putting this back couldn't be undone.".into());
        }
        if let Some(hash) = &before_hash {
            kuvo_store::files::sync_file_through(&self.copy_path(hash), &self.root).map_err(|e| e.to_string())?;
        }
        let hash = format!("sha256:{}", hex::encode(Sha256::digest(&bytes)));
        if before_hash.as_ref() == Some(&hash) {
            return self.artifacts.get(id).ok_or_else(|| "There's no such version.".into());
        }
        self.keep_copy(&hash, &bytes).map_err(|e| e.to_string())?;
        let intent = RestoreIntent {
            id: id.into(), source: n, before_n: before.n, before_hash,
            hash, size: bytes.len() as u64, at: stamp(at),
        };
        kuvo_store::files::write_atomic_through(
            &self.root.join("restore-intent.json"), &serde_json::to_vec(&intent).map_err(|e| e.to_string())?, &self.root,
        ).map_err(|e| e.to_string())?;
        self.restoring = true;
        let settled = self.finish_restore(intent);
        self.restoring = false;
        settled
    }

    /// Serialize a job-file restore with the bot's canonical transaction.
    fn job_restore_lock(&self, target: &Path) -> Result<Option<kuvo_store::locks::OwnedLock>, String> {
        if target.file_name().is_some_and(|name| name == "job.json")
            && let Some(folder) = target.parent()
            && self.root.parent().is_some_and(|home| folder.parent() == Some(home.join("bots").as_path()))
            && folder.join("bot.json").try_exists().map_err(|error| error.to_string())?
        {
            let lock = kuvo_store::locks::OwnedLock::acquire(
                &folder.join(".bot.lock"), std::time::Duration::from_secs(10)).map_err(|error| error.to_string())?;
            let description: Value = serde_json::from_slice(
                &kuvo_store::files::read(&folder.join("bot.json")).map_err(|error| error.to_string())?
                    .ok_or("The bot isn't here any more.")?).map_err(|error| error.to_string())?;
            if description["jobPending"] == true
                || description.get("offlineJob").is_some_and(|job| description.get("jobProjected") != Some(job))
            {
                return Err("The bot's job is still being kept. Try again in a moment.".into());
            }
            Ok(Some(lock))
        } else { Ok(None) }
    }

    fn restore_fingerprint(&self, target: &Path) -> Result<Option<String>, String> {
        match self.read_file(target, None) {
            ReadOutcome::Missing => Ok(None),
            ReadOutcome::File(read) if read.bytes.is_some() => Ok(Some(read.hash)),
            _ => Err("The file can't be read and kept now.".into()),
        }
    }

    fn resume_restore(&mut self) -> Result<(), String> {
        let file = self.root.join("restore-intent.json");
        if let Some(bytes) = kuvo_store::files::read(&file).map_err(|e| e.to_string())? {
            let intent: RestoreIntent = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            kuvo_store::files::sync_file_through(&file, &self.root).map_err(|e| e.to_string())?;
            let artifact = self.artifacts.get_checked(&intent.id).map_err(|e| e.to_string())?
                .ok_or("The interrupted restore no longer has its artifact.")?;
            let _job = self.job_restore_lock(Path::new(&artifact.path))?;
            self.finish_restore(intent)?;
        }
        Ok(())
    }

    fn finish_restore(&mut self, intent: RestoreIntent) -> Result<Artifact, String> {
        let file = self.root.join("restore-intent.json");
        let artifact = self.artifacts.get_checked(&intent.id).map_err(|e| e.to_string())?
            .ok_or("The interrupted restore no longer has its artifact.")?;
        let expected_n = intent.before_n.checked_add(1).ok_or("Invalid restore version")?;
        if artifact.versions.iter().any(|v| v.n == expected_n
            && v.restored == Some(intent.source) && v.hash.as_deref() == Some(intent.hash.as_str()))
        {
            // The receipt may have been appended just before a failed barrier.
            kuvo_store::files::sync_tree(&self.root.join("log"), &self.root).map_err(|e| e.to_string())?;
            kuvo_store::files::remove_file_synced(&file).map_err(|e| e.to_string())?;
            return Ok(artifact);
        }
        if !self.journal_consistent || !self.can_restore(&artifact.header)
            || ArtifactStore::id_of(&artifact.path) != intent.id
            || artifact.versions.last().map(|v| v.n) != Some(intent.before_n)
        {
            return Err("The interrupted restore no longer matches the artifact.".into());
        }
        let preimage = artifact.versions.last().ok_or("The preimage was lost.")?;
        match &intent.before_hash {
            Some(hash) if valid_copy_hash(hash) && preimage.kept && preimage.hash.as_ref() == Some(hash) =>
                kuvo_store::files::sync_file_through(&self.copy_path(hash), &self.root).map_err(|e| e.to_string())?,
            None if preimage.status == VersionStatus::Deleted => {},
            _ => return Err("The preimage was lost.".into()),
        }
        if !valid_copy_hash(&intent.hash) {
            return Err("Invalid restore hash.".into());
        }
        let bytes = fs::read(self.copy_path(&intent.hash)).map_err(|e| e.to_string())?;
        if bytes.len() as u64 != intent.size || format!("sha256:{}", hex::encode(Sha256::digest(&bytes))) != intent.hash {
            return Err("The saved copy of the interrupted restore can't be read.".into());
        }
        let target = Path::new(&artifact.path);
        if target.file_name().is_some_and(|name| name == "job.json")
            && target.parent().and_then(Path::parent).is_some_and(|parent|
                self.root.parent().is_some_and(|home| parent == home.join("bots")))
        {
            validate_job_restore(&bytes)?;
        }
        let current = self.restore_fingerprint(target)?;
        if current.as_ref() == Some(&intent.hash) {
            let through = target.ancestors().last().ok_or("Invalid restore path")?;
            kuvo_store::files::sync_file_through(target, through).map_err(|e| e.to_string())?;
        } else if current == intent.before_hash {
            write_restore_file(target, &bytes, current.is_none()).map_err(|e| format!("It couldn't be written: {e}"))?;
        } else {
            // An unrelated edit won. Never overwrite it during recovery.
            kuvo_store::files::remove_file_synced(&file).map_err(|e| e.to_string())?;
            return Err("The file changed meanwhile; it wasn't replaced.".into());
        }
        // The restored version and its source receipt are one journal record.
        let at: Timestamp = intent.at.parse().map_err(|e| format!("Invalid restore date: {e}"))?;
        let made = Made {
            by: Who { kind: WhoKind::You, ..Default::default() },
            via: "restore".into(), separate: true, keep: true, at: Some(at), ..Default::default()
        };
        let status = if preimage.status == VersionStatus::Deleted { VersionStatus::Added } else { VersionStatus::Modified };
        let mut artifact = artifact;
        artifact.gone = None;
        let change = PendingVersion {
            status,
            hash: Some(intent.hash), size: intent.size, kept: true, reason: None, patch: None,
            restored: Some(intent.source),
        };
        // add_version emits only after the authoritative journal appends.
        let restored = self.add_version(artifact, change, &made, at, Some(&bytes))
            .ok_or("The restored version couldn't be kept.")?;
        kuvo_store::files::remove_file_synced(&file).map_err(|e| e.to_string())?;
        Ok(restored)
    }

    fn shown_now(&mut self, path: &str, made: &Made) -> Option<Artifact> {
        let mut artifact = self.change_now(path, made, None).or_else(|| self.artifacts.get(&ArtifactStore::id_of(path)))?;
        artifact.shown = Some(stamp(made.at.unwrap_or_else(|| self.now())));
        self.write_entry(&artifact, None).ok()?;
        Some(self.told(artifact))
    }

    fn check_gone_now(&mut self, id: &str) -> Option<Artifact> {
        let mut artifact = self.artifacts.get(id)?;
        if artifact.versions.last().is_some_and(|v| v.status == VersionStatus::Deleted) {
            return Some(artifact);
        }
        let there = match fs::metadata(&artifact.path) {
            Ok(_) => true,
            Err(err) if is_not_found(&err) => false,
            Err(_) => true,
        };
        if there == artifact.gone.is_none() { return Some(artifact); }
        artifact.gone = (!there).then(|| stamp(self.now()));
        self.write_entry(&artifact, None).ok()?;
        Some(self.told(artifact))
    }

    fn add_version(&mut self, mut artifact: Artifact, change: PendingVersion, made: &Made, now: Timestamp, bytes: Option<&[u8]>) -> Option<Artifact> {
        let latest = artifact.versions.last().cloned();
        let replacing = latest.as_ref().filter(|l| change.status != VersionStatus::Deleted && Self::same_turn(l, made, now)).cloned();
        let previous = if replacing.is_some() {
            artifact.versions.len().checked_sub(2).and_then(|i| artifact.versions.get(i)).cloned()
        } else {
            latest.clone()
        };
        let mut via = replacing.as_ref().map_or_else(Vec::new, |r| r.via.clone());
        if !via.contains(&made.via) { via.push(made.via.clone()); }
        let status = if replacing.as_ref().is_some_and(|r| r.status == VersionStatus::Added) && change.status != VersionStatus::Deleted {
            VersionStatus::Added
        } else {
            change.status
        };
        let patch = match (replacing.as_ref().and_then(|r| r.patch.as_deref()), change.patch.as_deref()) {
            (Some(old), Some(new)) => Some(truncate_chars(&format!("{old}\n{}", hunks_of(new)), PATCH_LIMIT)),
            (_, other) => other.map(str::to_owned),
        };
        let lines = if let Some(patch) = &patch {
            let c = from_patch(patch);
            Some(LineDelta { added: c.additions, removed: c.deletions })
        } else if let Some(bytes) = bytes {
            if let Some(prev) = &previous {
                self.lines_delta(&artifact.mime, prev, bytes)
            } else if is_text(&artifact.mime) && bytes.len() <= LINE_LIMIT {
                let d = unified("", &String::from_utf8_lossy(bytes), 3);
                Some(LineDelta { added: d.additions, removed: d.deletions })
            } else {
                None
            }
        } else {
            None
        };
        let handoff = match (&made.group, &previous) {
            (Some(mg), Some(prev))
                if prev.group.as_ref().map(|g| g.id.as_str()) == Some(mg.id.as_str()) =>
            {
                match (&prev.by.bot, &made.by.bot) {
                    (Some(pb), Some(cb)) if pb != cb => Some(Handoff { from: pb.clone() }),
                    _ => None,
                }
            }
            _ => None,
        };
        let version = Version {
            n: replacing.as_ref().map_or_else(|| latest.as_ref().map_or(1, |l| l.n + 1), |r| r.n),
            at: stamp(now),
            by: made.by.clone(),
            turn: made.turn.clone(),
            group: made.group.clone(),
            trigger: made.trigger,
            via,
            status,
            edits: replacing.as_ref().map_or(0, |r| r.edits) + 1,
            lines,
            size: change.size,
            hash: change.hash,
            kept: change.kept,
            reason: change.reason,
            patch,
            restored: change.restored,
            handoff,
            ..Default::default()
        };
        if replacing.is_some() {
            if let Some(slot) = artifact.versions.last_mut() { *slot = version.clone(); }
        } else {
            artifact.versions.push(version.clone());
        }

        artifact.updated = version.at.clone();
        if artifact.kind == Kind::Document && artifact.living != Some(true)
            && artifact.versions.iter().filter(|v| v.trigger == Some(Trigger::Wake)).count() >= 2
        {
            artifact.living = Some(true);
        }
        self.write_entry(&artifact, Some(&version)).ok()?;
        let restoring = matches!(made.via.as_str(), "restore" | "replaced");
        if !restoring
            && let Some(prev) = &previous
            && prev.kept && replacing.is_none() && artifact.pinned.is_none()
            && !kinds_kept_whole(artifact.kind) && self.policy.low_on(0)
        {
            self.clear_version(&artifact.id, prev.n, NoCopy::LowDisk).ok()?;
            artifact = self.artifacts.get(&artifact.id)?;
        }
        if !restoring && made.via != "attachment" && self.copy_bytes > self.budget() {
            self.settle().ok()?;
            let fresh = self.artifacts.get(&artifact.id).unwrap_or(artifact);
            return Some(self.told(fresh));
        }
        Some(self.told(artifact))
    }

    fn lines_delta(&self, mime: &str, previous: &Version, bytes: &[u8]) -> Option<LineDelta> {
        let hash = previous.hash.as_deref().filter(|h| h.starts_with("sha256:"))?;
        if !is_text(mime) || !previous.kept || bytes.len() > LINE_LIMIT || previous.size > LINE_LIMIT as u64 {
            return None;
        }
        let prev_bytes = fs::read(self.copy_path(hash)).ok()?;
        let d = unified(&String::from_utf8_lossy(&prev_bytes), &String::from_utf8_lossy(bytes), 3);
        Some(LineDelta { added: d.additions, removed: d.deletions })
    }

}

struct PendingVersion {
    status: VersionStatus,
    hash: Option<String>,
    size: u64,
    kept: bool,
    reason: Option<NoCopy>,
    patch: Option<String>,
    restored: Option<u64>,
}

impl PendingVersion {
    fn deleted() -> Self {
        Self { status: VersionStatus::Deleted, hash: None, size: 0, kept: false, reason: None, patch: None, restored: None }
    }
}

/// Old job files may omit one field, but a malformed restore cannot become
/// the bot's job or receive a successful artifact receipt.
fn validate_job_restore(bytes: &[u8]) -> Result<(), String> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| "That version isn't a readable bot job.")?;
    if !value.as_object().is_some_and(|fields| ["line", "details"].iter()
        .all(|key| fields.get(*key).is_none_or(Value::is_string)))
    {
        return Err("That version isn't a readable bot job.".into());
    }
    Ok(())
}

fn write_restore_file(target: &Path, bytes: &[u8], missing: bool) -> io::Result<()> {
    let mode = match fs::metadata(target) {
        Ok(meta) => kuvo_os::files::mode(&meta).map(|mode| mode & 0o7777),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let write = |file: &mut File| {
        file.write_all(bytes)?;
        if let Some(mode) = mode {
            kuvo_os::files::set_mode(file, mode)?;
        }
        Ok(())
    };
    if missing { kuvo_store::files::write_generated_new(target, write) }
    else { kuvo_store::files::write_generated(target, write) }
}

fn hunks_of(patch: &str) -> &str { patch.find("@@").map_or(patch, |i| &patch[i..]) }
fn truncate_chars(text: &str, max_chars: usize) -> String { text.chars().take(max_chars).collect() }

fn later(a: &[&str], b: &[&str]) -> i32 {
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(""), b.get(i).copied().unwrap_or(""));
        if x != y { return if x < y { 1 } else { -1 }; }
    }
    0
}

fn make_summary(artifact: Artifact) -> Summary {
    let versions = artifact.versions.iter().filter(|v| v.before != Some(true)).count();
    let latest = artifact.versions.into_iter().last().unwrap();
    Summary { header: artifact.header, versions, latest }
}
