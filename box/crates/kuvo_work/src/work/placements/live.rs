//! Writing into a project's copy itself, where a session or the person may have files of their own.
//! git and Kuvo put a file only where there's nothing, or where there's one Kuvo put there and
//! nobody changed. What an update is about to do is kept in the placement's staging folder first,
//! so one that stops partway, Kuvo with it even, is mended ([`recover`]) and goes on.
//! What was moved aside is deleted only once it's known to be Kuvo's own file, unchanged ([`settle`]).

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use super::{
    model::Placed,
    pack::{DELETED, GIT_FOR, digest_of, git_long, here, named},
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
    /// These files are staged here with contents that are nowhere else. Nothing was changed.
    Staged(Vec<String>),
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
/// `args` say `--no-overwrite-ignore`: a file git ignores is a person's like any other. What's in a
/// submodule's folder is never its to move, whatever the person's settings say.
pub(super) async fn git_writing(folder: &Path, args: &[&str]) -> Result<(), NotApplied> {
    let output = safe::run(folder, &[&["-c", "submodule.recurse=false"], args].concat(), safe::Intent::Own, &[], GIT_FOR).await?;
    if output.status.success() { return Ok(()); }
    let said = String::from_utf8_lossy(&output.stderr);
    // (It lists them one to a line after a tab, in every language.)
    let named: Vec<String> = said.lines().filter_map(|line| line.strip_prefix('\t')).map(str::to_owned).collect();
    if !named.is_empty() { return Err(NotApplied::InTheWay(named)); }
    Err(NotApplied::Failed(said.trim().lines().last().unwrap_or("git failed").to_owned()))
}

/// Those of `paths` that are here just as commit `commit` has them. What's in them is compared, by
/// an index of its own made in `staging`: the project's index can say of a file not to look at it
/// (`--skip-worktree`, `--assume-unchanged`).
pub(super) async fn as_committed(folder: &Path, staging: &Path, commit: &str, paths: &[String]) -> Result<BTreeSet<String>, String> {
    let there: Vec<&str> = paths.iter().map(String::as_str)
        .filter(|path| !behind_link(folder, path) && std::fs::symlink_metadata(folder.join(path)).is_ok_and(|meta| !meta.is_dir())).collect();
    let mut same = BTreeSet::new();
    if there.is_empty() { return Ok(same); }
    std::fs::create_dir_all(staging).map_err(|error| error.to_string())?;
    let scratch = tempfile::Builder::new().prefix("index-").tempdir_in(staging).map_err(|error| error.to_string())?;
    let index = scratch.path().join("index").to_string_lossy().into_owned();
    let env = [("GIT_INDEX_FILE", index.as_str())];
    git(folder, &["read-tree", commit], &env).await.ok_or("git couldn't read the commit")?;
    for some in there.chunks(AT_ONCE) {
        let ask = async |args: &[&str]| named(git(folder, &[&["--literal-pathspecs"], args, &["--"], some].concat(), &env).await);
        // This private index already is the commit. Unlike diff --name-only
        // without index refresh, ls-files compares contents even without stats.
        let changed = ask(&["ls-files", "-z", "--modified"]).await?;
        same.extend(ask(&["ls-files", "-z", "--cached"]).await?.into_iter().filter(|path| !changed.contains(path)));
    }
    Ok(same)
}

/// The submodules commit `commit` has, by their folders.
pub(super) async fn submodules(folder: &Path, commit: &str) -> Result<BTreeSet<String>, String> {
    let tree = git(folder, &["ls-tree", "-r", "-z", commit], &[]).await.ok_or("git couldn't read the commit")?;
    // (`<mode> <type> <blob>`, a tab, the path.)
    Ok(tree.split('\0').filter_map(|line| line.strip_prefix("160000 ")?.split_once('\t')).map(|(_, path)| path.to_owned()).collect())
}

/// The submodules here with something in their folder that commit `head` hasn't any more. git takes
/// such a folder away with all that's in it where the commit has a file there.
pub(super) async fn submodules_in_the_way(folder: &Path, head: &str) -> Result<Vec<String>, String> {
    let mut here = submodules(folder, "HEAD").await?;
    if here.is_empty() { return Ok(Vec::new()); }
    let there = submodules(folder, head).await?;
    here.retain(|path| !there.contains(path) && std::fs::read_dir(folder.join(path)).is_ok_and(|mut entries| entries.next().is_some()));
    Ok(here.into_iter().collect())
}

/// `paths`, in the way of commit `head`: those that are the person's, then the others with their
/// digests. The others are as Kuvo put them here, or the same as the commit has them.
pub(super) async fn sorted_out(folder: &Path, staging: &Path, head: &str, placed: Option<&Placed>, paths: &[String]) -> Result<(Vec<String>, Vec<(String, String)>), String> {
    // (Read before they're compared: what's moved aside later has to be this still.)
    let digests: Vec<Option<String>> = paths.iter().map(|path| {
        let at = folder.join(path);
        std::fs::symlink_metadata(&at).is_ok_and(|meta| meta.is_file()).then(|| digest_of(&at).ok()).flatten()
    }).collect();
    let same = as_committed(folder, staging, head, paths).await?;
    let (mut persons, mut kuvos) = (Vec::new(), Vec::new());
    for (path, digest) in paths.iter().zip(digests) {
        let put = placed.and_then(|placed| placed.files.get(path).or_else(|| placed.env_files.get(path)));
        match digest {
            Some(digest) if same.contains(path) || put == Some(&digest) => kuvos.push((path.clone(), digest)),
            _ => persons.push(path.clone()),
        }
    }
    Ok((persons, kuvos))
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
pub(super) async fn unstage(folder: &Path, staging: &Path) -> Result<(), NotApplied> {
    let ask = async |args: &[&str]| named(git(folder, args, &[]).await);
    let staged = ask(&["diff", "--cached", "--name-only", "-z", "--no-renames", "HEAD"]).await?;
    if staged.is_empty() { return Ok(()); }
    let kept = ask(&["ls-files", "-z", "--cached"]).await?;
    let kept: Vec<String> = staged.intersection(&kept).cloned().collect();
    let index = git_long(folder, &["write-tree"]).await?;
    let same = as_committed(folder, staging, &index, &kept).await?;
    let only: Vec<String> = kept.into_iter().filter(|path| !same.contains(path)).collect();
    if !only.is_empty() { return Err(NotApplied::Staged(only)); }
    let staged: Vec<&str> = staged.iter().map(String::as_str).collect();
    for some in staged.chunks(AT_ONCE) {
        git_long(folder, &[&["--literal-pathspecs", "reset", "--quiet", "HEAD", "--"], some].concat()).await?;
    }
    Ok(())
}

/// Files Kuvo put here before, out of the way of an update. Each is in a folder named for the
/// digest it has to have, so whoever finds it later can tell whether it's Kuvo's or the person's.
pub(super) struct Aside {
    pub folder: PathBuf,
    pub into: PathBuf,
}

/// A file that's aside.
struct Held {
    path: String,
    /// Kuvo's own, as it was put here.
    own: bool,
    at: PathBuf,
}

impl Aside {
    /// Where `path` is once it's aside.
    pub fn at(&self, path: &str, digest: &str) -> PathBuf { self.into.join(digest).join(path) }

    /// Moves `path` out of the way, and the folders it leaves empty. False, with the file where it
    /// was, if it isn't `digest`. Err: it may be aside still.
    pub fn take(&self, path: &str, digest: &str) -> io::Result<bool> {
        if behind_link(&self.folder, path) { return Ok(false); }
        let (from, to) = (self.folder.join(path), self.at(path, digest));
        let is = |at: &Path| std::fs::symlink_metadata(at).is_ok_and(|meta| meta.is_file()) && digest_of(at).is_ok_and(|now| now == digest);
        // (Never over an edit that's there from before.)
        if std::fs::symlink_metadata(&to).is_ok() && !is(&to) { return Ok(false); }
        if let Some(parent) = to.parent() { std::fs::create_dir_all(parent)?; }
        match std::fs::rename(&from, &to) {
            Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {
                if !is(&from) { return Ok(false); }
                std::fs::copy(&from, &to)?;
                if !is(&to) || !is(&from) { return Ok(false); }
                std::fs::remove_file(&from)?;
            }
            moved => moved?,
        }
        // (Looked at once it's out of reach: an edit saved just before the move is seen.)
        if !is(&to) {
            publish(&to, &from)?;
            return Ok(false);
        }
        for parent in Path::new(path).ancestors().skip(1).filter(|parent| !parent.as_os_str().is_empty()) {
            if std::fs::remove_dir(self.folder.join(parent)).is_err() { break; }
        }
        Ok(true)
    }

    /// Everything that's aside, the person's first.
    fn held(&self) -> io::Result<Vec<Held>> {
        let mut held = Vec::new();
        for (path, at) in files_in(&self.into)? {
            let (digest, path) = path.split_once('/').unwrap_or(("", &path));
            let own = std::fs::symlink_metadata(&at)?.is_file() && digest_of(&at)? == digest;
            if !own && desktops(path) { continue; }
            held.push(Held { path: path.to_owned(), own, at });
        }
        held.sort_by(|a, b| (a.own, &a.path).cmp(&(b.own, &b.path)));
        Ok(held)
    }

    /// Puts each file back where there's nothing now. The others.
    fn give_back(&self) -> io::Result<Vec<Held>> {
        let mut left = Vec::new();
        for held in self.held()? {
            if !place(&self.folder, &held.path, &held.at)? { left.push(held); }
        }
        Ok(left)
    }
}

/// Every file and link in `folder` and the folders in it: its path from there, and in full.
fn files_in(folder: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    let (mut files, mut folders) = (Vec::new(), vec![(folder.to_owned(), String::new())]);
    while let Some((folder, within)) = folders.pop() {
        let entries = match std::fs::read_dir(&folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            entries => entries?,
        };
        for entry in entries {
            let entry = entry?;
            let path = format!("{within}{}", entry.file_name().to_string_lossy());
            if entry.file_type()?.is_dir() { folders.push((entry.path(), format!("{path}/"))); } else { files.push((path, entry.path())); }
        }
    }
    Ok(files)
}

/// Whether a file is one a file browser leaves in a folder it shows.
fn desktops(path: &str) -> bool {
    matches!(path.rsplit('/').next(), Some(".DS_Store" | "desktop.ini" | "Thumbs.db"))
}

/// Moves the file at `from` to `to`, only where there's nothing.
fn publish(from: &Path, to: &Path) -> io::Result<()> {
    match kuvo_os::files::publish_new_alone(from, to) {
        // (Another disk, or one that can't do that: written there, still only where there's nothing.)
        Err(_) if std::fs::symlink_metadata(to).is_err_and(|error| error.kind() == io::ErrorKind::NotFound) => {
            let mut out = File::create_new(to)?;
            let copied = File::open(from).and_then(|mut from| io::copy(&mut from, &mut out)).and_then(|_| out.sync_all())
                .and_then(|()| std::fs::set_permissions(to, std::fs::metadata(from)?.permissions()));
            if copied.is_err() { let _ = std::fs::remove_file(to); }
            copied?;
        }
        done => done?,
    }
    match std::fs::remove_file(from) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Puts Kuvo's own file at `from` in the project as `path`, only where there's nothing: a file, a
/// link or a folder there stays, and a link is never written through. Whether it went in.
pub(super) fn place(folder: &Path, path: &str, from: &Path) -> io::Result<bool> {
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

/// Puts the copy, at `head` and on no branch, on `branch`, which moves there from where Kuvo left it
/// (`left`), or is made. It stays on none where this computer has commits of its own on that
/// branch, or has it checked out in another worktree. False where a commit was made here meanwhile:
/// the copy stays at that.
pub(super) async fn follow(folder: &Path, branch: &str, head: &str, left: &BTreeMap<String, String>) -> bool {
    let full = format!("refs/heads/{branch}");
    let tip = tip_of(folder, &full).await;
    if let Some(tip) = &tip && left.get(branch) != Some(tip) && git(folder, &["merge-base", "--is-ancestor", tip, head], &[]).await.is_none() { return true; }
    if git(folder, &["for-each-ref", "--format=%(worktreepath)", &full], &[]).await.is_none_or(|elsewhere| !elsewhere.is_empty()) { return true; }
    // (Only from the commit looked at: one made there since stays.)
    let from = tip.unwrap_or_else(|| "0".repeat(head.len()));
    if git(folder, &["update-ref", "-m", "kuvo: updated", &full, head, &from], &[]).await.is_none() { return true; }
    if tip_of(folder, "HEAD").await.as_deref() != Some(head) { return false; }
    if git(folder, &["symbolic-ref", "-m", "kuvo: updated", "HEAD", &full], &[]).await.is_none() { return true; }
    // (Where it was until then: a commit made in that moment is on no branch, so it's gone back to.)
    let Some(last) = tip_of(folder, "HEAD@{1}").await.filter(|last| last != head) else { return true };
    let _ = git(folder, &["update-ref", "--no-deref", "-m", "kuvo: gone back", "HEAD", &last], &[]).await;
    false
}

async fn tip_of(folder: &Path, name: &str) -> Option<String> { git(folder, &["rev-parse", "--verify", "--quiet", name], &[]).await }

/// Whether a commit was made here after the copy was seen at `was` (on `branch`, if any), before or
/// just after it was taken to `head`. The copy is at that commit then.
pub(super) async fn committed_since(folder: &Path, branch: Option<&str>, was: &str, head: &str) -> Result<bool, NotApplied> {
    if tip_of(folder, "HEAD").await.as_deref() != Some(head) { return Ok(true); }
    let last = match branch {
        Some(branch) => tip_of(folder, &format!("refs/heads/{branch}")).await,
        None => tip_of(folder, "HEAD@{1}").await,
    };
    let Some(last) = last.filter(|last| last != was) else { return Ok(false) };
    let to: &[&str] = match &branch { Some(branch) => &[branch, "--"], None => &["--detach", &last] };
    git_writing(folder, &[&["checkout", "--quiet", "--no-overwrite-ignore"], to].concat()).await?;
    Ok(true)
}

/// The branch checked out, if one is.
pub(super) async fn on_branch(folder: &Path) -> Option<String> {
    git(folder, &["symbolic-ref", "--quiet", "HEAD"], &[]).await?.strip_prefix("refs/heads/").map(str::to_owned)
}

/// An update that's being written, kept in the placement's staging folder until it's recorded.
#[derive(Deserialize, Serialize)]
struct Writing {
    /// What was here before, and the branch it was on.
    from: Placed,
    #[serde(default)]
    branch: Option<String>,
    /// The commit it goes to, and the source's own files on top, by digest.
    head: Option<String>,
    files: BTreeMap<String, String>,
    /// What's here now that it's in, or mended: once that's recorded, only what's aside is left.
    #[serde(default)]
    then: Option<Placed>,
}

const UNFINISHED: &str = "An update that stopped partway isn't finished.";

pub(super) fn aside_in(staging: &Path) -> PathBuf { staging.join("aside") }

fn writing_in(staging: &Path) -> PathBuf { staging.join("writing.json") }

/// The update that was begun. None: what's noted of it makes no sense.
fn begun(staging: &Path) -> Result<Option<Writing>, String> {
    let bytes = kuvo_store::files::read(&writing_in(staging)).map_err(|error| error.to_string())?;
    Ok(bytes.and_then(|bytes| serde_json::from_slice(&bytes).ok()))
}

fn note(staging: &Path, writing: &Writing) -> Result<(), String> {
    let bytes = serde_json::to_vec(writing).map_err(|error| error.to_string())?;
    kuvo_store::files::write_atomic(&writing_in(staging), &bytes).map_err(|error| error.to_string())
}

/// Notes that an update of `from` is about to be written. Never over one that isn't finished.
pub(super) async fn begin(staging: &Path, folder: &Path, from: &Placed, head: Option<&str>, files: BTreeMap<String, String>) -> Result<(), String> {
    if cut_short(staging) { return Err(UNFINISHED.into()); }
    std::fs::create_dir_all(staging).map_err(|error| error.to_string())?;
    note(staging, &Writing { from: from.clone(), branch: on_branch(folder).await, head: head.map(str::to_owned), files, then: None })
}

/// Notes what's here now, just before that's recorded.
pub(super) fn ended(staging: &Path, then: &Placed) -> Result<(), String> {
    if !cut_short(staging) { return Ok(()); }
    note(staging, &Writing { then: Some(then.clone()), ..begun(staging)?.ok_or(UNFINISHED)? })
}

/// Whether an update was begun and is neither recorded nor mended: its files may be aside.
pub(super) fn cut_short(staging: &Path) -> bool { std::fs::symlink_metadata(writing_in(staging)).is_ok() }

/// The update begun is recorded, or mended. What's still aside goes where it's Kuvo's own, unchanged;
/// what isn't is the person's, and is kept in a folder of its own in `kept`. Err: something is aside
/// still, and so is the note of it.
pub(super) fn settle(staging: &Path, kept: &Path) -> io::Result<()> {
    if !cut_short(staging) { return Ok(()); }
    let aside = Aside { folder: PathBuf::new(), into: aside_in(staging) };
    let mut into = None;
    for held in aside.held()?.into_iter().filter(|held| !held.own) {
        let into = match &into {
            Some(into) => into,
            None => into.insert(new_folder_in(kept)?),
        };
        let to = into.join(&held.path);
        if let Some(parent) = to.parent() { std::fs::create_dir_all(parent)?; }
        publish(&held.at, &to)?;
    }
    match std::fs::remove_dir_all(&aside.into) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    std::fs::remove_file(writing_in(staging))
}

fn new_folder_in(kept: &Path) -> io::Result<PathBuf> {
    std::fs::create_dir_all(kept)?;
    for n in 1..=u32::MAX {
        let folder = kept.join(n.to_string());
        match std::fs::create_dir(&folder) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            made => return made.map(|()| folder),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// Files of the person's that aren't in their place, by the folder they're in: those kept in `kept`,
/// and those aside in an update that isn't finished.
pub(super) fn out_of_place(staging: Option<&Path>, kept: &Path) -> Vec<(PathBuf, Vec<String>)> {
    let mut found = Vec::new();
    for folder in std::fs::read_dir(kept).into_iter().flatten().flatten().map(|entry| entry.path()) {
        let files = files_in(&folder).unwrap_or_default().into_iter().map(|(path, _)| path).filter(|path| !desktops(path)).collect();
        found.push((folder, files));
    }
    if let Some(staging) = staging.filter(|staging| cut_short(staging)) {
        let aside = Aside { folder: PathBuf::new(), into: aside_in(staging) };
        // (Once it's in, or mended, Kuvo's own there are only waiting to go.)
        let over = begun(staging).is_ok_and(|writing| writing.is_some_and(|writing| writing.then.is_some()));
        let files = aside.held().unwrap_or_default().into_iter().filter(|held| !over || !held.own).map(|held| held.path).collect();
        found.push((aside.into, files));
    }
    found.retain(|(_, files): &(PathBuf, Vec<String>)| !files.is_empty());
    for (_, files) in &mut found { files.sort(); }
    found.sort();
    found
}

/// Mends a copy whose update stopped partway: what Kuvo had moved aside goes back where there's
/// nothing now. What's here of Kuvo's own by then, to go on from: none where that's recorded, or the
/// project has moved on since. Err, with everything still aside, where that couldn't be done now.
pub(super) async fn recover(staging: &Path, folder: &Path, placed: &Placed) -> Result<Option<Placed>, String> {
    let said = |error: io::Error| error.to_string();
    let writing = begun(staging)?.filter(|writing| {
        writing.then.as_ref() == Some(placed) || (&writing.from.head, &writing.from.files) == (&placed.head, &placed.files)
    });
    let Some(writing) = writing else {
        // (A note that can't be read, or isn't of this copy, can't say whose the files aside are:
        // they stay until the person took them.)
        return if (Aside { folder: folder.to_owned(), into: aside_in(staging) }).held().map_err(said)?.is_empty() { Ok(None) } else { Err(UNFINISHED.into()) };
    };
    if writing.then.as_ref() == Some(placed) { return Ok(None); }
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
        let changed: Vec<String> = now.keys().filter(|path| moving.contains(*path)).cloned().collect();
        moved = as_committed(folder, staging, to, &changed).await?;
    }
    // git wrote a file as committed where Kuvo's edited one goes back.
    for held in left.iter().filter(|held| held.own) {
        let (path, Some(digest), Some(head)) = (&held.path, placed.files.get(&held.path), &head) else { continue };
        if writing.files.get(path) != Some(digest) || aside.at(path, digest) != held.at || now.contains_key(path) || behind_link(folder, path) { continue; }
        let Ok(is) = digest_of(&folder.join(path)) else { continue };
        if as_committed(folder, staging, head, std::slice::from_ref(path)).await?.contains(path)
            && aside.take(path, &is).map_err(said)?
            && place(folder, path, &held.at).map_err(said)?
        {
            now.insert(path.clone(), digest.clone());
        }
    }
    // (git doesn't name a file that's as committed, nor one it was told not to look at.)
    let unnamed: Vec<String> = placed.files.keys().filter(|path| !now.contains_key(*path)).cloned().collect();
    let committed = match &head { Some(head) => as_committed(folder, staging, head, &unnamed).await?, None => BTreeSet::new() };
    let mut files = BTreeMap::new();
    for path in now.keys().chain(placed.files.keys()) {
        let (is, was, to) = (now.get(path), placed.files.get(path), writing.files.get(path));
        let changes = was != to;
        let kuvos = match is.map(String::as_str) {
            // (A committed file goes just before the source's own takes its place.)
            Some(DELETED) => moving.contains(path) || to.is_some() && changes,
            Some(_) => is == to || moved.contains(path),
            // As committed, or an uncommitted one that's gone.
            None => changes && (committed.contains(path) || std::fs::symlink_metadata(folder.join(path)).is_err()),
        };
        // (What Kuvo didn't do is measured against what it had put here.)
        if let Some(digest) = if kuvos { is } else { was } { files.insert(path.clone(), digest.clone()); }
    }
    let mut branches = placed.branches.clone();
    if head != placed.head && let (Some(branch), Some(was)) = (writing.branch, &placed.head) && on_branch(folder).await.as_ref() != Some(&branch) {
        branches.insert(branch, was.clone());
    }
    Ok(Some(Placed { head, files, branches, ..placed.clone() }))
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
