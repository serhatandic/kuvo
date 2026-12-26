//! Repository file history for Undo, with a separate object store and index.
//! An operation on a snapshot never changes the working repository's index,
//! commits or refs. A repository is discovered only when a message needs it.
//!
//! A repository's worktrees share one store (named by its common Git folder), each with an
//! index of its own. Trees are unreachable from Git refs; a separate timestamped root
//! manifest defines the seven-day history. The resident compacts reachable objects in the
//! background. Old stores join the common store and their roots are recovered from conversation
//! notes before the first destructive pass.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ffi::{OsStr, OsString},
    fs,
    io::{self, ErrorKind},
    path::{Component, Path, PathBuf},
    process::{Output, Stdio},
    sync::{Arc, Mutex, Weak},
    time::{Duration, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha1::{Digest, Sha1};
use tokio::{io::AsyncWriteExt, sync::Mutex as AsyncMutex};

const LIMIT: Duration = Duration::from_secs(120);
/// Packing a large store from before (thousands of loose objects) takes a while.
const PACK_LIMIT: Duration = Duration::from_secs(3600);
/// A store's loose objects are packed after this many of its snapshots.
const PACK_EVERY: u64 = 20;
/// Indexes whose tree is remembered; forgotten, one is only written once more.
const MOST_WRITTEN: usize = 256;
/// More packs than this are made one.
const MOST_PACKS: usize = 12;
/// The repository a store serves (absent in a store from before).
const MARK: &str = "kuvo-repository";
/// A store on its way out, renamed first so a removal cut short is finished later.
const GONE: &str = ".gone-";
const ROOTS: &str = "kuvo-snapshot-roots.json";
pub(crate) const RETENTION_MS: u64 = 7 * 24 * 60 * 60 * 1000;
pub(crate) fn cutoff(now: u64) -> u64 {
    now.saturating_sub(RETENTION_MS)
}

/// The newest capture of each distinct tree. A revision also changes on a join
/// or a repeat capture, so an in-flight compaction cannot discard new objects.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Roots {
    version: u8,
    revision: u64,
    #[serde(default)]
    compacted: bool,
    #[serde(default)]
    compacted_at: u64,
    #[serde(default)]
    joined: u64,
    trees: BTreeMap<String, u64>,
    /// Last captured tree for each worktree index, used to rebuild its cache
    /// after compaction without forgetting files that have become ignored.
    #[serde(default)]
    indexes: BTreeMap<String, String>,
}

impl Default for Roots {
    fn default() -> Self {
        Self { version: 1, revision: 0, compacted: false, compacted_at: 0, joined: 0,
            trees: BTreeMap::new(), indexes: BTreeMap::new() }
    }
}

fn read_roots(store: &Path) -> io::Result<Roots> {
    let roots: Roots = match kuvo_store::files::read(&store.join(ROOTS))? {
        Some(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other)?,
        None => Roots::default(),
    };
    if roots.version != 1 {
        return Err(io::Error::new(ErrorKind::InvalidData, "Unknown snapshot history format."));
    }
    Ok(roots)
}

fn write_roots(store: &Path, roots: &Roots) -> io::Result<()> {
    kuvo_store::files::write_atomic(&store.join(ROOTS), &serde_json::to_vec(roots)?)
}

/// After the resident starts, and between looks at every store.
pub(crate) const FIRST_LOOK: Duration = Duration::from_secs(120);
pub(crate) const NEXT_LOOK: Duration = Duration::from_secs(6 * 3600);

#[derive(Clone)]
pub(crate) struct Snapshots {
    root: PathBuf,
    stores: Arc<Mutex<HashMap<PathBuf, Weak<AsyncMutex<()>>>>>,
    /// Snapshots taken per store since its loose objects were last packed.
    taken: Arc<Mutex<HashMap<PathBuf, u64>>>,
    /// The tree each worktree's index was last written as, and that index's stamp.
    written: Arc<Mutex<HashMap<PathBuf, (kuvo_store::files::FileStamp, String)>>>,
    /// Stores being packed now.
    collecting: Arc<Mutex<BTreeSet<PathBuf>>>,
    maintenance: Arc<AsyncMutex<()>>,
    pins: Arc<Mutex<HashMap<PathBuf, usize>>>,
}

pub(crate) struct SnapshotPin {
    store: PathBuf,
    pins: Arc<Mutex<HashMap<PathBuf, usize>>>,
}
impl Drop for SnapshotPin {
    fn drop(&mut self) {
        let mut pins = self.pins.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = pins.get_mut(&self.store) {
            *count -= 1;
            if *count == 0 {
                pins.remove(&self.store);
            }
        }
    }
}

struct Repository {
    top: PathBuf,
    prefix: PathBuf,
    /// The repository's Git folder, shared by its worktrees.
    common: PathBuf,
    store: PathBuf,
    /// This worktree's index in the store.
    index: PathBuf,
    /// The store from before, for this worktree alone.
    earlier: PathBuf,
    exclude: Option<PathBuf>,
}

#[derive(Serialize, Deserialize)]
struct Mark {
    repository: PathBuf,
    /// The disk it's on: gone only while that disk is there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    device: Option<u64>,
}

impl Snapshots {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            stores: Default::default(),
            taken: Default::default(),
            written: Default::default(),
            collecting: Default::default(),
            maintenance: Default::default(),
            pins: Default::default(),
        }
    }

    async fn repository(&self, directory: &Path) -> io::Result<Option<Repository>> {
        let directory = match canonical(directory) {
            Ok(directory) => directory,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        // In a plain chat folder there is no Git process to start at all.
        // (One whose `.git` couldn't be looked at is left to Git to tell.)
        if !marked(&directory).unwrap_or(true) {
            return Ok(None);
        }
        let found = git(
            &directory,
            [
                "rev-parse",
                "--path-format=absolute",
                "--show-toplevel",
                "--git-common-dir",
                "--git-path",
                "info/exclude",
            ],
            None,
            None,
        )
        .await;
        let Ok(found) = found else { return Ok(None) };
        let found = String::from_utf8_lossy(&found.stdout).into_owned();
        let mut lines = found.lines().map(str::trim).filter(|line| !line.is_empty());
        let (Some(top), Some(common)) = (lines.next(), lines.next()) else {
            return Ok(None);
        };
        let top = canonical(Path::new(top))?;
        let common = canonical(Path::new(common))?;
        let prefix = directory
            .strip_prefix(&top)
            .map_err(io::Error::other)?
            .to_owned();
        let store = self.root.join(key(&common));
        Ok(Some(Repository {
            index: store.join("indexes").join(key(&top)),
            earlier: self.root.join(key(&top)),
            store,
            top,
            prefix,
            common,
            exclude: lines.next().map(PathBuf::from),
        }))
    }

    /// Where the paths of `directory`'s trees start.
    pub(crate) async fn top(&self, directory: &Path) -> io::Result<Option<PathBuf>> {
        Ok(self.repository(directory).await?.map(|repo| repo.top))
    }

    async fn lock(&self, store: &Path) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut stores = self.stores.lock().unwrap_or_else(|e| e.into_inner());
            stores.retain(|_, lock| lock.strong_count() != 0);
            if let Some(lock) = stores.get(store).and_then(Weak::upgrade) {
                lock
            } else {
                let lock = Arc::new(AsyncMutex::new(()));
                stores.insert(store.to_owned(), Arc::downgrade(&lock));
                lock
            }
        };
        lock.lock_owned().await
    }

    /// The repository's store, locked, with its worktree's store from before joined to it.
    /// `make`: the store is made if it isn't there yet.
    async fn open(
        &self,
        repo: &Repository,
        make: bool,
    ) -> io::Result<tokio::sync::OwnedMutexGuard<()>> {
        let guard = self.lock(&repo.store).await;
        if make {
            self.create(repo).await?;
        }
        if is_earlier(&repo.earlier) {
            let _earlier = self.lock(&repo.earlier).await;
            self.create(repo).await?;
            let (earlier, store, index) =
                (repo.earlier.clone(), repo.store.clone(), repo.index.clone());
            // Invalidate an optimistic compaction before moving any objects.
            let mut roots = read_roots(&store)?;
            let earlier_roots = read_roots(&earlier)?;
            for (tree, at) in earlier_roots.trees {
                roots
                    .trees
                    .entry(tree)
                    .and_modify(|old| *old = (*old).max(at))
                    .or_insert(at);
            }
            roots.revision += 1;
            roots.compacted = false;
            roots.joined += 1;
            write_roots(&store, &roots)?;
            tokio::task::spawn_blocking(move || join(&earlier, &store, &index))
                .await
                .map_err(io::Error::other)??;
        }
        // Which worktree an index is for, so it goes with it. (A name that isn't text is
        // never noted, and its index stays.)
        let noted = repo.index.with_extension("top");
        if let Some(top) = repo.top.to_str()
            && repo.store.join("HEAD").is_file()
            && !noted.exists()
        {
            fs::create_dir_all(repo.store.join("indexes"))?;
            kuvo_store::files::write_atomic(&noted, top.as_bytes())?;
        }
        Ok(guard)
    }

    async fn create(&self, repo: &Repository) -> io::Result<()> {
        if !repo.store.join("HEAD").is_file() {
            tokio::fs::create_dir_all(&repo.store).await?;
            checked(
                git(
                    &repo.top,
                    [
                        OsStr::new("init"),
                        OsStr::new("--bare"),
                        OsStr::new("-q"),
                        repo.store.as_os_str(),
                    ],
                    None,
                    None,
                )
                .await?,
                "make a place to keep this project's files",
            )?;
            write_roots(
                &repo.store,
                &Roots {
                    compacted: true,
                    ..Roots::default()
                },
            )?;
        }
        if !repo.store.join(MARK).is_file() && repo.common.to_str().is_some() {
            let mark = Mark {
                device: device(&repo.common),
                repository: repo.common.clone(),
            };
            kuvo_store::files::write_atomic(&repo.store.join(MARK), &serde_json::to_vec(&mark)?)?;
        }
        Ok(())
    }

    pub async fn take(&self, directory: &Path) -> io::Result<Option<String>> {
        let Some(repo) = self.repository(directory).await? else {
            return Ok(None);
        };
        let _guard = self.open(&repo, true).await?;
        let mut roots = read_roots(&repo.store)?;
        let index_key = repo.index.file_name().expect("index key").to_string_lossy().into_owned();
        repo.seed_index(&roots).await?;
        checked(
            repo.run(
                [
                    OsStr::new("add"),
                    OsStr::new("-A"),
                    OsStr::new("--"),
                    repo.scope(),
                ],
                None,
            )
            .await?,
            "keep this project's files",
        )?;
        let tree = self.tree_of_index(&repo).await?;
        let ignored = repo
            .run(
                [
                    OsStr::new("ls-files"),
                    OsStr::new("-z"),
                    OsStr::new("-o"),
                    OsStr::new("-i"),
                    OsStr::new("--exclude-standard"),
                    OsStr::new("--directory"),
                    OsStr::new("--"),
                    repo.scope(),
                ],
                None,
            )
            .await?;
        if ignored.status.success() {
            let folder = repo.store.join("kuvo-ignored");
            tokio::fs::create_dir_all(&folder).await?;
            let file = folder.join(&tree);
            let before = tokio::fs::read(&file).await.unwrap_or_default();
            let now = union(&before, &ignored.stdout);
            if now != before {
                kuvo_store::files::write_atomic(&file, &now)?;
            }
        }
        roots.revision += 1;
        roots.indexes.insert(index_key, tree.clone());
        roots.trees.insert(tree.clone(), crate::turn_projection::now());
        write_roots(&repo.store, &roots)?;
        // Pack its loose objects now and then, without holding the snapshot queue.
        let due = {
            let mut taken = self.taken.lock().unwrap_or_else(|e| e.into_inner());
            let count = taken.entry(repo.store.clone()).or_default();
            *count += 1;
            *count % PACK_EVERY == 0
        };
        if due {
            let snapshots = self.clone();
            tokio::spawn(async move {
                if let Err(error) = snapshots.pack(&repo.store).await {
                    eprintln!("Packing a project's kept files: {error}");
                }
            });
        }
        Ok(Some(tree))
    }

    /// Pack a store's loose objects, unless that's under way already. Safe beside a snapshot:
    /// nothing is pruned but loose copies of what a pack holds.
    async fn pack(&self, store: &Path) -> io::Result<()> {
        let Ok(_maintenance) = self.maintenance.try_lock() else {
            return Ok(());
        };
        if !self
            .collecting
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(store.to_owned())
        {
            return Ok(());
        }
        let packed = pack(store).await;
        self.collecting
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(store);
        packed
    }

    /// Look after every store: packed, and gone with their repository. `named`: the folders
    /// conversations name, every one a snapshot is taken in (none if they couldn't be read,
    /// and then no store from before goes).
    pub(crate) async fn look_after(
        &self,
        named: Option<&[PathBuf]>,
        pack_marked: bool,
    ) -> io::Result<()> {
        let entries = match fs::read_dir(&self.root) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            entries => entries?,
        };
        let folders = named.map(|named| self.earlier_folders(named));
        for entry in entries {
            let path = entry?.path();
            if !path.is_dir() {
                continue;
            }
            let leftover = path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(GONE));
            let result = if leftover {
                let path = path.clone();
                tokio::task::spawn_blocking(move || fs::remove_dir_all(path))
                    .await
                    .map_err(io::Error::other)?
            } else if is_earlier(&path) {
                self.look_after_earlier(&path, folders.as_ref().map(|folders| folders.get(&path)))
                    .await
            } else {
                self.look_after_store(&path, pack_marked).await
            };
            if let Err(error) = result {
                eprintln!("Looking after {}: {error}", path.display());
            }
        }
        Ok(())
    }

    /// The folder each store from before was for: a folder a conversation names, or one above
    /// it, in the form the store's name was made from.
    fn earlier_folders(&self, named: &[PathBuf]) -> HashMap<PathBuf, PathBuf> {
        let mut found = HashMap::new();
        let named: BTreeSet<_> = named.iter().collect();
        for folder in named {
            for form in [Some(folder.clone()), canonical_as_far_as_there(folder)]
                .into_iter()
                .flatten()
            {
                for candidate in form.ancestors() {
                    let store = self.root.join(key(candidate));
                    if is_earlier(&store) {
                        found.entry(store).or_insert_with(|| candidate.to_owned());
                    }
                }
            }
        }
        found
    }

    /// A store from before: joined to its repository's while its worktree is there, gone with
    /// its folder or when no conversation names it (`folder` `None`), and packed in place when
    /// that can't be told (`folder` unknown).
    async fn look_after_earlier(
        &self,
        store: &Path,
        folder: Option<Option<&PathBuf>>,
    ) -> io::Result<()> {
        let guard = self.lock(store).await;
        if !store.join("HEAD").is_file() {
            return retire_async(store, guard).await;
        }
        match folder {
            None => {
                drop(guard);
                self.pack(store).await
            }
            Some(None) => retire_async(store, guard).await,
            Some(Some(folder)) if self.gone_here(folder) => retire_async(store, guard).await,
            Some(Some(folder)) if folder.join(".git").symlink_metadata().is_err() => {
                // Still there, but no longer a repository: nothing undoes into it.
                if folder.is_dir() {
                    retire_async(store, guard).await
                } else {
                    drop(guard);
                    self.pack(store).await
                }
            }
            Some(Some(folder)) => {
                drop(guard);
                match self.repository(folder).await? {
                    Some(repo) if repo.earlier == store => self.open(&repo, false).await.map(drop),
                    // (Git couldn't tell now: it's looked at again next time.)
                    _ => self.pack(store).await,
                }
            }
        }
    }

    /// A folder gone, not on a disk taken away: what's left above it is on this computer's
    /// disk, and isn't where disks are put.
    fn gone_here(&self, folder: &Path) -> bool {
        matches!(folder.symlink_metadata(), Err(error) if error.kind() == ErrorKind::NotFound)
            && folder
                .ancestors()
                .skip(1)
                .find(|above| above.exists())
                .is_some_and(|above| device(above) == device(&self.root) && !holds_disks(above))
    }

    async fn look_after_store(&self, store: &Path, pack_marked: bool) -> io::Result<()> {
        let guard = self.lock(store).await;
        let Some(mark) = kuvo_store::files::read(&store.join(MARK))?
            .and_then(|bytes| serde_json::from_slice::<Mark>(&bytes).ok())
        else {
            return Ok(());
        };
        if gone(&mark) {
            if self
                .collecting
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .contains(store)
            {
                return Ok(());
            }
            if self.pinned(store) {
                return Ok(());
            }
            return retire_async(store, guard).await;
        }
        forget_gone_worktrees(&store.join("indexes"))?;
        drop(guard);
        if pack_marked {
            self.pack(store).await
        } else {
            Ok(())
        }
    }

    pub(crate) async fn pin(&self, directory: &Path) -> io::Result<Option<SnapshotPin>> {
        let Some(repo) = self.repository(directory).await? else {
            return Ok(None);
        };
        let _guard = self.lock(&repo.store).await;
        *self
            .pins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(repo.store.clone())
            .or_default() += 1;
        Ok(Some(SnapshotPin {
            store: repo.store,
            pins: self.pins.clone(),
        }))
    }

    fn pinned(&self, store: &Path) -> bool {
        self.pins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(store)
    }

    /// Check a tree without making a replacement store. The old store is still
    /// readable until its normal migration runs.
    pub(crate) async fn available(&self, directory: &Path, tree: &str) -> io::Result<bool> {
        tree_id(tree)?;
        let Some(repo) = self.repository(directory).await? else {
            return Ok(false);
        };
        let _guard = self.open(&repo, false).await?;
        if !repo.store.join("HEAD").is_file() {
            return Ok(false);
        }
        Ok(repo
            .run(["cat-file", "-e", &format!("{tree}^{{tree}}")], None)
            .await?
            .status
            .success())
    }

    /// A page of edit buttons shares one store lookup and one Git subprocess.
    pub(crate) async fn available_trees(
        &self,
        directory: &Path,
        trees: &BTreeSet<String>,
    ) -> io::Result<BTreeSet<String>> {
        if trees.is_empty() {
            return Ok(BTreeSet::new());
        }
        for tree in trees {
            tree_id(tree)?;
        }
        let Some(repo) = self.repository(directory).await? else {
            return Ok(BTreeSet::new());
        };
        let _guard = self.open(&repo, false).await?;
        if !repo.store.join("HEAD").is_file() {
            return Ok(BTreeSet::new());
        }
        let input = trees
            .iter()
            .map(|tree| format!("{tree}^{{tree}}\n"))
            .collect::<String>()
            .into_bytes();
        let output = checked(
            repo.run(
                ["cat-file", "--batch-check=%(objectname) %(objecttype)"],
                Some(input),
            )
            .await?,
            "check the kept file trees",
        )?;
        Ok(trees
            .iter()
            .zip(String::from_utf8_lossy(&output.stdout).lines())
            .filter_map(|(tree, line)| {
                (line.strip_suffix(" tree") == Some(tree.as_str())).then(|| tree.clone())
            })
            .collect())
    }

    /// The tree of what the index holds. `git write-tree` writes the whole index again each time,
    /// changed or not, while `git add` leaves one it didn't change alone: then it's the tree from
    /// before. Under the store's lock.
    async fn tree_of_index(&self, repo: &Repository) -> io::Result<String> {
        let stamp = kuvo_store::files::file_stamp(&repo.index)?;
        let mut written = self.written.lock().unwrap_or_else(|e| e.into_inner()).remove(&repo.index);
        if written.as_ref().is_none_or(|(at, _)| Some(at) != stamp.as_ref()) {
            let tree = checked(repo.run(["write-tree"], None).await?, "keep this project's files")?;
            written = kuvo_store::files::file_stamp(&repo.index)?.map(|stamp| (stamp, text(&tree.stdout)));
        }
        let written = written.ok_or_else(|| io::Error::new(ErrorKind::NotFound, "The project's kept index is gone."))?;
        let tree = written.1.clone();
        let mut all = self.written.lock().unwrap_or_else(|e| e.into_inner());
        if all.len() >= MOST_WRITTEN {
            all.clear();
        }
        all.insert(repo.index.clone(), written);
        Ok(tree)
    }

    /// COMPAT(2027-03-11): The private index is itself a capture of tracked paths. Legacy stores
    /// didn't record their after-trees, and a checkout during Undo changes the
    /// index without another working-tree capture. Keep its actual tree at the
    /// last known capture/restore time to rebuild the cache after compaction.
    /// Goes when supported upgrades, restores and rollbacks no longer need the old records.
    async fn remember_index(&self, repo: &Repository, at: u64, legacy_only: bool) -> io::Result<()> {
        if !repo.index.is_file() { return Ok(()) }
        let key = repo.index.file_name().expect("index key").to_string_lossy().into_owned();
        let mut roots = read_roots(&repo.store)?;
        if legacy_only && (roots.compacted || roots.indexes.contains_key(&key)) { return Ok(()) }
        let tree = text(&checked(repo.run(["write-tree"], None).await?, "keep the project's private index")?.stdout);
        tree_id(&tree)?;
        roots.revision += 1;
        roots.trees.entry(tree.clone()).and_modify(|old| *old = (*old).max(at)).or_insert(at);
        roots.indexes.insert(key, tree);
        write_roots(&repo.store, &roots)
    }

    /// COMPAT(2027-03-11): Collect legacy conversation roots before the first destructive pass. A
    /// store may already have new captures as well as old, unrecorded objects.
    /// Goes when supported upgrades, restores and rollbacks no longer need the old records.
    pub(crate) async fn prune(
        &self,
        legacy: Option<&[(PathBuf, String, u64)]>,
        now: u64,
    ) -> io::Result<()> {
        let mut by_store: HashMap<PathBuf, BTreeMap<String, u64>> = HashMap::new();
        let mut repositories = HashMap::new();
        let mut latest = HashMap::new();
        let mut unresolved = BTreeMap::new();
        for (directory, tree, at) in legacy.unwrap_or_default() {
            if *at < cutoff(now) || tree_id(tree).is_err() {
                continue;
            }
            if !repositories.contains_key(directory) {
                repositories.insert(
                    directory.clone(),
                    self.repository(directory).await.unwrap_or(None),
                );
            }
            let candidates =
                if let Some(repo) = repositories.get(directory).and_then(Option::as_ref) {
                    latest.entry(repo.index.clone())
                        .and_modify(|old: &mut (PathBuf, u64)| {
                            if *at > old.1 { *old = (directory.clone(), *at); }
                        })
                        .or_insert_with(|| (directory.clone(), *at));
                    vec![repo.store.clone()]
                } else {
                    // A linked worktree's common Git directory may be on another
                    // disk. Match otherwise unresolved legacy IDs by object identity
                    // in each not-yet-migrated store; a shared tree is safe either way.
                    unresolved
                        .entry(tree.clone())
                        .and_modify(|old: &mut u64| *old = (*old).max(*at))
                        .or_insert(*at);
                    vec![]
                };
            for store in candidates {
                if store.is_dir() {
                    let roots = by_store.entry(store).or_default();
                    roots
                        .entry(tree.clone())
                        .and_modify(|old| *old = (*old).max(*at))
                        .or_insert(*at);
                }
            }
        }
        // COMPAT(2027-03-11): Seed a legacy worktree's actual index only from a recent
        // conversation's known time, never from a loose object's age.
        // Goes when supported upgrades, restores and rollbacks no longer need the old records.
        for (directory, at) in latest.into_values() {
            if let Some(repo) = repositories.get(&directory).and_then(Option::as_ref) {
                let _guard = self.lock(&repo.store).await;
                if let Err(error) = self.remember_index(repo, at, true).await {
                    eprintln!("Reading a project's earlier index: {error}");
                }
            }
        }
        let entries = match tokio::fs::read_dir(&self.root).await {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            entries => entries?,
        };
        let mut entries = entries;
        while let Some(entry) = entries.next_entry().await? {
            let store = entry.path();
            if entry.file_name().to_string_lossy().starts_with(GONE)
                || !store.join("HEAD").is_file()
            {
                continue;
            }
            let known = by_store.remove(&store).unwrap_or_default();
            let roots = legacy.map(|_| {
                let mut candidates = unresolved.clone();
                for (tree, at) in known {
                    candidates
                        .entry(tree)
                        .and_modify(|old| *old = (*old).max(at))
                        .or_insert(at);
                }
                candidates
            });
            if let Err(error) = self.prune_store(&store, roots, now).await {
                eprintln!("Pruning kept files in {}: {error}", store.display());
            }
            tokio::task::yield_now().await;
        }
        Ok(())
    }

    async fn prune_store(
        &self,
        store: &Path,
        legacy: Option<BTreeMap<String, u64>>,
        now: u64,
    ) -> io::Result<()> {
        // Only one pack or compaction on the computer, including the pack
        // triggered by taking snapshots. Never hold a repository lock while
        // the expensive pack-objects process runs.
        let _maintenance = self.maintenance.lock().await;
        let abandoned = store.to_owned();
        tokio::task::spawn_blocking(move || -> io::Result<()> {
            for entry in fs::read_dir(abandoned)? {
                let entry = entry?;
                if entry.file_name().to_string_lossy().starts_with(".compact-")
                    && entry.file_type()?.is_dir()
                {
                    fs::remove_dir_all(entry.path())?;
                }
            }
            Ok(())
        })
        .await
        .map_err(io::Error::other)??;
        let guard = self.lock(store).await;
        if !store.join("HEAD").is_file() || self.pinned(store) {
            return Ok(());
        }
        let original = read_roots(store)?;
        if !original.compacted && legacy.is_none() {
            return Ok(());
        }
        let legacy = if original.compacted {
            BTreeMap::new()
        } else {
            legacy.unwrap_or_default()
        };
        let mut roots = BTreeMap::new();
        for (tree, at) in original.trees.iter().chain(&legacy) {
            if *at >= cutoff(now) && tree_id(tree).is_ok() {
                roots
                    .entry(tree.clone())
                    .and_modify(|old: &mut u64| *old = (*old).max(*at))
                    .or_insert(*at);
            }
        }
        if roots.is_empty() {
            return retire_async(store, guard).await;
        }
        if original.compacted && roots == original.trees
            && now.saturating_sub(original.compacted_at) < 24 * 60 * 60 * 1000
        {
            drop(guard);
            return pack(store).await;
        }
        drop(guard);

        // The old object directory stays readable until the new pack is
        // complete. Check roots in one git process: missing legacy trees must
        // not prevent every other tree from being collected.
        let input = roots
            .keys()
            .map(|tree| format!("{tree}^{{tree}}\n"))
            .collect::<String>();
        let checked_roots = maintain(
            store,
            ["cat-file", "--batch-check=%(objectname) %(objecttype)"],
            Some(input.into_bytes()),
        )
        .await?;
        let present: BTreeSet<_> = String::from_utf8_lossy(&checked_roots.stdout)
            .lines()
            .filter_map(|line| line.strip_suffix(" tree").map(str::to_owned))
            .collect();
        roots.retain(|tree, _| present.contains(tree));

        let staging = tempfile::Builder::new()
            .prefix(".compact-")
            .tempdir_in(store)?;
        if !roots.is_empty() {
            let input = roots
                .keys()
                .map(|tree| format!("{tree}\n"))
                .collect::<String>();
            maintain(
                store,
                [
                    OsStr::new("-c"),
                    OsStr::new("pack.threads=1"),
                    OsStr::new("-c"),
                    OsStr::new("pack.windowMemory=32m"),
                    OsStr::new("pack-objects"),
                    OsStr::new("--revs"),
                    OsStr::new("--no-reuse-delta"),
                    OsStr::new("-q"),
                    staging.path().join("pack").as_os_str(),
                ],
                Some(input.into_bytes()),
            )
            .await?;
        }
        let _guard = self.lock(store).await;
        if !store.join("HEAD").is_file() || self.pinned(store) {
            return Ok(());
        }
        let current = read_roots(store)?;
        if current.joined != original.joined {
            return Ok(());
        }
        if current.revision != original.revision {
            // Capture can proceed throughout the main rebuild. Only newly
            // captured trees are walked here, excluding everything already
            // in the replacement pack, while the publish lock is held.
            let extra: Vec<_> = current
                .trees
                .iter()
                .filter(|(tree, at)| **at >= cutoff(now) && !roots.contains_key(*tree))
                .map(|(tree, _)| tree.clone())
                .collect();
            if !extra.is_empty() {
                let mut input = extra.join("\n");
                input.push('\n');
                for tree in roots.keys() {
                    input.push_str(&format!("^{tree}\n"));
                }
                let prefix = staging.path().join("pack");
                let args = [
                    OsStr::new("--git-dir"),
                    store.as_os_str(),
                    OsStr::new("-c"),
                    OsStr::new("pack.threads=1"),
                    OsStr::new("-c"),
                    OsStr::new("pack.windowMemory=32m"),
                    OsStr::new("pack-objects"),
                    OsStr::new("--revs"),
                    OsStr::new("-q"),
                    prefix.as_os_str(),
                ];
                // The extra work is bounded even for a suddenly huge capture.
                // On timeout nothing is published or removed.
                checked(
                    git_within(
                        Duration::from_secs(30),
                        true,
                        store,
                        args,
                        None,
                        Some(input.into_bytes()),
                    )
                    .await?,
                    "keep files captured while collecting",
                )
                .map(|_| ())?;
            }
            for (tree, at) in current.trees {
                if at >= cutoff(now) {
                    roots
                        .entry(tree)
                        .and_modify(|old| *old = (*old).max(at))
                        .or_insert(at);
                }
            }
        }
        if roots.is_empty() {
            return retire_async(store, _guard).await;
        }
        // Publish the new pack before removing any old copies. Rename loose
        // buckets out of the way and invalidate index caches (which might name
        // pruned blobs). Deletion of the displaced data is off the async worker.
        let store = store.to_owned();
        let old = staging.path().join("old");
        let mut indexes = current.indexes;
        indexes.retain(|_, tree| roots.contains_key(tree));
        let next = Roots {
            version: current.version,
            revision: current.revision + 1,
            compacted: true,
            compacted_at: now,
            joined: current.joined,
            trees: roots,
            indexes,
        };
        let staging = tokio::task::spawn_blocking(move || -> io::Result<tempfile::TempDir> {
            publish_pack(&store, staging.path(), &old, &next)?;
            Ok(staging)
        })
        .await
        .map_err(io::Error::other)??;
        drop(_guard);
        tokio::task::spawn_blocking(move || staging.close())
            .await
            .map_err(io::Error::other)?
    }

    pub async fn changed(&self, directory: &Path, from: &str, to: &str) -> io::Result<Vec<String>> {
        tree_id(from)?;
        tree_id(to)?;
        if from == to {
            return Ok(vec![]);
        }
        let Some(repo) = self.repository(directory).await? else {
            return Ok(vec![]);
        };
        let _guard = self.open(&repo, false).await?;
        let args: Vec<OsString> = [
            "diff",
            "--raw",
            "-z",
            "--no-renames",
            "--no-ext-diff",
            "--no-abbrev",
            from,
            to,
            "--",
        ]
        .into_iter()
        .map(Into::into)
        .chain([repo.scope().into()])
        .collect();
        let out = checked(repo.run(args, None).await?, "tell which files changed")?;
        let mut fields = fields(&out.stdout);
        let mut paths = Vec::new();
        while let Some(header) = fields.next() {
            let Some(path) = fields.next() else { break };
            let header = String::from_utf8_lossy(header);
            if header
                .split_whitespace()
                .take(2)
                .all(|mode| mode.trim_start_matches(':') != "160000")
            {
                paths.push(String::from_utf8_lossy(path).into_owned());
            }
        }
        Ok(paths)
    }

    pub async fn changes(
        &self,
        directory: &Path,
        from: &str,
        to: &str,
        paths: &[String],
    ) -> io::Result<Vec<Value>> {
        tree_id(from)?;
        tree_id(to)?;
        let Some(repo) = self.repository(directory).await? else {
            return Ok(vec![]);
        };
        let _guard = self.open(&repo, false).await?;
        let mut changes = Vec::new();
        for path in paths
            .iter()
            .take(200)
            .filter(|path| repo.scoped_path(path).is_some())
        {
            let out = repo
                .run(
                    [
                        "-c",
                        "diff.suppressBlankEmpty=false",
                        "diff",
                        "--no-color",
                        "--no-renames",
                        "--no-ext-diff",
                        "--no-textconv",
                        from,
                        to,
                        "--",
                        path,
                    ],
                    None,
                )
                .await?;
            if !out.status.success() {
                continue;
            }
            let patch = String::from_utf8_lossy(&out.stdout);
            let patch = if patch.len() > 50_000 {
                &patch[..patch.floor_char_boundary(50_000)]
            } else {
                &patch
            };
            let status = if patch.lines().any(|line| line.starts_with("new file mode")) {
                "added"
            } else if patch
                .lines()
                .any(|line| line.starts_with("deleted file mode"))
            {
                "deleted"
            } else {
                "modified"
            };
            changes.push(crate::file_change::patch_change(
                &repo.top.join(path).to_string_lossy(),
                patch,
                Some(status),
            ));
        }
        Ok(changes)
    }

    /// Ensure the rollback tree really contains every affected file that is
    /// here now.
    pub(crate) async fn check_edit_paths(
        &self,
        directory: &Path,
        tree: &str,
        paths: &[String],
    ) -> io::Result<()> {
        if self.not_kept(directory, tree, paths, true).await?.is_empty() {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "A file to restore has changed in a way that isn't kept.",
        ))
    }

    /// Those of `paths` that can't be put back from `tree`, the files as they are now, once
    /// they're overwritten: ignored since, say, or another repository in their place.
    pub(crate) async fn unkept(&self, directory: &Path, tree: &str, paths: &[String]) -> io::Result<Vec<String>> {
        self.not_kept(directory, tree, paths, false).await
    }

    /// (`any`: the first is enough.)
    async fn not_kept(&self, directory: &Path, tree: &str, paths: &[String], any: bool) -> io::Result<Vec<String>> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let repo = self
            .repository(directory)
            .await?
            .ok_or(io::ErrorKind::NotFound)?;
        let _guard = self.open(&repo, false).await?;
        let captured = checked(
            repo.run(["ls-tree", "-r", "-z", "--full-tree", tree], None)
                .await?,
            "read the rollback tree",
        )?;
        let captured: BTreeSet<PathBuf> = fields(&captured.stdout)
            .filter_map(|entry| {
                let text = String::from_utf8_lossy(entry);
                text.split_once('\t').map(|(_, path)| PathBuf::from(path))
            })
            .collect();
        let mut selected: BTreeSet<PathBuf> = paths.iter().map(PathBuf::from).collect();
        let mut unkept = Vec::new();
        // (One that stays can be in the way of others.)
        loop {
            let mut found = Vec::new();
            for name in paths.iter().filter(|name| selected.contains(Path::new(name.as_str()))) {
                if !repo.keeps(name, &selected, &captured)? {
                    found.push(name.clone());
                    if any { return Ok(found) }
                }
            }
            if found.is_empty() { return Ok(unkept) }
            for name in &found { selected.remove(Path::new(name)); }
            unkept.extend(found);
        }
    }

    pub async fn restore(
        &self,
        directory: &Path,
        tree: &str,
        paths: &[String],
        since: Option<u64>,
    ) -> io::Result<()> {
        self.restore_inner(directory, tree, paths, since, true)
            .await
    }

    /// The rollback tree was checked against every affected path before the
    /// edit began. Unlike Undo, restoring it must remove any file that the
    /// failed edit created, even if today's ignore rules would hide it.
    pub(crate) async fn restore_edit_rollback(
        &self,
        directory: &Path,
        tree: &str,
        paths: &[String],
    ) -> io::Result<()> {
        self.restore_inner(directory, tree, paths, None, false)
            .await
    }

    async fn restore_inner(
        &self,
        directory: &Path,
        tree: &str,
        paths: &[String],
        since: Option<u64>,
        protect_ignored: bool,
    ) -> io::Result<()> {
        tree_id(tree)?;
        let Some(repo) = self.repository(directory).await? else {
            return Err(io::Error::new(
                ErrorKind::NotFound,
                "The repository is no longer here.",
            ));
        };
        let _guard = self.open(&repo, false).await?;
        repo.seed_index(&read_roots(&repo.store)?).await?;
        let wanted: BTreeSet<_> = paths
            .iter()
            .filter(|path| repo.scoped_path(path).is_some())
            .map(String::as_str)
            .collect();
        let output = checked(
            repo.run(["ls-tree", "-r", "-z", "--full-tree", tree], None)
                .await?,
            "read what the files were",
        )?;
        let mut there = BTreeSet::new();
        let mut nested = BTreeSet::new();
        for field in fields(&output.stdout) {
            let entry = String::from_utf8_lossy(field);
            if let Some((kind, path)) = entry.split_once('\t')
                && let Some(path) = wanted.get(path)
            {
                if kind.starts_with("160000 ") {
                    nested.insert(*path);
                } else {
                    there.insert(*path);
                }
            }
        }
        let rules = |path: &str| Path::new(path).file_name() == Some(OsStr::new(".gitignore"));
        for path in wanted
            .iter()
            .filter(|path| rules(path) && !there.contains(**path) && !nested.contains(**path))
        {
            repo.remove(path)?;
        }
        // A saved ignore file under a replaced link (or plain file) can only be put
        // back after that path is removed. Never restore it through the old link.
        let (rules_now, rules_later): (Vec<_>, Vec<_>) = there
            .iter()
            .copied()
            .filter(|path| rules(path))
            .partition(|path| repo.path(path).is_some());
        repo.checkout(tree, rules_now.into_iter()).await?;
        let mut gone: Vec<_> = wanted
            .iter()
            .copied()
            .filter(|path| {
                !rules(path)
                    && !there.contains(path)
                    && !nested.contains(path)
                    && repo.path(path).is_some()
            })
            .collect();
        if protect_ignored && !gone.is_empty() {
            let input: Vec<_> = gone.iter().map(|path| format!("./{path}")).collect();
            let input = nul(&input);
            let out = repo
                .run_patterns(["check-ignore", "--no-index", "-z", "--stdin"], Some(input))
                .await?;
            if !matches!(out.status.code(), Some(0 | 1)) {
                return Err(io::Error::other(
                    "Kuvo couldn't tell which files the ignore rules left out.",
                ));
            }
            let left: BTreeSet<_> = fields(&out.stdout)
                .map(|path| path.strip_prefix(b"./").unwrap_or(path))
                .collect();
            gone.retain(|path| !left.contains(path.as_bytes()));
        }
        // The same tree may have been taken with different ignored files. The kept
        // union protects either case, and legacy trees use the creation time.
        if protect_ignored
            && tree.bytes().all(|b| b.is_ascii_hexdigit())
            && matches!(tree.len(), 40 | 64)
        {
            match tokio::fs::read(repo.store.join("kuvo-ignored").join(tree)).await {
                Ok(bytes) => {
                    let left: BTreeSet<_> = fields(&bytes).collect();
                    gone.retain(|path| {
                        !left.contains(path.as_bytes())
                            && !Path::new(path).ancestors().skip(1).any(|folder| {
                                left.contains(format!("{}/", folder.to_string_lossy()).as_bytes())
                            })
                    });
                }
                Err(_) => {
                    if let Some(since) = since {
                        gone.retain(|path| {
                            !std::fs::symlink_metadata(repo.top.join(path))
                                .ok()
                                .and_then(|meta| meta.created().ok())
                                .and_then(|born| born.duration_since(UNIX_EPOCH).ok())
                                .is_some_and(|born| (born.as_millis() as u64) < since)
                        });
                    }
                }
            }
        }
        gone.sort_by_key(|path| std::cmp::Reverse(path.len()));
        for path in gone {
            repo.remove(path)?;
        }
        repo.checkout(
            tree,
            rules_later
                .into_iter()
                .chain(there.iter().copied().filter(|path| !rules(path))),
        )
        .await?;
        // The journal's acceptance must not outrun the external checkout:
        // seal restored regular files and the namespace of removed paths and
        // links, without following their targets.
        let restored: Vec<_> = wanted.iter().filter_map(|path| repo.path(path)).collect();
        tokio::task::spawn_blocking(move || -> io::Result<()> {
            for path in restored {
                match std::fs::symlink_metadata(&path) {
                    Ok(meta) if meta.is_file() => kuvo_store::files::seal_file(&path)?,
                    Ok(_) => kuvo_store::files::sync_parent(&path)?,
                    Err(error) if error.kind() == ErrorKind::NotFound => kuvo_store::files::seal_state(&path)?,
                    Err(error) => return Err(error),
                }
            }
            Ok(())
        }).await??;
        // File restoration succeeded. The cache mark is auxiliary and should
        // not turn a successful Undo into an error if the disk fills here.
        if let Err(error) = self.remember_index(&repo, crate::turn_projection::now(), false).await {
            eprintln!("Keeping the private index after Undo: {error}");
        }
        Ok(())
    }
}

impl Repository {
    /// Whether what's at `name` now, to be overwritten with the rest of `selected`, is all
    /// `captured`. A file/directory transition is safe only if all the files underneath the
    /// replaced path are also included.
    fn keeps(&self, name: &str, selected: &BTreeSet<PathBuf>, captured: &BTreeSet<PathBuf>) -> io::Result<bool> {
        let covered = |path: &Path| -> bool {
            path.strip_prefix(&self.top)
                .ok()
                .is_some_and(|relative| selected.contains(relative) && captured.contains(relative))
        };
        let Some(target) = self.scoped_path(name) else { return Ok(false) };
        // Walk root-first. Do not even inspect children through a replaced
        // parent link, or into a nested repository.
        let parents: Vec<_> = target
            .ancestors()
            .skip(1)
            .take_while(|parent| *parent != self.top)
            .collect();
        let mut replaced_parent = false;
        for parent in parents.into_iter().rev() {
            match parent.symlink_metadata() {
                Ok(meta) if !meta.is_dir() => {
                    if !covered(parent) {
                        return Ok(false);
                    }
                    replaced_parent = true;
                    break;
                }
                Ok(_) if parent.join(".git").symlink_metadata().is_ok() => {
                    return Ok(false);
                }
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => break,
                Err(error) => return Err(error),
            }
        }
        if replaced_parent {
            return Ok(true);
        }
        match target.symlink_metadata() {
            Ok(meta) if meta.is_dir() => {
                let mut dirs = vec![target];
                while let Some(dir) = dirs.pop() {
                    if dir.join(".git").symlink_metadata().is_ok() {
                        return Ok(false);
                    }
                    let mut any = false;
                    for entry in fs::read_dir(dir)? {
                        let entry = entry?;
                        any = true;
                        if entry.file_type()?.is_dir() {
                            dirs.push(entry.path());
                        } else if !covered(&entry.path()) {
                            return Ok(false);
                        }
                    }
                    // Empty directories aren't captured by Git.
                    if !any {
                        return Ok(false);
                    }
                }
            }
            Ok(meta)
                if (!meta.is_file() && !meta.file_type().is_symlink()) || !covered(&target) =>
            {
                return Ok(false);
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        Ok(true)
    }

    async fn seed_index(&self, roots: &Roots) -> io::Result<()> {
        let key = self.index.file_name().expect("index key").to_string_lossy();
        if !self.index.is_file()
            && let Some(tree) = roots.indexes.get(key.as_ref())
            && tree_id(tree).is_ok()
            && self.run(["cat-file", "-e", &format!("{tree}^{{tree}}")], None).await?.status.success()
        {
            checked(self.run(["read-tree", tree], None).await?, "reopen the project's kept files")?;
        }
        Ok(())
    }

    fn scope(&self) -> &OsStr {
        if self.prefix.as_os_str().is_empty() {
            OsStr::new(".")
        } else {
            self.prefix.as_os_str()
        }
    }

    async fn run(
        &self,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        input: Option<Vec<u8>>,
    ) -> io::Result<Output> {
        git(&self.top, args, Some((self, false)), input).await
    }

    async fn run_patterns(
        &self,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        input: Option<Vec<u8>>,
    ) -> io::Result<Output> {
        git(&self.top, args, Some((self, true)), input).await
    }

    /// A path named by a saved tree must remain inside the conversation's repository scope.
    fn scoped_path(&self, path: &str) -> Option<PathBuf> {
        let path = Path::new(path);
        if !path.starts_with(&self.prefix)
            || !path.components().all(|part| matches!(part, Component::Normal(name) if !name.eq_ignore_ascii_case(".git")))
        {
            return None;
        }
        let target = self.top.join(path);
        (target != self.top).then_some(target)
    }

    /// Before physically changing a path, never traverse a link, a plain file or a nested
    /// repository. A replaced parent may be removed first and then checked again.
    fn path(&self, path: &str) -> Option<PathBuf> {
        let target = self.scoped_path(path)?;
        for parent in target
            .ancestors()
            .skip(1)
            .take_while(|parent| *parent != self.top)
        {
            if std::fs::symlink_metadata(parent).is_ok_and(|meta| !meta.is_dir())
                || parent.join(".git").symlink_metadata().is_ok()
            {
                return None;
            }
        }
        Some(target)
    }

    fn remove(&self, path: &str) -> io::Result<()> {
        let Some(target) = self.path(path) else {
            return Ok(());
        };
        match std::fs::symlink_metadata(&target) {
            Ok(meta) if meta.is_dir() => {
                // A directory containing another repository or other unrelated
                // files is not part of the individual file change.
                if target.join(".git").symlink_metadata().is_ok() {
                    return Ok(());
                }
                std::fs::remove_dir(&target)?;
            }
            Ok(_) => std::fs::remove_file(&target)?,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
        }
        for parent in target
            .ancestors()
            .skip(1)
            .take_while(|parent| *parent != self.top)
        {
            if std::fs::remove_dir(parent).is_err() {
                break;
            }
        }
        Ok(())
    }

    async fn checkout<'a>(
        &self,
        tree: &str,
        paths: impl Iterator<Item = &'a str>,
    ) -> io::Result<()> {
        let mut kept = Vec::new();
        for path in paths {
            let Some(target) = self.path(path) else {
                continue;
            };
            if target.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
                if target.join(".git").symlink_metadata().is_ok() {
                    continue;
                }
                std::fs::remove_dir(&target)?;
            }
            kept.push(path);
        }
        if !kept.is_empty() {
            checked(
                self.run(
                    [
                        "checkout",
                        tree,
                        "--pathspec-from-file=-",
                        "--pathspec-file-nul",
                    ],
                    Some(nul(&kept)),
                )
                .await?,
                "put the files back",
            )?;
        }
        Ok(())
    }
}

async fn git(
    directory: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    snapshot: Option<(&Repository, bool)>,
    input: Option<Vec<u8>>,
) -> io::Result<Output> {
    git_within(LIMIT, false, directory, args, snapshot, input).await
}

/// Git on a store alone, for packing it.
async fn maintain(
    store: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    input: Option<Vec<u8>>,
) -> io::Result<Output> {
    let mut all: Vec<OsString> = vec![
        "--git-dir".into(),
        store.into(),
        "-c".into(),
        "gc.auto=0".into(),
        "-c".into(),
        "pack.threads=1".into(),
        "-c".into(),
        "pack.windowMemory=32m".into(),
    ];
    all.extend(args.into_iter().map(|arg| arg.as_ref().to_owned()));
    kuvo_os::process::wait_for_background_memory().await;
    checked(
        git_within(PACK_LIMIT, true, store, all, None, input).await?,
        "keep this project's files small",
    )
}

async fn git_within(
    limit: Duration,
    background: bool,
    directory: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    snapshot: Option<(&Repository, bool)>,
    input: Option<Vec<u8>>,
) -> io::Result<Output> {
    let mut command = if background {
        kuvo_os::process::background_command(kuvo_os::git::program())
    } else {
        tokio::process::Command::new(kuvo_os::git::program())
    };
    // Inherited Git paths (a hook or another git command's environment) don't
    // identify the snapshot repository.
    for (key, _) in std::env::vars_os().filter(|(key, _)| key.to_string_lossy().starts_with("GIT_"))
    {
        command.env_remove(key);
    }
    command
        .current_dir(directory)
        .kill_on_drop(true)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_LITERAL_PATHSPECS", "1")
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some((repo, patterns)) = snapshot {
        command
            .arg("--git-dir")
            .arg(&repo.store)
            .arg("--work-tree")
            .arg(&repo.top)
            .args([
                "-c",
                "core.autocrlf=false",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.quotepath=false",
                "-c",
                "core.symlinks=true",
                "-c",
                "core.longpaths=true",
                "-c",
                "gc.auto=0",
                "-c",
                "gc.pruneExpire=never",
                "-c",
                "gc.worktreePruneExpire=never",
            ])
            .env("GIT_INDEX_FILE", &repo.index)
            .env("GIT_LITERAL_PATHSPECS", if patterns { "0" } else { "1" });
        if let Some(exclude) = &repo.exclude {
            let mut setting = OsString::from("core.excludesFile=");
            setting.push(exclude);
            command.arg("-c").arg(setting);
        }
    }
    let mut child = command.args(args).spawn()?;
    let stdin = child.stdin.take();
    let write = async move {
        if let Some(input) = input
            && let Some(mut stdin) = stdin
        {
            stdin.write_all(&input).await?;
        }
        Ok::<_, io::Error>(())
    };
    tokio::time::timeout(limit, async {
        let (_, output) = tokio::try_join!(write, child.wait_with_output())?;
        Ok(output)
    })
    .await
    .map_err(|_| io::Error::new(ErrorKind::TimedOut, "Git took too long."))?
}

/// A store's name: the folder it's for.
fn key(folder: &Path) -> String {
    hex::encode(Sha1::digest(folder.to_string_lossy().as_bytes()))[..20].to_owned()
}

/// A store from before (one worktree's), or what's left of one.
fn is_earlier(store: &Path) -> bool {
    store.is_dir() && !store.join(MARK).exists()
}

/// Two ignored-file lists in one.
fn union(one: &[u8], other: &[u8]) -> Vec<u8> {
    let paths: BTreeSet<_> = fields(one).chain(fields(other)).collect();
    let mut kept = paths.into_iter().collect::<Vec<_>>().join(&0);
    kept.push(0);
    kept
}

/// Join a worktree's store from before to its repository's: its objects, its index and its
/// ignored files moved over, then it goes. Each step is a rename, so a join cut short is
/// finished by the next.
fn join(earlier: &Path, store: &Path, index: &Path) -> io::Result<()> {
    let objects = earlier.join("objects");
    if let Ok(entries) = fs::read_dir(&objects) {
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            if name.len() == 2 && entry.file_type()?.is_dir() {
                move_all(&entry.path(), &store.join("objects").join(&name), |_| true)?;
            }
        }
    }
    // A pack's index last: Git reads a pack only once its index is there.
    let packs = (objects.join("pack"), store.join("objects/pack"));
    let pack_file = |name: &OsStr| name.to_string_lossy().starts_with("pack-");
    move_all(&packs.0, &packs.1, |name| {
        pack_file(name) && Path::new(name).extension() != Some(OsStr::new("idx"))
    })?;
    move_all(&packs.0, &packs.1, pack_file)?;
    if earlier.join("index").is_file() && !index.exists() {
        fs::create_dir_all(store.join("indexes"))?;
        fs::rename(earlier.join("index"), index)?;
    }
    let ignored = store.join("kuvo-ignored");
    if let Ok(entries) = fs::read_dir(earlier.join("kuvo-ignored")) {
        fs::create_dir_all(&ignored)?;
        for entry in entries {
            let entry = entry?;
            let target = ignored.join(entry.file_name());
            match kuvo_store::files::read(&target)? {
                Some(there) => {
                    let joined = union(&there, &fs::read(entry.path())?);
                    kuvo_store::files::write_atomic(&target, &joined)?;
                    fs::remove_file(entry.path())?;
                }
                None => fs::rename(entry.path(), target)?,
            }
        }
    }
    retire(earlier)
}

/// Move a folder's files named so, keeping what's there already (named by their content).
fn move_all(from: &Path, to: &Path, wanted: impl Fn(&OsStr) -> bool) -> io::Result<()> {
    let entries = match fs::read_dir(from) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    fs::create_dir_all(to)?;
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if !wanted(&name) || !entry.file_type()?.is_file() {
            continue;
        }
        let target = to.join(&name);
        if target.exists() {
            fs::remove_file(entry.path())?;
        } else {
            fs::rename(entry.path(), target)?;
        }
    }
    Ok(())
}

/// A store removed: renamed out of the way first, so a removal cut short is finished later.
fn retire(store: &Path) -> io::Result<()> {
    fs::remove_dir_all(rename_retired(store)?)
}

fn rename_retired(store: &Path) -> io::Result<PathBuf> {
    let name = store.file_name().unwrap_or_default().to_string_lossy();
    let mut away = store.with_file_name(format!("{GONE}{name}"));
    if away.exists() {
        away = store.with_file_name(format!("{GONE}{name}-{}", uuid::Uuid::new_v4()));
    }
    fs::rename(store, &away)?;
    Ok(away)
}

/// The new pack is complete and indexed before any previous object is moved.
fn publish_pack(store: &Path, staging: &Path, old: &Path, roots: &Roots) -> io::Result<()> {
    fs::create_dir_all(old)?;
    let packs = store.join("objects/pack");
    fs::create_dir_all(&packs)?;
    let mut kept = BTreeSet::new();
    for entry in fs::read_dir(staging)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            kept.insert(entry.file_name());
        }
    }
    if !kept
        .iter()
        .any(|name| Path::new(name).extension() == Some(OsStr::new("pack")))
        || kept.iter().any(|name| {
            let path = Path::new(name);
            match path.extension().and_then(OsStr::to_str) {
                Some("pack") => !kept.contains(path.with_extension("idx").as_os_str()),
                Some("idx") => !kept.contains(path.with_extension("pack").as_os_str()),
                _ => false,
            }
        })
    {
        return Err(io::Error::other("The new snapshot pack is incomplete."));
    }
    // Publish the index last, as in legacy migration.
    for extension in ["pack", "rev", "idx"] {
        for name in &kept {
            if Path::new(name).extension() == Some(OsStr::new(extension)) {
                let target = packs.join(name);
                if !target.exists() {
                    fs::rename(staging.join(name), target)?;
                }
            }
        }
    }
    // A crash here leaves duplicate objects, never a missing kept tree.
    let indexes = store.join("indexes");
    if indexes.exists() {
        fs::rename(indexes, old.join("indexes"))?;
    }
    remove_if_there(&store.join("index"))?;
    for entry in fs::read_dir(&packs)? {
        let entry = entry?;
        if !kept.contains(&entry.file_name()) {
            fs::rename(entry.path(), old.join(entry.file_name()))?;
        }
    }
    for entry in fs::read_dir(store.join("objects"))? {
        let entry = entry?;
        if entry.file_name().len() == 2 && entry.file_type()?.is_dir() {
            fs::rename(entry.path(), old.join(entry.file_name()))?;
        }
    }
    let ignored = store.join("kuvo-ignored");
    if ignored.exists() {
        let gone = old.join("ignored");
        fs::create_dir_all(&gone)?;
        for entry in fs::read_dir(ignored)? {
            let entry = entry?;
            if !roots
                .trees
                .contains_key(&entry.file_name().to_string_lossy().into_owned())
            {
                fs::rename(entry.path(), gone.join(entry.file_name()))?;
            }
        }
    }
    write_roots(store, roots)?;
    Ok(())
}

async fn retire_async(store: &Path, guard: tokio::sync::OwnedMutexGuard<()>) -> io::Result<()> {
    let away = rename_retired(store)?;
    drop(guard);
    tokio::task::spawn_blocking(move || fs::remove_dir_all(away))
        .await
        .map_err(io::Error::other)?
}

/// Pack a store's loose objects (none of which anything Git knows of reaches), and its packs
/// into one when they pile up. Its `gc.log`, and temporary packs a pack cut short left, go.
async fn pack(store: &Path) -> io::Result<()> {
    remove_if_there(&store.join("gc.log"))?;
    let packs = store.join("objects/pack");
    fs::create_dir_all(&packs)?;
    let mut count = 0;
    for entry in fs::read_dir(&packs)? {
        let name = entry?.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("tmp_") {
            remove_if_there(&packs.join(&*name))?;
        } else if name.ends_with(".pack") {
            count += 1;
        }
    }
    let loose = loose_objects(&store.join("objects"))?;
    if !loose.is_empty() {
        let mut names = loose.join("\n");
        names.push('\n');
        maintain(
            store,
            [OsStr::new("pack-objects"), OsStr::new("-q"), packs.join("pack").as_os_str()],
            Some(names.into_bytes()),
        )
        .await?;
        maintain(store, ["prune-packed", "-q"], None).await?;
        count += 1;
    }
    if count > MOST_PACKS {
        maintain(
            store,
            ["-c", "repack.writeBitmaps=false", "repack", "-a", "-d", "-q", "--keep-unreachable"],
            None,
        )
        .await?;
    }
    Ok(())
}

fn loose_objects(objects: &Path) -> io::Result<Vec<String>> {
    let hex = |name: &str| name.bytes().all(|b| b.is_ascii_hexdigit());
    let mut ids = Vec::new();
    let entries = match fs::read_dir(objects) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(ids),
        entries => entries?,
    };
    for folder in entries {
        let folder = folder?;
        let Some(start) = folder.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if start.len() != 2 || !hex(&start) || !folder.file_type()?.is_dir() {
            continue;
        }
        for object in fs::read_dir(folder.path())? {
            let rest = object?.file_name();
            if let Some(rest) = rest.to_str()
                && matches!(rest.len(), 38 | 62)
                && hex(rest)
            {
                ids.push(format!("{start}{rest}"));
            }
        }
    }
    Ok(ids)
}

/// Worktrees' indexes whose worktree is gone.
fn forget_gone_worktrees(indexes: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(indexes) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension() != Some(OsStr::new("top")) {
            continue;
        }
        let top = PathBuf::from(fs::read_to_string(&path)?);
        if matches!(top.symlink_metadata(), Err(error) if error.kind() == ErrorKind::NotFound) {
            remove_if_there(&path.with_extension(""))?;
            remove_if_there(&path)?;
        }
    }
    Ok(())
}

/// Where disks that come and go are put: a folder gone from there may be on one taken away.
fn holds_disks(folder: &Path) -> bool {
    let places: &[&str] = if cfg!(target_os = "macos") {
        &["/Volumes"]
    } else if cfg!(unix) {
        &["/media", "/mnt", "/run/media"]
    } else {
        &[]
    };
    places.iter().any(|place| folder.starts_with(place))
}

/// A folder in its canonical form as far as it's still there, the rest as named.
fn canonical_as_far_as_there(folder: &Path) -> Option<PathBuf> {
    let there = folder.ancestors().find(|above| above.exists())?;
    let rest = folder.strip_prefix(there).ok()?;
    Some(canonical(there).ok()?.join(rest))
}

/// The repository is gone while the disk it was on is there (a disk taken away keeps it).
fn gone(mark: &Mark) -> bool {
    match mark.repository.symlink_metadata() {
        Err(error) if error.kind() == ErrorKind::NotFound => mark
            .repository
            .ancestors()
            .skip(1)
            .find(|folder| folder.exists())
            .is_some_and(|folder| device(folder) == mark.device),
        _ => false,
    }
}

#[cfg(unix)]
fn device(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(path).ok().map(|meta| meta.dev())
}

#[cfg(not(unix))]
fn device(_: &Path) -> Option<u64> {
    None
}

fn remove_if_there(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

fn checked(out: Output, what: &str) -> io::Result<Output> {
    if out.status.success() {
        Ok(out)
    } else {
        Err(io::Error::other(format!(
            "Kuvo couldn't {what}: {}",
            String::from_utf8_lossy(&out.stderr)
                .lines()
                .last()
                .unwrap_or("git failed")
        )))
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}
fn fields(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes
        .split(|&byte| byte == 0)
        .filter(|field| !field.is_empty())
}
fn nul<T: AsRef<str>>(paths: &[T]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for path in paths {
        bytes.extend_from_slice(path.as_ref().as_bytes());
        bytes.push(0);
    }
    bytes
}

pub(crate) fn canonical(path: &Path) -> io::Result<PathBuf> {
    let path = std::fs::canonicalize(path)?;
    Ok(kuvo_os::platform::windows_conventional_path(&path).unwrap_or(path))
}

/// A Git repository may hold this (canonical) folder: it or a folder above has a `.git`
/// (normal repositories and linked worktrees both have one). Only a `.git` that isn't there
/// counts as none; one that couldn't be looked at (a network drive's error) is an error.
fn marked(directory: &Path) -> io::Result<bool> {
    for folder in directory.ancestors() {
        match folder.join(".git").symlink_metadata() {
            Ok(_) => return Ok(true),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}

/// The folder is here and no Git repository holds it, so no history of its files is kept
/// (a bot's own folder, a chat's). One that's gone, a broken repository, or one whose `.git`
/// couldn't be looked at isn't such a folder: files may be kept for it.
pub(crate) fn outside_repository(directory: &Path) -> io::Result<bool> {
    Ok(!marked(&canonical(directory)?)?)
}

fn tree_id(id: &str) -> io::Result<()> {
    if matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(io::Error::new(
            ErrorKind::InvalidData,
            "The saved repository snapshot is unreadable.",
        ))
    }
}

#[cfg(test)]
impl Snapshots {
    /// Another snapshot of `directory`'s repository under way, until the guard goes.
    pub(crate) async fn hold(&self, directory: &Path) -> tokio::sync::OwnedMutexGuard<()> {
        let repo = self
            .repository(directory)
            .await
            .unwrap()
            .expect("a repository");
        self.lock(&repo.store).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(directory: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=Kuvo", "-c", "user.email=kuvo@example.invalid"])
            .args(args)
            .current_dir(directory)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        text(&out.stdout)
    }

    /// A repository with one commit, at `folder`.
    fn repository(folder: &Path) -> PathBuf {
        fs::create_dir_all(folder).unwrap();
        run(folder, &["init", "-q"]);
        fs::write(folder.join("a.txt"), "first\n").unwrap();
        run(folder, &["add", "a.txt"]);
        run(folder, &["commit", "-q", "-m", "first"]);
        canonical(folder).unwrap()
    }

    fn stores(root: &Path) -> Vec<PathBuf> {
        let mut stores: Vec<_> = fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        stores.sort();
        stores
    }

    async fn undo_once(snapshots: &Snapshots, folder: &Path) {
        fs::write(folder.join("a.txt"), "before\n").unwrap();
        let before = snapshots.take(folder).await.unwrap().unwrap();
        fs::write(folder.join("a.txt"), "after\n").unwrap();
        let after = snapshots.take(folder).await.unwrap().unwrap();
        assert_eq!(snapshots.changed(folder, &before, &after).await.unwrap(), ["a.txt"]);
        let shown = snapshots
            .changes(folder, &before, &after, &["a.txt".into()])
            .await
            .unwrap();
        assert_eq!(shown.len(), 1);
        snapshots
            .restore(folder, &before, &["a.txt".into()], None)
            .await
            .unwrap();
        assert_eq!(fs::read_to_string(folder.join("a.txt")).unwrap(), "before\n");
    }

    /// What the stores from before did: one per worktree, its index inside.
    fn take_as_before(root: &Path, top: &Path) -> (PathBuf, String) {
        let store = root.join(key(top));
        fs::create_dir_all(&store).unwrap();
        run(top, &["init", "--bare", "-q", store.to_str().unwrap()]);
        let dir = format!("--git-dir={}", store.display());
        let tree = format!("--work-tree={}", top.display());
        run(top, &[&dir, &tree, "add", "-A", "--", "."]);
        let id = run(top, &[&dir, &tree, "write-tree"]);
        fs::create_dir_all(store.join("kuvo-ignored")).unwrap();
        fs::write(store.join("kuvo-ignored").join(&id), b"build/\0").unwrap();
        (store, id)
    }

    #[tokio::test]
    async fn a_snapshot_of_unchanged_files_writes_no_index() {
        let scratch = tempfile::tempdir().unwrap();
        let top = repository(&scratch.path().join("project"));
        fs::write(top.join(".gitignore"), "ignored\n").unwrap();
        fs::write(top.join("ignored"), "x").unwrap();
        let snapshots = Snapshots::new(scratch.path().join("snapshots"));
        let repo = snapshots.repository(&top).await.unwrap().unwrap();
        let first = snapshots.take(&top).await.unwrap().unwrap();
        let stamps = || {
            let of = |path: &Path| kuvo_store::files::file_stamp(path).unwrap().unwrap();
            (of(&repo.index), of(&repo.store.join("kuvo-ignored").join(&first)))
        };
        // (Git writes the index once more while a file is as new as the index itself.)
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert_eq!(snapshots.take(&top).await.unwrap().unwrap(), first);
        let before = stamps();
        for _ in 0..3 {
            assert_eq!(snapshots.take(&top).await.unwrap().unwrap(), first);
        }
        assert!(before == stamps(), "nothing changed, so nothing is written");

        fs::write(top.join("a.txt"), "second\n").unwrap();
        let second = snapshots.take(&top).await.unwrap().unwrap();
        assert_ne!(second, first);
        assert_eq!(snapshots.changed(&top, &first, &second).await.unwrap(), ["a.txt"]);
        // An index that went (a compaction) or that another run wrote is read again.
        fs::remove_file(&repo.index).unwrap();
        assert_eq!(snapshots.take(&top).await.unwrap().unwrap(), second);
        undo_once(&snapshots, &top).await;
    }

    #[tokio::test]
    async fn expired_snapshots_shrink_the_store_and_recent_files_still_undo() {
        fn size(folder: &Path) -> u64 {
            fs::read_dir(folder)
                .unwrap()
                .map(|entry| {
                    let entry = entry.unwrap();
                    if entry.file_type().unwrap().is_dir() {
                        size(&entry.path())
                    } else {
                        entry.metadata().unwrap().len()
                    }
                })
                .sum()
        }
        let scratch = tempfile::tempdir().unwrap();
        let top = repository(&scratch.path().join("project"));
        let root = scratch.path().join("snapshots");
        let snapshots = Snapshots::new(root.clone());
        // Distinct incompressible-ish data makes reclaimed object size visible.
        let old_bytes: Vec<u8> = (0u32..32768)
            .flat_map(|n| Sha1::digest(n.to_le_bytes()).to_vec())
            .collect();
        fs::write(top.join("large"), old_bytes).unwrap();
        let old = snapshots.take(&top).await.unwrap().unwrap();
        fs::remove_file(top.join("large")).unwrap();
        fs::write(
            top.join("a.txt"),
            "recent
",
        )
        .unwrap();
        let recent = snapshots.take(&top).await.unwrap().unwrap();
        let store = stores(&root).pop().unwrap();
        let now = crate::turn_projection::now();
        let mut roots = read_roots(&store).unwrap();
        roots.trees.insert(old.clone(), now - RETENTION_MS - 1);
        write_roots(&store, &roots).unwrap();
        let before = size(&store);
        snapshots.prune(Some(&[]), now).await.unwrap();
        assert!(size(&store) < before / 2);
        assert!(!snapshots.available(&top, &old).await.unwrap());
        assert!(snapshots.available(&top, &recent).await.unwrap());
        fs::write(
            top.join("a.txt"),
            "changed
",
        )
        .unwrap();
        snapshots
            .restore(&top, &recent, &["a.txt".into()], None)
            .await
            .unwrap();
        assert_eq!(
            fs::read_to_string(top.join("a.txt")).unwrap(),
            "recent
"
        );
        // Undo refreshes the private index. Expire even the newest tree it kept.
        let latest = *read_roots(&store).unwrap().trees.values().max().unwrap();
        snapshots
            .prune(Some(&[]), latest + RETENTION_MS + 1)
            .await
            .unwrap();
        assert!(!store.exists());
        assert!(!snapshots.available(&top, &recent).await.unwrap());
        assert!(snapshots.take(&top).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn old_untracked_trees_are_collected_after_importing_recent_conversation_roots() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("home");
        let top = repository(&scratch.path().join("project"));
        let root = home.join("agents/snapshots");
        fs::write(top.join("a.txt"), "old\n").unwrap();
        let (_, old) = take_as_before(&root, &top);
        fs::write(top.join("a.txt"), "recent\n").unwrap();
        let (_, recent) = take_as_before(&root, &top);
        record(&home, "ses_legacy", &top);
        let now = crate::turn_projection::now();
        fs::write(home.join("agents/sessions/ses_legacy/agent.json"), serde_json::json!({
            "snapshots": {
                "msg_old": {"before": old, "at": now - RETENTION_MS - 1000, "files": ["a.txt"]},
                "msg_recent": {"before": recent, "at": now, "files": ["a.txt"]}
            }
        }).to_string()).unwrap();
        conversations(&home).look_after_snapshots().await.unwrap();
        let snapshots = Snapshots::new(root);
        fs::write(top.join("a.txt"), "changed\n").unwrap();
        assert!(snapshots.restore(&top, &old, &["a.txt".into()], None).await.is_err());
        snapshots.restore(&top, &recent, &["a.txt".into()], None).await.unwrap();
        assert_eq!(fs::read_to_string(top.join("a.txt")).unwrap(), "recent\n");
    }

    #[tokio::test]
    async fn already_migrated_stores_expire_even_if_an_unrelated_record_is_unreadable() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("home");
        let top = repository(&scratch.path().join("project"));
        let root = home.join("agents/snapshots");
        let snapshots = Snapshots::new(root.clone());
        let tree = snapshots.take(&top).await.unwrap().unwrap();
        let store = stores(&root).pop().unwrap();
        let mut ledger = read_roots(&store).unwrap();
        ledger.trees.insert(tree, crate::turn_projection::now() - RETENTION_MS - 1000);
        write_roots(&store, &ledger).unwrap();
        let broken = home.join("agents/sessions/ses_unreadable");
        fs::create_dir_all(&broken).unwrap();
        fs::write(broken.join("session.json"), "not json").unwrap();
        conversations(&home).look_after_snapshots().await.unwrap();
        assert!(!store.exists());
    }

    #[tokio::test]
    async fn compaction_between_captures_keeps_tracking_files_that_have_become_ignored() {
        let scratch = tempfile::tempdir().unwrap();
        let top = repository(&scratch.path().join("project"));
        let root = scratch.path().join("snapshots");
        let snapshots = Snapshots::new(root.clone());
        fs::write(top.join("tracked.txt"), "old\n").unwrap();
        let old = snapshots.take(&top).await.unwrap().unwrap();
        fs::write(top.join("tracked.txt"), "recent\n").unwrap();
        let before = snapshots.take(&top).await.unwrap().unwrap();
        let store = stores(&root).pop().unwrap();
        let now = crate::turn_projection::now();
        let mut roots = read_roots(&store).unwrap();
        roots.trees.insert(old, now - RETENTION_MS - 1000);
        write_roots(&store, &roots).unwrap();
        fs::write(top.join(".gitignore"), "tracked.txt\n").unwrap();
        snapshots.prune(Some(&[]), now).await.unwrap();
        let after = snapshots.take(&top).await.unwrap().unwrap();
        assert_eq!(snapshots.changed(&top, &before, &after).await.unwrap(), [".gitignore"]);
    }

    #[tokio::test]
    async fn first_compaction_keeps_the_legacy_after_index_that_isnt_a_conversation_root() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("home");
        let top = repository(&scratch.path().join("project"));
        let root = home.join("agents/snapshots");
        let (_, before) = take_as_before(&root, &top);
        fs::write(top.join("tracked.txt"), "made\n").unwrap();
        let (_, after) = take_as_before(&root, &top);
        record(&home, "ses_legacy", &top);
        fs::write(home.join("agents/sessions/ses_legacy/agent.json"), serde_json::json!({
            "snapshots": {"msg_recent": {"before": before, "at": crate::turn_projection::now(), "files": ["tracked.txt"]}}
        }).to_string()).unwrap();
        fs::write(top.join(".gitignore"), "tracked.txt\n").unwrap();
        conversations(&home).look_after_snapshots().await.unwrap();
        let snapshots = Snapshots::new(root);
        let next = snapshots.take(&top).await.unwrap().unwrap();
        assert_eq!(snapshots.changed(&top, &after, &next).await.unwrap(), [".gitignore"]);
    }

    // #5136: every worktree had a whole store of its own.
    #[tokio::test]
    async fn worktrees_of_one_repository_share_one_store_and_both_undo() {
        let scratch = tempfile::tempdir().unwrap();
        let main = repository(&scratch.path().join("main"));
        run(&main, &["worktree", "add", "-q", "../second"]);
        let second = canonical(&scratch.path().join("second")).unwrap();
        let root = scratch.path().join("snapshots");
        let snapshots = Snapshots::new(root.clone());
        undo_once(&snapshots, &main).await;
        undo_once(&snapshots, &second).await;
        let stores = stores(&root);
        assert_eq!(stores.len(), 1, "{stores:?}");
        let indexes = fs::read_dir(stores[0].join("indexes")).unwrap().count();
        assert_eq!(indexes, 4, "an index and its worktree's name for each worktree");
    }

    // #5136: a store from before still undoes once it joins its repository's.
    #[tokio::test]
    async fn a_store_from_before_joins_its_repository_and_its_trees_restore() {
        let scratch = tempfile::tempdir().unwrap();
        let top = repository(&scratch.path().join("project"));
        let root = scratch.path().join("snapshots");
        fs::write(top.join("a.txt"), "kept before\n").unwrap();
        let (earlier, tree) = take_as_before(&root, &top);
        fs::write(top.join("a.txt"), "changed\n").unwrap();
        let snapshots = Snapshots::new(root.clone());
        snapshots
            .restore(&top, &tree, &["a.txt".into()], None)
            .await
            .unwrap();
        assert_eq!(fs::read_to_string(top.join("a.txt")).unwrap(), "kept before\n");
        assert!(!earlier.exists(), "the store from before joined the repository's");
        let stores = stores(&root);
        assert_eq!(stores, [root.join(key(&top.join(".git")))]);
        assert!(stores[0].join(MARK).is_file());
        let ignored = fs::read(stores[0].join("kuvo-ignored").join(&tree)).unwrap();
        assert_eq!(ignored, b"build/\0");
        undo_once(&snapshots, &top).await;
    }

    // #5136: `git gc --auto` every 50th snapshot found only unreachable objects, wrote gc.log,
    // and never ran again: no store was ever packed.
    #[tokio::test]
    async fn a_store_is_packed_as_snapshots_are_taken_and_its_trees_restore() {
        let scratch = tempfile::tempdir().unwrap();
        let top = repository(&scratch.path().join("project"));
        let root = scratch.path().join("snapshots");
        let snapshots = Snapshots::new(root.clone());
        let first = snapshots.take(&top).await.unwrap().unwrap();
        let mut saved = vec![(first, String::from("first\n"))];
        let store = root.join(key(&top.join(".git")));
        let log = store.join("gc.log");
        fs::write(
            &log,
            "warning: There are too many unreachable loose objects; run 'git prune' to remove them.\n",
        )
        .unwrap();
        for round in 1..PACK_EVERY {
            let contents = format!("round {round}\n");
            fs::write(top.join("a.txt"), &contents).unwrap();
            saved.push((snapshots.take(&top).await.unwrap().unwrap(), contents));
        }
        // Packing removes gc.log under the maintenance lock. Wait for it to start,
        // then finish, before listing directories that prune-packed can remove.
        tokio::time::timeout(Duration::from_secs(30), async {
            while log.try_exists().unwrap() {
                tokio::task::yield_now().await;
            }
            drop(snapshots.maintenance.lock().await);
        })
        .await
        .expect("automatic packing did not finish");
        assert!(loose_objects(&store.join("objects")).unwrap().is_empty());
        for (tree, contents) in saved {
            snapshots
                .restore(&top, &tree, &["a.txt".into()], None)
                .await
                .unwrap();
            assert_eq!(fs::read_to_string(top.join("a.txt")).unwrap(), contents, "{tree}");
        }
    }

    // #5136: the stores from before are packed in place, and many packs made one.
    #[tokio::test]
    async fn looking_after_the_stores_packs_those_from_before_and_their_trees_restore() {
        let scratch = tempfile::tempdir().unwrap();
        let top = repository(&scratch.path().join("project"));
        let root = scratch.path().join("snapshots");
        let (earlier, tree) = take_as_before(&root, &top);
        fs::write(earlier.join("gc.log"), "warning\n").unwrap();
        let packs = earlier.join("objects/pack");
        fs::write(packs.join("tmp_pack_cutshort"), "").unwrap();
        let snapshots = Snapshots::new(root.clone());
        snapshots.look_after(None, true).await.unwrap();
        assert_eq!(
            loose_objects(&earlier.join("objects")).unwrap(),
            Vec::<String>::new()
        );
        assert!(!earlier.join("gc.log").exists());
        assert!(!packs.join("tmp_pack_cutshort").exists());
        let count = |packs: &Path| {
            fs::read_dir(packs)
                .unwrap()
                .filter(|entry| {
                    entry.as_ref().unwrap().path().extension() == Some(OsStr::new("pack"))
                })
                .count()
        };
        assert_eq!(count(&packs), 1);
        // Many packs become one, and nothing kept is lost.
        let mut trees = vec![tree.clone()];
        for round in 0..MOST_PACKS {
            fs::write(top.join("a.txt"), format!("round {round}\n")).unwrap();
            let dir = format!("--git-dir={}", earlier.display());
            let work = format!("--work-tree={}", top.display());
            run(&top, &[&dir, &work, "add", "-A", "--", "."]);
            trees.push(run(&top, &[&dir, &work, "write-tree"]));
            snapshots.look_after(None, true).await.unwrap();
        }
        assert_eq!(count(&packs), 1);
        for tree in &trees {
            run(&top, &[&format!("--git-dir={}", earlier.display()), "ls-tree", "-r", tree]);
        }
        snapshots
            .restore(&top, &tree, &["a.txt".into()], None)
            .await
            .unwrap();
        assert_eq!(fs::read_to_string(top.join("a.txt")).unwrap(), "first\n");
    }

    // #5136: stores were never removed.
    #[tokio::test]
    async fn a_store_goes_with_its_repository_and_an_index_with_its_worktree() {
        let scratch = tempfile::tempdir().unwrap();
        let main = repository(&scratch.path().join("main"));
        run(&main, &["worktree", "add", "-q", "../second"]);
        let second = canonical(&scratch.path().join("second")).unwrap();
        let root = scratch.path().join("snapshots");
        let snapshots = Snapshots::new(root.clone());
        snapshots.take(&main).await.unwrap().unwrap();
        snapshots.take(&second).await.unwrap().unwrap();
        let store = root.join(key(&main.join(".git")));
        fs::remove_dir_all(&second).unwrap();
        snapshots.look_after(None, true).await.unwrap();
        assert!(store.join("indexes").join(key(&main)).is_file());
        assert!(!store.join("indexes").join(key(&second)).exists());
        assert!(!store.join("indexes").join(key(&second)).with_extension("top").exists());
        fs::remove_dir_all(&main).unwrap();
        snapshots.look_after(None, true).await.unwrap();
        assert_eq!(stores(&root), Vec::<PathBuf>::new());
    }

    // #5136: a join or a removal cut short is finished by the next.
    #[tokio::test]
    async fn a_join_cut_short_is_finished_by_the_next_use() {
        let scratch = tempfile::tempdir().unwrap();
        let top = repository(&scratch.path().join("project"));
        let root = scratch.path().join("snapshots");
        fs::write(top.join("a.txt"), "kept before\n").unwrap();
        let (earlier, tree) = take_as_before(&root, &top);
        pack(&earlier).await.unwrap();
        // Its repository's store made and a pack moved, but not its index.
        let store = root.join(key(&top.join(".git")));
        fs::create_dir_all(&store).unwrap();
        run(&top, &["init", "--bare", "-q", store.to_str().unwrap()]);
        let mark = Mark {
            repository: top.join(".git"),
            device: device(&top),
        };
        fs::write(store.join(MARK), serde_json::to_vec(&mark).unwrap()).unwrap();
        for entry in fs::read_dir(earlier.join("objects/pack")).unwrap() {
            let path = entry.unwrap().path();
            if path.extension() == Some(OsStr::new("pack")) {
                fs::rename(&path, store.join("objects/pack").join(path.file_name().unwrap())).unwrap();
            }
        }
        // And a removal cut short.
        fs::create_dir_all(root.join(format!("{GONE}0123456789abcdef0123/objects"))).unwrap();
        fs::write(top.join("a.txt"), "changed\n").unwrap();
        let snapshots = Snapshots::new(root.clone());
        snapshots
            .restore(&top, &tree, &["a.txt".into()], None)
            .await
            .unwrap();
        assert_eq!(fs::read_to_string(top.join("a.txt")).unwrap(), "kept before\n");
        assert!(!earlier.exists());
        snapshots.look_after(None, true).await.unwrap();
        assert_eq!(stores(&root), [store]);
    }

    /// A conversation's record naming `directory`, in `home`'s conversations.
    fn record(home: &Path, id: &str, directory: &Path) {
        let folder = home.join("agents/sessions").join(id);
        fs::create_dir_all(&folder).unwrap();
        let record = serde_json::json!({
            "id": id, "projectID": "stand", "agent": "build",
            "location": {"directory": directory},
            "model": {"providerID": "codex-cli", "id": "one"},
            "time": {"created": 1, "updated": 1},
        });
        fs::write(folder.join("session.json"), record.to_string()).unwrap();
    }

    fn conversations(home: &Path) -> crate::session_store::SessionStore {
        crate::session_store::SessionStore::new(home.join("agents/sessions"))
    }

    // #5136 (follow-up): stores from before whose worktree was deleted stayed for good.
    #[tokio::test]
    async fn a_store_from_before_goes_on_the_look_once_its_folder_is_gone() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("home");
        let top = repository(&scratch.path().join("project"));
        fs::create_dir_all(top.join("src")).unwrap();
        let (earlier, _) = take_as_before(&home.join("agents/snapshots"), &top);
        // A conversation in a folder inside it.
        record(&home, "ses_gone", &top.join("src"));
        fs::remove_dir_all(&top).unwrap();
        conversations(&home).look_after_snapshots().await.unwrap();
        assert!(!earlier.exists());
        assert_eq!(stores(&home.join("agents/snapshots")), Vec::<PathBuf>::new());
    }

    // #5136 (follow-up): a live worktree's store from before joins its repository's on the look,
    // not only when the worktree is next used, and still undoes.
    #[tokio::test]
    async fn a_store_from_before_joins_on_the_look_while_its_folder_is_there_and_still_undoes() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("home");
        let top = repository(&scratch.path().join("project"));
        let root = home.join("agents/snapshots");
        fs::write(top.join("a.txt"), "kept before\n").unwrap();
        let (earlier, tree) = take_as_before(&root, &top);
        record(&home, "ses_live", &top);
        fs::write(home.join("agents/sessions/ses_live/agent.json"), serde_json::json!({
            "snapshots": {"msg_recent": {"before": tree, "at": crate::turn_projection::now(), "files": ["a.txt"]}}
        }).to_string()).unwrap();
        conversations(&home).look_after_snapshots().await.unwrap();
        assert!(!earlier.exists(), "joined on the look");
        assert_eq!(stores(&root), [root.join(key(&top.join(".git")))]);
        fs::write(top.join("a.txt"), "changed\n").unwrap();
        Snapshots::new(root)
            .restore(&top, &tree, &["a.txt".into()], None)
            .await
            .unwrap();
        assert_eq!(fs::read_to_string(top.join("a.txt")).unwrap(), "kept before\n");
    }

    // #5136 (follow-up): a store from before that no conversation names can't be undone into.
    #[tokio::test]
    async fn a_store_from_before_that_no_conversation_names_goes_on_the_look() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("home");
        let top = repository(&scratch.path().join("project"));
        let other = repository(&scratch.path().join("other"));
        let (earlier, _) = take_as_before(&home.join("agents/snapshots"), &top);
        record(&home, "ses_other", &other);
        conversations(&home).look_after_snapshots().await.unwrap();
        assert!(!earlier.exists());
    }

    // While a conversation's record can't be read, no store from before goes: it's packed.
    #[tokio::test]
    async fn stores_from_before_stay_packed_while_a_record_cannot_be_read() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("home");
        let top = repository(&scratch.path().join("project"));
        let (earlier, _) = take_as_before(&home.join("agents/snapshots"), &top);
        let unreadable = home.join("agents/sessions/ses_unreadable");
        fs::create_dir_all(&unreadable).unwrap();
        fs::write(unreadable.join("session.json"), "{ not a record").unwrap();
        conversations(&home).look_after_snapshots().await.unwrap();
        assert!(earlier.join("HEAD").is_file());
        assert_eq!(loose_objects(&earlier.join("objects")).unwrap(), Vec::<String>::new());
    }
}
