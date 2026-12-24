//! Writing into a project's copy itself, where a session or the person may have files of their own.
//! git and Kuvo put a file only where there's nothing, or where there's one Kuvo put there and
//! nobody changed. What an update is about to do is kept in the placement's staging folder first,
//! so one that stops partway, Kuvo with it even, is mended ([`recover`]) and goes on.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use super::{
    model::Placed,
    pack::{DELETED, GIT_FOR, digest_of, here, named},
};
use crate::work::projects::git;
use kuvo_services::git::safe;

/// Paths given to one git at a time: Windows takes about 32,000 characters.
const AT_ONCE: usize = 100;

/// Why an update didn't go in.
#[derive(Debug, PartialEq, Eq)]
pub enum NotApplied {
    /// These files here are the person's, and it would have replaced them. Nothing was changed.
    InTheWay(Vec<String>),
    /// Another program has these files open and keeps them from being replaced (Windows). Nothing
    /// was changed.
    Open(Vec<String>),
    Failed(String),
}

impl From<String> for NotApplied {
    fn from(why: String) -> Self { Self::Failed(why) }
}

impl From<&str> for NotApplied {
    fn from(why: &str) -> Self { Self::Failed(why.into()) }
}

/// git writing the project's own files (`checkout`, `merge`): all of it, or nothing where a file
/// there isn't as the commit has it. git looks before it writes, by its own rules for the disk (a
/// folder where a file goes, names differing only in case), and names what's in the way.
/// `args` say `--no-overwrite-ignore`: a file git ignores is a person's like any other.
pub(super) async fn git_writing(folder: &Path, args: &[&str]) -> Result<(), NotApplied> {
    let output = safe::run(folder, args, safe::Intent::Own, &[], GIT_FOR).await?;
    if output.status.success() { return Ok(()); }
    let said = String::from_utf8_lossy(&output.stderr);
    // (It lists them one to a line after a tab, in every language.)
    let named: Vec<String> = said.lines().filter_map(|line| line.strip_prefix('\t')).map(str::to_owned).collect();
    if !named.is_empty() { return Err(NotApplied::InTheWay(named)); }
    Err(NotApplied::Failed(said.trim().lines().last().unwrap_or("git failed").to_owned()))
}

/// `paths` as git keeps their contents (their blobs), in the project's own way of keeping them.
/// Only files that are there.
async fn blobs(folder: &Path, paths: &[&String]) -> BTreeMap<String, String> {
    let mut blobs = BTreeMap::new();
    let files: Vec<&str> = paths.iter().filter(|path| std::fs::symlink_metadata(folder.join(path)).is_ok_and(|meta| meta.is_file()))
        .map(|path| path.as_str()).collect();
    for some in files.chunks(AT_ONCE) {
        let said = git(folder, &[&["hash-object", "--"], some].concat(), &[]).await.unwrap_or_default();
        let said: Vec<&str> = said.lines().collect();
        if said.len() == some.len() { blobs.extend(some.iter().zip(said).map(|(path, blob)| ((*path).to_owned(), blob.to_owned()))); }
    }
    blobs
}

/// The files here that are the same as commit `head` has them, of `paths`.
async fn as_committed(folder: &Path, head: &str, paths: &[&String]) -> BTreeSet<String> {
    let Some(tree) = git(folder, &["ls-tree", "-r", "-z", head], &[]).await else { return BTreeSet::new() };
    // (`<mode> <type> <blob>`, a tab, the path.)
    let tree: BTreeMap<&str, &str> = tree.split('\0').filter_map(|line| line.split_once('\t'))
        .filter_map(|(kept, path)| Some((path, kept.rsplit(' ').next()?))).collect();
    blobs(folder, paths).await.into_iter().filter(|(path, blob)| tree.get(path.as_str()) == Some(&blob.as_str())).map(|(path, _)| path).collect()
}

/// `paths`, in the way of commit `head`: those that are the person's, then the others with their
/// digests. The others are as Kuvo put them here, or the same as the commit has them.
pub(super) async fn sorted_out(folder: &Path, head: &str, placed: Option<&Placed>, paths: &[String]) -> (Vec<String>, Vec<(String, String)>) {
    let same = as_committed(folder, head, &paths.iter().collect::<Vec<_>>()).await;
    let (mut persons, mut kuvos) = (Vec::new(), Vec::new());
    for path in paths {
        let at = folder.join(path);
        let digest = std::fs::symlink_metadata(&at).is_ok_and(|meta| meta.is_file()).then(|| digest_of(&at).ok()).flatten();
        let put = placed.and_then(|placed| placed.files.get(path).or_else(|| placed.env_files.get(path)));
        match digest {
            Some(digest) if same.contains(path) || put == Some(&digest) => kuvos.push((path.clone(), digest)),
            _ => persons.push(path.clone()),
        }
    }
    (persons, kuvos)
}

/// Those of `paths`, and of the files commit `head` changes, that another program has open so that
/// they can't be replaced. Only Windows lets one do that: git there would write the rest.
pub(super) async fn open_files(folder: &Path, head: Option<&str>, paths: impl Iterator<Item = String>) -> Vec<String> {
    if !cfg!(windows) { return Vec::new(); }
    let mut paths: BTreeSet<String> = paths.collect();
    if let Some(head) = head {
        paths.extend(named(git(folder, &["diff", "--name-only", "-z", "--no-renames", "HEAD", head], &[]).await).unwrap_or_default());
    }
    paths.into_iter().filter(|path| {
        kuvo_os::files::movable(&folder.join(path)).is_err_and(|error| error.kind() != io::ErrorKind::NotFound)
    }).collect()
}

/// Takes what's staged in the copy out of git's index: Kuvo's files, that a session ran `git add`
/// on and changed nothing in. Err: files staged with other contents than they have now, which only
/// the index has.
pub(super) async fn unstage(folder: &Path) -> Result<(), NotApplied> {
    let ask = async |args: &[&str]| named(git(folder, args, &[]).await);
    let staged = ask(&["diff", "--cached", "--name-only", "-z", "--no-renames", "HEAD"]).await?;
    if staged.is_empty() { return Ok(()); }
    let unlike = ask(&["diff", "--name-only", "-z", "--no-renames"]).await?;
    let only: Vec<String> = staged.intersection(&unlike).cloned().collect();
    if !only.is_empty() { return Err(NotApplied::InTheWay(only)); }
    let staged: Vec<&str> = staged.iter().map(String::as_str).collect();
    for some in staged.chunks(AT_ONCE) {
        super::pack::git_long(folder, &[&["--literal-pathspecs", "reset", "--quiet", "HEAD", "--"], some].concat()).await?;
    }
    Ok(())
}

/// Files Kuvo put here before, out of the way of an update.
pub(super) struct Aside {
    pub folder: PathBuf,
    pub into: PathBuf,
}

impl Aside {
    /// Moves `path` out of the way, and the folders it leaves empty. False, with the file where it
    /// was, if it isn't `digest`.
    pub fn take(&self, path: &str, digest: &str) -> io::Result<bool> {
        let (from, to) = (self.folder.join(path), self.into.join(path));
        if let Some(parent) = to.parent() { std::fs::create_dir_all(parent)?; }
        match std::fs::rename(&from, &to) {
            Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {
                std::fs::copy(&from, &to)?;
                std::fs::remove_file(&from)?;
            }
            moved => moved?,
        }
        // (Looked at once it's out of reach: an edit saved just before the move is seen.)
        if digest_of(&to).ok().as_deref() != Some(digest) {
            publish(&to, &from)?;
            return Ok(false);
        }
        for parent in Path::new(path).ancestors().skip(1).filter(|parent| !parent.as_os_str().is_empty()) {
            if std::fs::remove_dir(self.folder.join(parent)).is_err() { break; }
        }
        Ok(true)
    }

    pub fn has(&self, path: &str) -> bool { std::fs::symlink_metadata(self.into.join(path)).is_ok() }

    /// Puts each file back where there's nothing now. The paths of the others.
    fn give_back(&self) -> io::Result<BTreeSet<String>> {
        let (mut left, mut folders) = (BTreeSet::new(), vec![String::new()]);
        while let Some(within) = folders.pop() {
            let entries = match std::fs::read_dir(self.into.join(&within)) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                entries => entries?,
            };
            for entry in entries {
                let entry = entry?;
                let path = format!("{within}{}", entry.file_name().to_string_lossy());
                if entry.file_type()?.is_dir() {
                    folders.push(format!("{path}/"));
                } else if !place(&self.folder, &path, &entry.path())? {
                    left.insert(path);
                }
            }
        }
        Ok(left)
    }
}

/// Moves Kuvo's own file at `from` to `to`, only where there's nothing.
fn publish(from: &Path, to: &Path) -> io::Result<()> {
    match kuvo_os::files::publish_new_alone(from, to) {
        // (Another disk, or one that can't do that: written there, still only where there's nothing.)
        Err(_) if std::fs::symlink_metadata(to).is_err_and(|error| error.kind() == io::ErrorKind::NotFound) => {
            let mut out = File::create_new(to)?;
            io::copy(&mut File::open(from)?, &mut out)?;
            std::fs::set_permissions(to, std::fs::metadata(from)?.permissions())
        }
        done => done,
    }
}

/// Puts Kuvo's own file at `from` in the project as `path`, only where there's nothing: a file, a
/// link or a folder there stays, and a link is never written through. Whether it went in.
fn place(folder: &Path, path: &str, from: &Path) -> io::Result<bool> {
    let mut to = folder.to_owned();
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        to.push(part);
        if parts.peek().is_none() { break; }
        match std::fs::create_dir(&to) {
            Err(_) if std::fs::symlink_metadata(&to).is_ok() => {
                if !std::fs::symlink_metadata(&to)?.is_dir() { return Ok(false); }
            }
            made => made?,
        }
    }
    match publish(from, &to) {
        Err(_) if std::fs::symlink_metadata(&to).is_ok() => Ok(false),
        done => done.map(|()| true),
    }
}

/// [`place`]s a file of the source's. Whether it's there now (the same file counts).
pub(super) fn put_new(folder: &Path, path: &str, from: &Path, exec: bool) -> io::Result<bool> {
    kuvo_os::files::set_permission_bits(from, if exec { 0o755 } else { 0o644 })?;
    if place(folder, path, from)? { return Ok(true); }
    let to = folder.join(path);
    Ok(!behind_link(folder, path) && std::fs::symlink_metadata(&to).is_ok_and(|meta| meta.is_file()) && digest_of(&to)? == digest_of(from)?)
}

/// Whether a folder `path` is in is a link: what's there is somewhere else.
pub(super) fn behind_link(folder: &Path, path: &str) -> bool {
    Path::new(path).ancestors().skip(1).filter(|parent| !parent.as_os_str().is_empty())
        .any(|parent| std::fs::symlink_metadata(folder.join(parent)).is_ok_and(|meta| meta.is_symlink()))
}

/// Whether this computer has a branch `branch` with commits of its own that `head` hasn't, which
/// moving it there would drop. (The one checked out is where Kuvo put the copy, or it has changes
/// of its own.)
pub(super) async fn own_commits(folder: &Path, branch: &str, head: &str, placed: Option<&Placed>) -> bool {
    let full = format!("refs/heads/{branch}");
    if on_branch(folder).await.as_deref() == Some(branch) { return false; }
    let Some(tip) = git(folder, &["rev-parse", "--verify", "--quiet", &full], &[]).await else { return false };
    placed.is_none_or(|placed| placed.branches.get(branch) != Some(&tip))
        && git(folder, &["merge-base", "--is-ancestor", &tip, head], &[]).await.is_none()
}

/// The branch checked out, if one is.
pub(super) async fn on_branch(folder: &Path) -> Option<String> {
    git(folder, &["symbolic-ref", "--quiet", "HEAD"], &[]).await?.strip_prefix("refs/heads/").map(str::to_owned)
}

/// An update that's being written, kept in the placement's staging folder until it's recorded.
#[derive(Deserialize, Serialize)]
struct Writing {
    /// What was here before.
    from: Placed,
    /// The commit it goes to, and the source's own files on top, by digest.
    head: Option<String>,
    files: BTreeMap<String, String>,
}

pub(super) fn aside_in(staging: &Path) -> PathBuf { staging.join("aside") }

fn writing_in(staging: &Path) -> PathBuf { staging.join("writing.json") }

/// Notes that an update of `from` is about to be written.
pub(super) fn begin(staging: &Path, from: &Placed, head: Option<&str>, files: BTreeMap<String, String>) -> Result<(), String> {
    let writing = Writing { from: from.clone(), head: head.map(str::to_owned), files };
    std::fs::create_dir_all(staging).map_err(|error| error.to_string())?;
    let bytes = serde_json::to_vec(&writing).map_err(|error| error.to_string())?;
    kuvo_store::files::write_atomic(&writing_in(staging), &bytes).map_err(|error| error.to_string())
}

/// Whether an update was begun and is neither recorded nor mended: its files may be aside.
pub(super) fn cut_short(staging: &Path) -> bool { writing_in(staging).exists() }

/// The update begun is recorded, or mended.
pub(super) fn settled(staging: &Path) {
    let _ = std::fs::remove_file(writing_in(staging));
    let _ = std::fs::remove_dir_all(aside_in(staging));
}

/// Mends a copy whose update stopped partway: what Kuvo had moved aside goes back where there's
/// nothing now. What's here of Kuvo's own by then, to go on from: none where the project has moved
/// on since. Err, with everything still aside, where that couldn't be done now.
pub(super) async fn recover(staging: &Path, folder: &Path, placed: &Placed) -> Result<Option<Placed>, String> {
    let said = |error: io::Error| error.to_string();
    let Some(bytes) = kuvo_store::files::read(&writing_in(staging)).map_err(|error| error.to_string())? else { return Ok(None) };
    let Ok(writing) = serde_json::from_slice::<Writing>(&bytes) else { return Ok(None) };
    if writing.from != *placed { return Ok(None); }
    let is_git = folder.join(".git").exists();
    if is_git && let Some(head) = &writing.head { git_ended(folder, head, &writing_in(staging)).await?; }
    let aside = Aside { folder: folder.to_owned(), into: aside_in(staging) };
    let (aside, left) = tokio::task::spawn_blocking(move || aside.give_back().map(|left| (aside, left))).await
        .map_err(|error| error.to_string())?.map_err(said)?;
    let head = if is_git { git(folder, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await } else { None };
    if head != placed.head && head != writing.head { return Ok(None); }
    let (mut now, _) = here(folder, is_git).await?;
    // git was stopped at its own writing: some files are already as the commit it was going to has
    // them, or gone for it.
    let (mut moving, mut moved) = (BTreeSet::new(), BTreeSet::new());
    if let (Some(from), Some(to)) = (&head, &writing.head) && from != to {
        moving = named(git(folder, &["diff", "--name-only", "-z", "--no-renames", from, to], &[]).await)?;
        let changed: Vec<&String> = now.keys().filter(|path| moving.contains(*path)).collect();
        moved = as_committed(folder, to, &changed).await;
    }
    // git wrote a file as committed where Kuvo's edited one goes back.
    for path in &left {
        if let Some(digest) = placed.files.get(path) && writing.files.get(path) == Some(digest) && !now.contains_key(path) {
            std::fs::remove_file(folder.join(path)).map_err(said)?;
            if place(folder, path, &aside.into.join(path)).map_err(said)? { now.insert(path.clone(), digest.clone()); }
        }
    }
    let mut files = BTreeMap::new();
    for path in now.keys().chain(placed.files.keys()) {
        let (is, was, to) = (now.get(path), placed.files.get(path), writing.files.get(path));
        let changes = was != to;
        let kuvos = match is.map(String::as_str) {
            // (A committed file goes just before the source's own takes its place.)
            Some(DELETED) => moving.contains(path) || to.is_some() && changes,
            Some(_) => is == to || moved.contains(path),
            // As committed, or an uncommitted one that's gone.
            None => changes,
        };
        // (What Kuvo didn't do is measured against what it had put here.)
        if let Some(digest) = if kuvos { is } else { was } { files.insert(path.clone(), digest.clone()); }
    }
    Ok(Some(Placed { head, files, ..placed.clone() }))
}

/// Waits for the git Kuvo started for commit `head` before it stopped, and takes away the lock it
/// left if it was killed. `begun`: written just before it started.
async fn git_ended(folder: &Path, head: &str, begun: &Path) -> Result<(), String> {
    let found = head.to_owned();
    let (running, started) = tokio::task::spawn_blocking(move || {
        let table = kuvo_os::process::process_table()?;
        let started = table.iter().find(|row| row.pid == std::process::id()).and_then(|row| row.started_ms);
        let running: Vec<_> = table.into_iter().map(|row| row.identity).filter(|process| {
            process.command_line().ok().flatten().is_some_and(|line| {
                (line.names("git") || line.names("git.exe")) && line.args().iter().any(|arg| *arg == *found)
            })
        }).collect();
        io::Result::Ok((running, started))
    }).await.map_err(|error| error.to_string())?.map_err(|error| error.to_string())?;
    for process in running {
        let ended = process.watch_exit().map_err(|error| error.to_string())?;
        tokio::time::timeout(GIT_FOR, ended).await.map_err(|_| "git took too long")?.map_err(|error| error.to_string())?.map_err(|error| error.to_string())?;
    }
    let Some(own) = git(folder, &["rev-parse", "--absolute-git-dir"], &[]).await else { return Ok(()) };
    let lock = Path::new(&own).join("index.lock");
    let at = |path: &Path| std::fs::metadata(path).and_then(|meta| meta.modified()).ok();
    // (Only one made between the two is that git's: a newer one is somebody's at work now.)
    if let (Some(made), Some(begun), Some(started)) = (at(&lock), at(begun), started)
        && made >= begun && made < std::time::UNIX_EPOCH + std::time::Duration::from_millis(started)
    {
        std::fs::remove_file(&lock).map_err(|error| error.to_string())?;
    }
    Ok(())
}
