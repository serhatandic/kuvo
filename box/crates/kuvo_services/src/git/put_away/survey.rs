//! What's in a worktree, and whether it can be put away as it is.

use super::{Git, Stays};
use kuvo_store::folders::Place;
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
    /// A build's output, where its folder shows that it's one and Git ignores that folder itself.
    Output,
}

/// The one list of what's made again: what isn't in it is kept, and named before it's deleted.
/// `itself`: Git ignores this very folder, and not only one it's in. (`out` in someone's ignored
/// notes is theirs: only one Git ignores by itself is a build's.)
fn left_out(folder: &Path, itself: bool) -> Option<LeftOut> {
    made_by(folder).filter(|what| *what == LeftOut::Packages || itself)
}

/// A file that a system or a tool makes again by itself, where Git ignores it: left out the same way.
fn made_again(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    matches!(&*name, ".DS_Store" | "Thumbs.db" | ".eslintcache") || [".pyc", ".tsbuildinfo"].iter().any(|ending| name.ends_with(ending))
}

fn made_by(folder: &Path) -> Option<LeftOut> {
    const PACKAGES: [&str; 18] = [
        "node_modules", "bower_components", "DerivedData", "__pycache__", ".dart_tool", ".gradle",
        ".mypy_cache", ".next", ".nox", ".nuxt", ".parcel-cache", ".pytest_cache", ".ruff_cache", ".svelte-kit", ".tox",
        ".turbo", ".vite", ".yarn-cache",
    ];
    let name = folder.file_name()?.to_str()?;
    if PACKAGES.contains(&name) || is_cache(folder) {
        return Some(LeftOut::Packages);
    }
    if matches!(name, "venv" | ".venv" | "env" | ".env") && folder.join("pyvenv.cfg").is_file() {
        return Some(LeftOut::Packages);
    }
    let has = |names: &[&str]| names.iter().any(|name| fs::symlink_metadata(folder.join(name)).is_ok());
    let beside = |names: &[&str]| names.iter().any(|name| fs::symlink_metadata(folder.with_file_name(name)).is_ok());
    // (These names are anyone's: only what the tool itself writes there tells. Without it they're
    // kept, as everything else Git ignores.)
    let made = match name {
        "Pods" => has(&["Manifest.lock"]),
        ".build" => has(&["workspace-state.json"]),
        "target" => has(&[".rustc_info.json", "maven-status", "maven-archiver"]),
        "build" => {
            has(&["CMakeCache.txt", ".ninja_log"])
                || beside(&["build.gradle", "build.gradle.kts"]) && has(&["tmp", "intermediates"]) && has(&["classes", "libs", "outputs", "intermediates"])
        }
        "dist" => has(&[".vite"]),
        "out" => has(&["_next"]),
        "coverage" => has(&["lcov.info", "lcov-report", "coverage-final.json"]),
        _ => false,
    };
    made.then_some(LeftOut::Output)
}

/// A folder its tool marked as a cache (cachedir.org), as Cargo marks `target`.
fn is_cache(folder: &Path) -> bool {
    use std::io::Read;
    let mut start = [0; 43];
    kuvo_os::files::open_plain(&folder.join("CACHEDIR.TAG"))
        .and_then(|mut tag| tag.read_exact(&mut start))
        .is_ok_and(|()| &start == b"Signature: 8a477f597d28d172789f06886806bc55")
}

/// Everything in the worktree at `root`. Refused where it holds what can't be kept. `whole`: what's
/// left out is looked through too, for its size and its last change.
pub(super) fn walk(root: &Path, names: &Ignored, now: SystemTime, whole: bool) -> Result<Survey, Stays> {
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
            // (Wherever it is: what's in it can be nowhere else, and that isn't Kuvo's to find out.)
            if is_git && !own {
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
                    let skipped = left_out(&entry.path(), names.0.contains(&place));
                    if skipped.is_some() {
                        found.left_out.push(place.clone());
                    }
                    skipped
                }
                skipped => skipped,
            };
            let again = ignored && !info.is_dir() && made_again(&entry.file_name());
            if skipped.is_none() && !again {
                found.entries.insert(place.clone(), described(&info));
            }
            if info.is_dir() && (whole || skipped.is_none()) {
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
        SystemTime::UNIX_EPOCH.checked_add(Duration::new(u64::try_from(info.ctime()).ok()?, u32::try_from(info.ctime_nsec()).ok()?))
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

/// Use the same units as the worktree inventory, including the allocation
/// for small files. Only walk the newly kept files or this checkout's gitdir.
pub(crate) fn allocated(root: &Path) -> io::Result<u64> {
    let info = fs::symlink_metadata(root)?;
    let mut bytes = on_disk(&info);
    if info.is_dir() {
        for entry in fs::read_dir(root)? {
            bytes = bytes.saturating_add(allocated(&entry?.path())?);
        }
    }
    Ok(bytes)
}

/// Where a worktree is in its repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct State {
    /// Its own folder in the repository (`<common>/worktrees/<name>`).
    pub(in crate::git) gitdir: PathBuf,
    pub(in crate::git) head: String,
    /// The branch it's on; none where it's on a commit by itself.
    pub(in crate::git) on: Option<String>,
    /// Its index as it was, to tell whether something was staged since.
    pub(super) index: Option<(u64, SystemTime)>,
}

impl State {
    /// Git still has the index and log in its own folder after the checkout disappears.
    pub(crate) fn leftover(gitdir: &Path, head: &str) -> Result<Self, Stays> {
        underway(gitdir)?;
        let index = match fs::symlink_metadata(gitdir.join("index")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Ok(meta) if meta.is_file() => Some(index(gitdir).ok_or_else(unread)?),
            _ => return Err(unread()),
        };
        Ok(Self { gitdir: gitdir.to_owned(), head: head.to_owned(), on: None, index })
    }
}

pub(super) fn index(gitdir: &Path) -> Option<(u64, SystemTime)> {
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

async fn common(git: Git, project: &Path) -> Option<PathBuf> {
    git.text(project, &["rev-parse", "--git-common-dir"]).await.ok().map(|dir| project.join(dir))
}

/// The own Git folder of the worktree of `project` at `root`; none where the folder isn't one.
pub(crate) async fn gitdir_of(git: Git, project: &Path, root: &Path) -> Option<PathBuf> {
    Gitdirs::default().of(git, project, root).await
}

/// The own Git folders of many worktrees: Git is asked once for each project, and not at all for
/// a folder that's gone or has no `.git` file.
#[derive(Default)]
pub(crate) struct Gitdirs(BTreeMap<PathBuf, Option<PathBuf>>);

impl Gitdirs {
    pub(crate) async fn of(&mut self, git: Git, project: &Path, root: &Path) -> Option<PathBuf> {
        if !fs::symlink_metadata(root.join(".git")).ok()?.is_file() {
            return None;
        }
        if !self.0.contains_key(project) {
            self.0.insert(project.to_owned(), common(git, project).await);
        }
        linked(root, self.0.get(project)?.as_deref()?)
    }
}

/// The own Git folder of the worktree that `project` has registered at `root`, whose folder can be
/// gone.
pub(crate) async fn registered(git: Git, project: &Path, root: &Path) -> Option<PathBuf> {
    let file = Place::of(&root.join(".git"));
    fs::read_dir(common(git, project).await?.join("worktrees")).ok()?.flatten().map(|entry| entry.path()).find(|gitdir| {
        fs::symlink_metadata(gitdir).is_ok_and(|info| kuvo_os::files::plain_directory(gitdir, &info))
            && fs::symlink_metadata(gitdir.join("gitdir")).is_ok_and(|info| info.is_file())
            && fs::read_to_string(gitdir.join("gitdir")).is_ok_and(|at| Place::of(&gitdir.join(at.trim_end_matches(['\r', '\n']))) == file)
    })
}

/// The folder was renamed out of the way. Its .git still has to name
/// exactly the marked registration whose reverse link points at root.
pub(in crate::git) async fn aside_dir(
    git: Git, project: &Path, root: &Path, aside: &Path, mark: Option<&str>,
) -> Option<PathBuf> {
    let mark = mark?;
    if !kuvo_os::files::plain_directory(aside, &fs::symlink_metadata(aside).ok()?) { return None; }
    let dir = linked_from(aside, &common(git, project).await?, root)?;
    (kuvo_engine::mark(&dir).ok()?.as_deref() == Some(mark)).then_some(dir)
}

/// Authorize disposal of this exact tree only. A restart can no longer
/// assume the comparison just before recording the move is current.
/// Include bytes even on volumes where an equal-size edit can keep the
/// same timestamps. Never follow a link or open a pipe for the comparison.
pub(in crate::git) async fn contents(git: Git, root: &Path, survey: &Survey) -> Result<String, Stays> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(git.own(root, &["rev-parse", "--verify", "HEAD"]).await.map_err(|_| unread())?);
    hash.update(git.own(root, &["symbolic-ref", "--quiet", "HEAD"]).await.unwrap_or_default());
    hash.update(git.own(root, &["ls-files", "--stage", "-z"]).await.map_err(|_| unread())?);
    let entries = survey.entries.clone();
    let root = root.to_owned();
    super::on_own_thread(git.low, move || -> io::Result<_> {
        let mut file = kuvo_os::files::open_plain(&root.join(".git"))?;
        io::copy(&mut file, &mut hash)?;
        for (place, entry) in entries {
            hash.update(format!("{place:?} {entry:?}\n"));
            let path = root.join(place);
            match entry.kind {
                Kind::File => {
                    let mut file = kuvo_os::files::open_plain(&path)?;
                    io::copy(&mut file, &mut hash)?;
                }
                Kind::Link => hash.update(fs::read_link(path)?.as_os_str().as_encoded_bytes()),
                Kind::Folder | Kind::Other => (),
            }
        }
        Ok(hex::encode(hash.finalize()))
    }).await.and_then(|result| result).map_err(|_| unread())
}

pub(in crate::git) async fn still_same(git: Git, aside: &Path, expected: &str) -> bool {
    let Ok(now) = looked(git, aside, SystemTime::now(), false).await else { return false };
    contents(git, aside, &now).await.is_ok_and(|actual| actual == expected)
}

/// The worktree Kuvo marked with `mark`, exactly as it is, in one word: another word once anything
/// in it changed, was staged or committed. (Not what's left out: that's nobody's work.)
pub(crate) async fn as_is(git: Git, root: &Path, state: &State, survey: &Survey, mark: &str) -> Result<String, Stays> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(format!("{mark}\n{}\n{:?}\n", state.head, state.on));
    hash.update(git.own(root, &["ls-files", "--stage", "-z"]).await.map_err(|_| unread())?);
    for entry in &survey.entries {
        hash.update(format!("{entry:?}\n"));
    }
    Ok(hex::encode(hash.finalize()))
}

/// The same, for whoever asks the person about it. None where it isn't the one Kuvo marked, or
/// can't be looked through.
pub(crate) async fn seen_as_is(project: &Path, root: &Path, mark: &str) -> Option<String> {
    let git = Git { low: false };
    let state = state(git, project, root).await.ok()?;
    if kuvo_engine::mark(&state.gitdir).ok()?.as_deref() != Some(mark) {
        return None;
    }
    let survey = looked(git, root, SystemTime::now(), false).await.ok()?;
    as_is(git, root, &state, &survey, mark).await.ok()
}

/// Whether anything that isn't left out is at `path` or in it. (What can't be looked at is: nobody
/// knows what it is.)
fn someones(path: &Path, itself: bool) -> bool {
    match fs::symlink_metadata(path) {
        Err(error) => error.kind() != io::ErrorKind::NotFound,
        Ok(info) if !info.is_dir() => !path.file_name().is_some_and(made_again),
        Ok(_) => {
            left_out(path, itself).is_none()
                && fs::read_dir(path).map_or(true, |mut entries| entries.any(|entry| entry.map_or(true, |entry| someones(&entry.path(), false))))
        }
    }
}

/// What's in the worktree at `root` that Git ignores and nothing makes again (`.env`, notes): just
/// what would be kept of it. None where that can't be told.
pub(crate) async fn beside(root: &Path) -> Option<Vec<String>> {
    let ignored = Ignored::read(Git { low: false }, root).await.ok()?;
    let root = root.to_owned();
    let found = move || ignored.0.iter().filter(|place| someones(&root.join(place), true)).map(|place| place.display().to_string()).collect();
    super::on_own_thread(false, found).await.ok()
}

/// The same, of what was kept as `id` of a worktree that was put away: what `snapshot` doesn't have.
pub(crate) async fn kept_beside(home: &Path, project: &Path, id: &str, snapshot: &str) -> Option<Vec<String>> {
    let files = super::folder(home, id).join(super::FILES);
    let git = Git { low: false };
    let objects = super::Store::new(home, project, id).reading().ok()?;
    let tree = git.saved(project, &["ls-tree", "-r", "-t", "--name-only", "-z", snapshot], &objects).await.ok()?;
    let tree: BTreeSet<_> = tree.split(|byte| *byte == 0).filter(|name| !name.is_empty()).map(from_git).collect();
    let found = move || -> io::Result<_> {
        let (mut found, mut folders) = (Vec::new(), vec![PathBuf::new()]);
        while let Some(at) = folders.pop() {
            let entries = match fs::read_dir(files.join(&at)) {
                // (A backup doesn't hold them.)
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                entries => entries?,
            };
            for entry in entries {
                let entry = entry?;
                let place = at.join(entry.file_name());
                if !tree.contains(&place) {
                    found.extend(someones(&entry.path(), true).then(|| place.display().to_string()));
                } else if entry.file_type()?.is_dir() {
                    folders.push(place);
                }
            }
        }
        found.sort();
        Ok(found)
    };
    super::on_own_thread(false, found).await.ok()?.ok()
}

/// Where the worktree of `project` at `root` stands. Refused where it isn't one Git made for that
/// project, or something is underway in it that wouldn't come back as it was.
pub(crate) async fn state(git: Git, project: &Path, root: &Path) -> Result<State, Stays> {
    let common = common(git, project).await.ok_or_else(|| Stays::until_changed("Its project can’t be read."))?;
    let at = root.to_owned();
    let gitdir = tokio::task::spawn_blocking(move || linked(&at, &common))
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
    linked_from(root, common, root)
}

/// The reverse link may still point at the checkout's previous name after a stop.
fn linked_from(root: &Path, common: &Path, from: &Path) -> Option<PathBuf> {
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
    if !fs::symlink_metadata(gitdir.join("gitdir")).ok()?.is_file() { return None; }
    let back = fs::read_to_string(gitdir.join("gitdir")).ok()?;
    let back = gitdir.join(back.trim_end_matches(['\r', '\n']));
    if from == root {
        (fs::canonicalize(back).ok()? == fs::canonicalize(&file).ok()?).then_some(gitdir)
    } else {
        (Place::of(&back) == Place::of(&from.join(".git"))).then_some(gitdir)
    }
}

/// Both names are in the move record. Only finish this exact pair of links,
/// and only for the checkout carrying the mark we set before the move.
pub(super) async fn moved(git: Git, project: &Path, aside: &Path, root: &Path, mark: &str) -> Option<PathBuf> {
    let common = common(git, project).await?;
    if let Some(dir) = linked(root, &common) {
        return (kuvo_engine::mark(&dir).ok()?.as_deref() == Some(mark)).then_some(dir);
    }
    let dir = linked_from(root, &common, aside)?;
    if kuvo_engine::mark(&dir).ok()?.as_deref() != Some(mark) || aside.try_exists().ok()? {
        return None;
    }
    let file = root.join(".git");
    let path = file.to_str()?;
    #[cfg(windows)]
    let path = path.replace('\\', "/");
    kuvo_store::files::write_atomic(&dir.join("gitdir"), format!("{path}\n").as_bytes()).ok()?;
    linked(root, &common).filter(|linked| *linked == dir)
}

pub(super) fn unlocked(gitdir: &Path) -> Result<(), Stays> {
    for name in ["index.lock", "HEAD.lock", "locked"] {
        match fs::symlink_metadata(gitdir.join(name)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return Err(unread()),
            Ok(_) if name == "locked" => return Err(Stays::until_changed("It’s locked in Git.")),
            Ok(_) => return Err(Stays::for_now(format!("Git’s {name} is still there. Try again after Git releases the lock."))),
        }
    }
    Ok(())
}

pub(super) fn operation(gitdir: &Path) -> Option<&'static str> {
    for (names, what) in [
        (&["rebase-merge", "rebase-apply"][..], "A rebase is underway in it."),
        (&["MERGE_HEAD"], "A merge is underway in it."),
        (&["CHERRY_PICK_HEAD", "sequencer"], "A cherry-pick is underway in it."),
        (&["REVERT_HEAD"], "A revert is underway in it."),
        (&["BISECT_LOG"], "A bisect is underway in it."),
    ] {
        if names.iter().any(|name| fs::symlink_metadata(gitdir.join(name)).is_ok()) {
            return Some(what);
        }
    }
    None
}

pub(in crate::git) fn underway(gitdir: &Path) -> Result<(), Stays> {
    unlocked(gitdir)?;
    if let Some(what) = operation(gitdir) {
        return Err(Stays::until_changed(what));
    }
    if fs::symlink_metadata(gitdir.join("config.worktree")).is_ok() {
        return Err(Stays::until_changed("It has Git settings of its own."));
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
    looked(git, root, now, true).await
}

async fn looked(git: Git, root: &Path, now: SystemTime, whole: bool) -> Result<Survey, Stays> {
    let ignored = Ignored::read(git, root).await?;
    let root = root.to_owned();
    super::on_own_thread(git.low, move || walk(&root, &ignored, now, whole)).await.map_err(|_| unread())?
}
