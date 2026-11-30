//! Repository file history for Undo, with a separate object store and index.
//! An operation on a snapshot never changes the working repository's index,
//! commits or refs. A repository is discovered only when a message needs it.
//!
//! A repository's worktrees share one store (named by its common Git folder), each with an
//! index of its own. Nothing names a snapshot's tree but conversation records, so every object
//! is unreachable to Git: the stores are never collected (`git gc` would prune nothing and stop
//! for good on its `gc.log`), only their loose objects packed now and then. A store goes when its
//! repository does. Stores from before were one per worktree (named by its top folder), which
//! they don't record: the folders conversations name tell which is whose. Each joins its
//! repository's store, and goes with its folder or when no conversation names it.

use std::{
    collections::{BTreeSet, HashMap},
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
/// More packs than this are made one.
const MOST_PACKS: usize = 12;
/// The repository a store serves (absent in a store from before).
const MARK: &str = "kuvo-repository";
/// A store on its way out, renamed first so a removal cut short is finished later.
const GONE: &str = ".gone-";
/// After the resident starts, and between looks at every store.
pub(crate) const FIRST_LOOK: Duration = Duration::from_secs(120);
pub(crate) const NEXT_LOOK: Duration = Duration::from_secs(6 * 3600);

#[derive(Clone)]
pub(crate) struct Snapshots {
    root: PathBuf,
    stores: Arc<Mutex<HashMap<PathBuf, Weak<AsyncMutex<()>>>>>,
    /// Snapshots taken per store since its loose objects were last packed.
    taken: Arc<Mutex<HashMap<PathBuf, u64>>>,
    /// Stores being packed now.
    collecting: Arc<Mutex<BTreeSet<PathBuf>>>,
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
            collecting: Default::default(),
        }
    }

    async fn repository(&self, directory: &Path) -> io::Result<Option<Repository>> {
        let directory = match canonical(directory) {
            Ok(directory) => directory,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        // Normal repositories and linked worktrees both have a .git marker.
        // In a plain chat folder there is no Git process to start at all.
        if !directory
            .ancestors()
            .any(|folder| folder.join(".git").symlink_metadata().is_ok())
        {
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
        let tree = checked(
            repo.run(["write-tree"], None).await?,
            "keep this project's files",
        )?;
        let tree = text(&tree.stdout);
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
            kuvo_store::files::write_atomic(&file, &union(&before, &ignored.stdout))?;
        }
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
    pub(crate) async fn look_after(&self, named: Option<&[PathBuf]>) -> io::Result<()> {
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
                fs::remove_dir_all(&path)
            } else if is_earlier(&path) {
                self.look_after_earlier(&path, folders.as_ref().map(|folders| folders.get(&path)))
                    .await
            } else {
                self.look_after_store(&path).await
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
            return retire(store);
        }
        match folder {
            None => self.pack(store).await,
            Some(None) => retire(store),
            Some(Some(folder)) if self.gone_here(folder) => retire(store),
            Some(Some(folder)) if folder.join(".git").symlink_metadata().is_err() => {
                // Still there, but no longer a repository: nothing undoes into it.
                if folder.is_dir() { retire(store) } else { self.pack(store).await }
            }
            Some(Some(folder)) => {
                drop(guard);
                match self.repository(folder).await? {
                    Some(repo) if repo.earlier == store => {
                        self.open(&repo, false).await.map(drop)
                    }
                    // (Git couldn't tell now: it's looked at again next time.)
                    _ => {
                        let _guard = self.lock(store).await;
                        self.pack(store).await
                    }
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

    async fn look_after_store(&self, store: &Path) -> io::Result<()> {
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
            return retire(store);
        }
        forget_gone_worktrees(&store.join("indexes"))?;
        drop(guard);
        self.pack(store).await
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

    pub async fn restore(
        &self,
        directory: &Path,
        tree: &str,
        paths: &[String],
        since: Option<u64>,
    ) -> io::Result<()> {
        tree_id(tree)?;
        let Some(repo) = self.repository(directory).await? else {
            return Ok(());
        };
        let _guard = self.open(&repo, false).await?;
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
        if !gone.is_empty() {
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
        if tree.bytes().all(|b| b.is_ascii_hexdigit()) && matches!(tree.len(), 40 | 64) {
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
        .await
    }
}

impl Repository {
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
    git_within(LIMIT, directory, args, snapshot, input).await
}

/// Git on a store alone, for packing it.
async fn maintain(
    store: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    input: Option<Vec<u8>>,
) -> io::Result<Output> {
    let mut all: Vec<OsString> = vec!["--git-dir".into(), store.into(), "-c".into(), "gc.auto=0".into()];
    all.extend(args.into_iter().map(|arg| arg.as_ref().to_owned()));
    checked(
        git_within(PACK_LIMIT, store, all, None, input).await?,
        "keep this project's files small",
    )
}

async fn git_within(
    limit: Duration,
    directory: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    snapshot: Option<(&Repository, bool)>,
    input: Option<Vec<u8>>,
) -> io::Result<Output> {
    let mut command = tokio::process::Command::new(kuvo_os::git::program());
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
    let name = store.file_name().unwrap_or_default().to_string_lossy();
    let away = store.with_file_name(format!("{GONE}{name}"));
    if away.exists() {
        fs::remove_dir_all(&away)?;
    }
    fs::rename(store, &away)?;
    fs::remove_dir_all(away)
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

fn canonical(path: &Path) -> io::Result<PathBuf> {
    let path = std::fs::canonicalize(path)?;
    Ok(kuvo_os::platform::windows_conventional_path(&path).unwrap_or(path))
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
        let store = root.join(key(&top.join(".git")));
        fs::write(
            store.join("gc.log"),
            "warning: There are too many unreachable loose objects; run 'git prune' to remove them.\n",
        )
        .unwrap();
        for round in 1..PACK_EVERY {
            fs::write(top.join("a.txt"), format!("round {round}\n")).unwrap();
            snapshots.take(&top).await.unwrap().unwrap();
        }
        let objects = store.join("objects");
        for _ in 0..300 {
            if loose_objects(&objects).unwrap().is_empty() && !store.join("gc.log").exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(loose_objects(&objects).unwrap(), Vec::<String>::new());
        assert!(!store.join("gc.log").exists());
        snapshots
            .restore(&top, &first, &["a.txt".into()], None)
            .await
            .unwrap();
        assert_eq!(fs::read_to_string(top.join("a.txt")).unwrap(), "first\n");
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
        snapshots.look_after(None).await.unwrap();
        assert_eq!(loose_objects(&earlier.join("objects")).unwrap(), Vec::<String>::new());
        assert!(!earlier.join("gc.log").exists());
        assert!(!packs.join("tmp_pack_cutshort").exists());
        let count = |packs: &Path| {
            fs::read_dir(packs)
                .unwrap()
                .filter(|entry| entry.as_ref().unwrap().path().extension() == Some(OsStr::new("pack")))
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
            snapshots.look_after(None).await.unwrap();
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
        snapshots.look_after(None).await.unwrap();
        assert!(store.join("indexes").join(key(&main)).is_file());
        assert!(!store.join("indexes").join(key(&second)).exists());
        assert!(!store.join("indexes").join(key(&second)).with_extension("top").exists());
        fs::remove_dir_all(&main).unwrap();
        snapshots.look_after(None).await.unwrap();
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
        let mark = Mark { repository: top.join(".git"), device: device(&top) };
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
        snapshots.look_after(None).await.unwrap();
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
