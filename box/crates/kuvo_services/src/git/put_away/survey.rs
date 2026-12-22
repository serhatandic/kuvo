//! What's in a worktree, and whether it can be put away as it is.

use super::{Git, Stays};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs::{self, Metadata},
    io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Folder,
    File,
    Link,
    /// A socket or a pipe: part of a program that ran, not something kept.
    Other,
}

/// One thing in a worktree, as it's compared before the worktree goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) kind: Kind,
    pub(super) size: u64,
    pub(super) mode: u32,
    modified: Option<SystemTime>,
    changed: i128,
    inode: u64,
}

pub(crate) struct Survey {
    /// By its place in the worktree. Not what's left out, nor the worktree's own `.git`.
    pub(super) entries: BTreeMap<PathBuf, Entry>,
    /// Installed packages and build output, by place.
    pub(super) left_out: Vec<PathBuf>,
    /// The last change to anything in it, also to what's left out.
    pub(crate) newest: SystemTime,
    /// What it takes on the disk.
    pub(crate) bytes: u64,
}

/// What Git ignores in a worktree: files, and folders it ignores whole.
#[derive(Default)]
pub(super) struct Ignored(BTreeSet<PathBuf>);

impl Ignored {
    pub(super) async fn read(git: Git, root: &Path) -> Result<Self, Stays> {
        let listed = git
            .own(root, &["ls-files", "--others", "--ignored", "--exclude-standard", "--directory", "-z"])
            .await
            .map_err(|_| unread())?;
        Ok(Self(
            listed
                .split(|byte| *byte == 0)
                .map(|path| path.strip_suffix(b"/").unwrap_or(path))
                .filter(|path| !path.is_empty())
                .map(from_git)
                .collect(),
        ))
    }
}

fn unread() -> Stays {
    Stays::until_changed("Git can’t read it.")
}

/// A path as Git writes it.
pub(super) fn from_git(bytes: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(OsStr::from_bytes(bytes))
    }
    #[cfg(not(unix))]
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}

/// What's left out of what's kept, only where Git ignores it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LeftOut {
    /// Fetched or made by a tool, never a person's own work.
    Packages,
    /// A build's output, by the name most projects give it, where Git ignores that folder itself.
    Output,
}

fn left_out(folder: &Path) -> Option<LeftOut> {
    const PACKAGES: [&str; 20] = [
        "node_modules", "bower_components", "Pods", "DerivedData", "__pycache__", ".build", ".dart_tool", ".gradle",
        ".mypy_cache", ".next", ".nox", ".nuxt", ".parcel-cache", ".pytest_cache", ".ruff_cache", ".svelte-kit", ".tox",
        ".turbo", ".vite", ".yarn-cache",
    ];
    const OUTPUT: [&str; 5] = ["target", "dist", "build", "out", "coverage"];
    let name = folder.file_name()?.to_str()?;
    if PACKAGES.contains(&name) || is_cache(folder) {
        return Some(LeftOut::Packages);
    }
    if matches!(name, "venv" | ".venv" | "env" | ".env") && folder.join("pyvenv.cfg").is_file() {
        return Some(LeftOut::Packages);
    }
    OUTPUT.contains(&name).then_some(LeftOut::Output)
}

/// A folder its tool marked as a cache (cachedir.org), as Cargo marks `target`.
fn is_cache(folder: &Path) -> bool {
    use std::io::Read;
    let mut start = [0; 43];
    kuvo_os::files::open_plain(&folder.join("CACHEDIR.TAG"))
        .and_then(|mut tag| tag.read_exact(&mut start))
        .is_ok_and(|()| &start == b"Signature: 8a477f597d28d172789f06886806bc55")
}

/// Everything in the worktree at `root`. Refused where it holds what can't be kept.
pub(super) fn walk(root: &Path, names: &Ignored, now: SystemTime) -> Result<Survey, Stays> {
    let top = fs::symlink_metadata(root).map_err(|error| Stays::failed(root, &error))?;
    if !top.is_dir() {
        return Err(Stays::until_changed("Its folder is a link to another one."));
    }
    // (Its own folder's last change can be Kuvo's, renaming it.)
    let mut found = Survey {
        entries: BTreeMap::new(),
        left_out: Vec::new(),
        newest: top.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        bytes: 0,
    };
    // (A time that's still to come says nothing.)
    let latest = now + Duration::from_secs(86_400);
    let mut linked = BTreeSet::new();
    let mut folders = vec![(PathBuf::new(), false, None::<LeftOut>)];
    while let Some((place, all_ignored, skipped)) = folders.pop() {
        let at = root.join(&place);
        let failed = |error: &io::Error| Stays::failed(&place, error);
        for entry in fs::read_dir(&at).map_err(|error| failed(&error))? {
            let entry = entry.map_err(|error| failed(&error))?;
            let place = place.join(entry.file_name());
            let info = fs::symlink_metadata(entry.path()).map_err(|error| Stays::failed(&place, &error))?;
            if device(&info) != device(&top) {
                return Err(Stays::until_changed(format!("Another disk is mounted in it, at “{}”.", place.display())));
            }
            let is_git = entry.file_name().to_str().is_some_and(|name| name.eq_ignore_ascii_case(".git"));
            let own = is_git && place.components().count() == 1;
            let ignored = all_ignored || names.0.contains(&place);
            // (An ignored repository is kept whole, as the files it is. A `.git` that's a file leads
            // to one elsewhere, which could change meanwhile.)
            let whole = ignored && info.is_dir() && skipped.is_none();
            if is_git && !own && !whole && skipped != Some(LeftOut::Packages) {
                let inside = place.parent().unwrap_or(&place).display();
                return Err(Stays::until_changed(format!("There’s another Git repository in it, at “{inside}”.")));
            }
            if single(&info) || linked.insert(inode(&info)) {
                found.bytes += on_disk(&info);
            }
            let times = [info.modified().ok(), changed_at(&info)];
            for time in times.into_iter().flatten().filter(|time| *time <= latest && !own) {
                found.newest = found.newest.max(time);
            }
            if own {
                continue;
            }
            let skipped = match skipped {
                None if ignored && info.is_dir() => {
                    // (`out` in someone's ignored notes is theirs: only one Git ignores by itself is a build's.)
                    let itself = names.0.contains(&place);
                    let skipped = left_out(&entry.path()).filter(|what| *what == LeftOut::Packages || itself);
                    if skipped.is_some() {
                        found.left_out.push(place.clone());
                    }
                    skipped
                }
                skipped => skipped,
            };
            if skipped.is_none() {
                found.entries.insert(place.clone(), described(&info));
            }
            if info.is_dir() {
                folders.push((place, ignored, skipped));
            }
        }
    }
    found.left_out.sort();
    Ok(found)
}

fn described(info: &Metadata) -> Entry {
    let kind = if info.is_dir() {
        Kind::Folder
    } else if info.is_file() {
        Kind::File
    } else if info.file_type().is_symlink() {
        Kind::Link
    } else {
        Kind::Other
    };
    Entry {
        kind,
        size: if kind == Kind::Folder { 0 } else { info.len() },
        mode: mode(info),
        modified: info.modified().ok(),
        changed: changed_ns(info),
        inode: inode(info),
    }
}

#[cfg(unix)]
mod system {
    use super::*;
    use std::os::unix::fs::MetadataExt;
    pub(in super::super) fn mode(info: &Metadata) -> u32 {
        info.mode() & 0o7777
    }
    pub(super) fn inode(info: &Metadata) -> u64 {
        info.ino()
    }
    pub(super) fn device(info: &Metadata) -> u64 {
        info.dev()
    }
    pub(super) fn single(info: &Metadata) -> bool {
        info.nlink() < 2 || info.is_dir()
    }
    pub(super) fn on_disk(info: &Metadata) -> u64 {
        info.blocks() * 512
    }
    pub(super) fn changed_ns(info: &Metadata) -> i128 {
        i128::from(info.ctime()) * 1_000_000_000 + i128::from(info.ctime_nsec())
    }
    pub(super) fn changed_at(info: &Metadata) -> Option<SystemTime> {
        SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(u64::try_from(info.ctime()).ok()?))
    }
}
#[cfg(not(unix))]
mod system {
    use super::*;
    pub(in super::super) fn mode(info: &Metadata) -> u32 {
        u32::from(info.permissions().readonly())
    }
    pub(super) fn inode(_: &Metadata) -> u64 {
        0
    }
    pub(super) fn device(_: &Metadata) -> u64 {
        0
    }
    pub(super) fn single(_: &Metadata) -> bool {
        true
    }
    pub(super) fn on_disk(info: &Metadata) -> u64 {
        if info.is_file() { info.len() } else { 0 }
    }
    pub(super) fn changed_ns(_: &Metadata) -> i128 {
        0
    }
    pub(super) fn changed_at(_: &Metadata) -> Option<SystemTime> {
        None
    }
}
pub(super) use system::mode;
use system::{changed_at, changed_ns, device, inode, on_disk, single};

/// Where a worktree is in its repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct State {
    /// Its own folder in the repository (`<common>/worktrees/<name>`).
    pub(super) gitdir: PathBuf,
    pub(in crate::git) head: String,
    /// The branch it's on; none where it's on a commit by itself.
    pub(in crate::git) on: Option<String>,
    /// Its index as it was, to tell whether something was staged since.
    index: Option<(u64, SystemTime)>,
}

fn index(gitdir: &Path) -> Option<(u64, SystemTime)> {
    let info = fs::metadata(gitdir.join("index")).ok()?;
    Some((info.len(), info.modified().ok()?))
}

/// Refused where anything of the worktree changed since it was looked at, now that it's at `aside`.
pub(crate) async fn unchanged(git: Git, aside: &Path, state: &State, before: &Survey) -> Result<(), Stays> {
    let changed = || Stays::for_now("It changed while it was being put away.");
    underway(&state.gitdir)?;
    let head = git.text(aside, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).await.ok();
    let on = git.text(aside, &["symbolic-ref", "--quiet", "HEAD"]).await.ok();
    let now = survey(git, aside, SystemTime::now()).await?;
    if head.as_ref() != Some(&state.head)
        || on != state.on.as_ref().map(|on| format!("refs/heads/{on}"))
        || index(&state.gitdir) != state.index
        || now.entries != before.entries
    {
        return Err(changed());
    }
    Ok(())
}

/// Whether the folder at `root` is a worktree of `project`, as Git has it.
pub(crate) async fn linked_to(git: Git, project: &Path, root: &Path) -> bool {
    match git.text(project, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).await {
        Ok(common) => linked(root, Path::new(&common)).is_some(),
        Err(_) => false,
    }
}

/// Where the worktree of `project` at `root` stands. Refused where it isn't one Git made for that
/// project, or something is underway in it that wouldn't come back as it was.
pub(crate) async fn state(git: Git, project: &Path, root: &Path) -> Result<State, Stays> {
    let common = git
        .text(project, &["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .await
        .map_err(|_| Stays::until_changed("Its project can’t be read."))?;
    let at = root.to_owned();
    let gitdir = tokio::task::spawn_blocking(move || linked(&at, Path::new(&common)))
        .await
        .map_err(|_| unread())?
        .ok_or_else(|| Stays::until_changed("It isn’t a worktree of its project any more."))?;
    underway(&gitdir)?;
    let index = index(&gitdir);
    let head = git.text(root, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).await.map_err(|_| unread())?;
    let on = match git.text(root, &["symbolic-ref", "--quiet", "HEAD"]).await {
        Ok(name) => {
            let branch = name.strip_prefix("refs/heads/").ok_or_else(unread)?;
            Some(branch.to_owned())
        }
        Err(_) => None,
    };
    if !git.own(root, &["ls-files", "--unmerged", "-z"]).await.map_err(|_| unread())?.is_empty() {
        return Err(Stays::until_changed("A merge is underway in it."));
    }
    // (`h`, `s`, `S`: Git was told to overlook these, so it can't tell what changed in them.)
    let flags = git.own(root, &["ls-files", "-v", "-z"]).await.map_err(|_| unread())?;
    if flags.split(|byte| *byte == 0).filter_map(|line| line.first()).any(|flag| flag.is_ascii_lowercase() || *flag == b'S') {
        return Err(Stays::until_changed("Git is told to overlook some of its files."));
    }
    Ok(State { gitdir, head, on, index })
}

/// The worktree's own folder in the repository at `common`, where each names the other.
fn linked(root: &Path, common: &Path) -> Option<PathBuf> {
    let file = root.join(".git");
    if !fs::symlink_metadata(&file).ok()?.is_file() {
        return None;
    }
    let text = fs::read_to_string(&file).ok()?;
    let gitdir = fs::canonicalize(root.join(text.trim_end_matches(['\r', '\n']).strip_prefix("gitdir: ")?)).ok()?;
    let common = fs::canonicalize(common).ok()?;
    if gitdir.parent()? != common.join("worktrees") {
        return None;
    }
    let back = fs::read_to_string(gitdir.join("gitdir")).ok()?;
    let back = gitdir.join(back.trim_end_matches(['\r', '\n']));
    (fs::canonicalize(back).ok()? == fs::canonicalize(&file).ok()?).then_some(gitdir)
}

fn underway(gitdir: &Path) -> Result<(), Stays> {
    let there = |name: &str| fs::symlink_metadata(gitdir.join(name)).is_ok();
    if there("index.lock") || there("HEAD.lock") {
        return Err(Stays::for_now("Git is working in it."));
    }
    if there("locked") {
        return Err(Stays::until_changed("It’s locked in Git."));
    }
    for (names, what) in [
        (&["rebase-merge", "rebase-apply"][..], "A rebase is underway in it."),
        (&["MERGE_HEAD"], "A merge is underway in it."),
        (&["CHERRY_PICK_HEAD", "sequencer"], "A cherry-pick is underway in it."),
        (&["REVERT_HEAD"], "A revert is underway in it."),
        (&["BISECT_LOG"], "A bisect is underway in it."),
        (&["config.worktree"], "It has Git settings of its own."),
    ] {
        if names.iter().any(|name| there(name)) {
            return Err(Stays::until_changed(what));
        }
    }
    let holds = |name: &str| fs::read_dir(gitdir.join(name)).is_ok_and(|mut entries| entries.next().is_some());
    if holds("modules") {
        return Err(Stays::until_changed("It has a submodule with files of its own."));
    }
    if holds("refs/bisect") || holds("refs/worktree") || holds("refs/rewritten") {
        return Err(Stays::until_changed("It has Git references of its own."));
    }
    Ok(())
}

/// What's in the worktree at `root`, `now`.
pub(crate) async fn survey(git: Git, root: &Path, now: SystemTime) -> Result<Survey, Stays> {
    let ignored = Ignored::read(git, root).await?;
    let root = root.to_owned();
    super::on_own_thread(git.low, move || walk(&root, &ignored, now)).await.map_err(|_| unread())?
}
