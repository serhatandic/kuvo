//! Bringing a worktree back as it was.

use super::{
    Git, folder,
    keep::{FILES, LOG, Note, copy, place as named, writable},
    objects::RestoreError,
    on_own_thread,
    survey::Kind,
};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

/// What to bring back.
pub(crate) struct Back<'a> {
    pub(crate) pin: String,
    pub(crate) home: &'a Path,
    pub(crate) project: &'a Path,
    pub(crate) root: &'a Path,
    /// Made here first, beside `root`, and moved there when it's whole.
    pub(crate) aside: &'a Path,
    pub(crate) head: &'a str,
    pub(crate) on: Option<&'a str>,
    /// The commit with its changes; none for one put away long ago without any.
    pub(crate) commit: Option<&'a str>,
    /// Kuvo's folder and its name there; none for one put away by an older Kuvo.
    pub(crate) kept: Option<(&'a Path, &'a str)>,
    /// What marks it as Kuvo's from now on.
    pub(crate) mark: &'a str,
    /// What marked it before.
    pub(crate) marked: Option<&'a str>,
}

/// How it came back.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Came {
    /// Why it isn't on its branch, where it was on one.
    pub(crate) off_branch: Option<String>,
    /// What isn't there: installed packages and build output.
    pub(crate) left_out: Vec<String>,
    /// What Git ignored in it was kept in Kuvo's folder and isn't there any more: a backup doesn't
    /// hold it.
    pub(crate) without_ignored: bool,
}

/// Make it beside its place. A failed try never overwrites another checkout.
pub(crate) async fn make(git: Git, back: &Back<'_>) -> Result<Came, String> {
    if !back.project.is_dir() {
        return Err("Its project’s folder is gone, so its files can’t come back. They’re kept.".into());
    }
    free(back.root)?;
    if let Some((home, id)) = back.kept {
        let kept = folder(home, id);
        if !gone(&kept) {
            Note::read(&kept).map_err(|_| "Its kept files couldn’t be put back. They’re still kept.".to_owned())?;
        }
    }
    let store = super::Store::new(back.home, back.project, &back.pin);
    let objects = store.reading().map_err(failed)?;
    for commit in [Some(back.head), back.commit].into_iter().flatten() {
        git.saved(back.project, &["cat-file", "-e", &format!("{commit}^{{commit}}")], &objects)
            .await
            .map_err(|_| MISSING_COMMITS.to_owned())?;
    }
    if let Some(commit) = back.commit {
        store.restore(git, commit, back.head).await.map_err(|error| match error {
            RestoreError::MissingCommits => MISSING_COMMITS.to_owned(),
            RestoreError::Failed(error) => failed(error),
        })?;
    }
    // Avoid starting another partial checkout on a full disk. Git first
    // checks out HEAD, then applies the saved tree and the verbatim copies.
    if let Some(parent) = back.root.parent()
        && let Ok(free) = kuvo_os::platform::available_space(parent)
    {
        let extra = back.kept.and_then(|(home, id)| super::allocated(&folder(home, id)).ok()).unwrap_or_default();
        for commit in [Some(back.head), back.commit].into_iter().flatten() {
            let tree = git.saved(back.project, &["ls-tree", "-rlz", commit], &objects).await.map_err(failed)?;
            let total = tree.split(|b| *b == 0).filter_map(|row| {
                let meta = row.split(|b| *b == b'\t').next()?;
                std::str::from_utf8(meta).ok()?.split_whitespace().nth(3)?.parse::<u64>().ok()
            }).fold(0u64, u64::saturating_add);
            if total.saturating_add(extra) > free { return Err(failed("No space left".into())); }
        }
    }
    fill(git, back, &objects).await
}

/// An interrupted fill has no ready mark. Never force removal: even an
/// ignored file, changed index, local commit or doubtful state keeps it.
/// Detaching its HEAD frees the branch without touching the index or files.
pub(crate) async fn interrupted(git: Git, project: &Path, aside: &Path, mark: &str, head: &str) -> Result<(), String> {
    if gone(aside) { return Ok(()); }
    let Some(dir) = super::gitdir_of(git, project, aside).await else { return Ok(()) };
    if kuvo_engine::mark(&dir).map_err(|e| e.to_string())?.as_deref() != Some(mark) {
        return Ok(());
    }
    let current = git.text(aside, &["rev-parse", "--verify", "HEAD"]).await?;
    if current == head && pristine(git, project, aside).await
        && git.own(project, &["worktree", "remove", &aside.to_string_lossy()]).await.is_ok()
    {
        return Ok(());
    }
    detach(git, aside, &current).await
}

/// Point the original registration at the surviving edits. The saved
/// version can then return on its branch without sharing this index.
pub(in crate::git) async fn keep_aside(git: Git, project: &Path, root: &Path, aside: &Path, mark: &str) -> Result<(), String> {
    finish_move(git, project, root, aside, mark).await?;
    if let Ok(state) = super::state(git, project, aside).await {
        detach(git, aside, &state.head).await?;
    }
    Ok(())
}

async fn detach(git: Git, aside: &Path, current: &str) -> Result<(), String> {
    if git.own(aside, &["symbolic-ref", "-q", "HEAD"]).await.is_ok() {
        git.write(aside, &["update-ref", "--no-deref", "HEAD", current, current], &super::BY_KUVO).await?;
    }
    Ok(())
}

async fn pristine(git: Git, project: &Path, aside: &Path) -> bool {
    let Ok(state) = super::state(git, project, aside).await else { return false };
    if !super::unnamed(git, aside, &state).await.is_ok_and(|ids| ids.is_empty())
        || !git.own(aside, &["status", "--porcelain", "--ignored", "--untracked-files=all"]).await.is_ok_and(|s| s.is_empty())
    {
        return false;
    }
    // Git's clean filters can hide edits, even under a clean status. Compare
    // plain bytes to the actual blobs before trusting a disposable checkout.
    let Ok(tree) = git.own(aside, &["ls-tree", "-r", "-z", "HEAD"]).await else { return false };
    let Ok(survey) = super::survey(git, aside, std::time::SystemTime::now()).await else { return false };
    if !survey.left_out.is_empty() { return false; }
    let mut entries = survey.entries;
    let mut paths = Vec::new();
    let mut expected = Vec::new();
    for entry in tree.split(|c| *c == 0).filter(|entry| !entry.is_empty()) {
        let Ok(entry) = std::str::from_utf8(entry) else { return false };
        let Some((meta, path)) = entry.split_once('\t') else { return false };
        let Some(hash) = meta.strip_prefix("100644 blob ").or_else(|| meta.strip_prefix("100755 blob ")) else { return false };
        let file = Path::new(path);
        if !entries.remove(file).is_some_and(|entry| entry.kind == Kind::File) { return false; }
        for folder in file.ancestors().skip(1) { entries.remove(folder); }
        paths.push(path);
        expected.push(hash);
    }
    if !entries.is_empty() { return false; }
    for (batch, hashes) in paths.chunks(32).zip(expected.chunks(32)) {
        let args = [&["hash-object", "--no-filters", "--"][..], batch].concat();
        let Ok(found) = git.text(aside, &args).await else { return false };
        if !found.lines().eq(hashes.iter().copied()) { return false; }
    }
    true
}

/// Never erase a prepared checkout on failure. The recorded move can resume.
pub(crate) async fn place(git: Git, project: &Path, aside: &Path, root: &Path, mark: &str) -> Result<(), String> {
    free(root)?;
    let gitdir = super::gitdir_of(git, project, aside).await.ok_or_else(|| failed(String::new()))?;
    if kuvo_engine::mark(&gitdir).ok().flatten().as_deref() != Some(mark) {
        return Err(failed(String::new()));
    }
    let _ = fs::remove_dir(root);
    let (from, to) = (aside.to_string_lossy(), root.to_string_lossy());
    git.write(project, &["worktree", "move", &from, &to], &[]).await.map_err(failed)?;
    finish_move(git, project, aside, root, mark).await
}

pub(crate) async fn finish_move(git: Git, project: &Path, aside: &Path, root: &Path, mark: &str) -> Result<(), String> {
    let gitdir = super::survey::moved(git, project, aside, root, mark).await.ok_or_else(|| failed(String::new()))?;
    let root = root.to_owned();
    on_own_thread(git.low, move || flush_move(&root, &gitdir)).await.and_then(|done| done)
        .map_err(|error| failed(error.to_string()))
}

/// The new name of a worktree that was moved, on the disk with what Git wrote about it.
fn flush_move(root: &Path, gitdir: &Path) -> io::Result<()> {
    let flush = kuvo_store::files::sync_file_through;
    flush(&root.join(".git"), kuvo_os::files::parent(root)?)?;
    flush(&gitdir.join("gitdir"), kuvo_os::files::parent(gitdir)?)
}

/// Nothing else is where it goes.
pub(crate) fn free(root: &Path) -> Result<(), String> {
    if holds_something(root) {
        return Err(format!("Something else is in its folder now ({}), so its files can’t come back. They’re kept.", root.display()));
    }
    Ok(())
}

const MISSING_COMMITS: &str = "Its commits aren’t in the project any more. Its saved files are kept.";

fn failed(error: String) -> String {
    if error.contains("No space left") || error.contains("not enough space") {
        "There isn’t enough free space to bring its files back. They’re kept.".to_owned()
    } else {
        "Git couldn’t make its folder again. Its files are kept.".to_owned()
    }
}

/// What isn't in the worktree put away as `id` when it comes back.
pub(crate) fn lacks(home: &Path, id: &str) -> Came {
    let from = folder(home, id);
    let left_out = Note::read(&from).map(|note| note.left_out).unwrap_or_default();
    Came { off_branch: None, left_out, without_ignored: gone(&from) }
}

fn gone(folder: &Path) -> bool {
    fs::symlink_metadata(folder).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

fn holds_something(root: &Path) -> bool {
    match fs::read_dir(root) {
        Ok(mut entries) => entries.next().is_some(),
        Err(error) => error.kind() != io::ErrorKind::NotFound,
    }
}

/// What allows the live index to go. Only an agreed deletion has
/// no saved tree. A checkout digest can have been taken after the pack.
pub(in crate::git) enum Index {
    Saved { tree: String, objects: String },
    AgreedDeletion,
}

/// Check the staged tree at the point that destroys the registration,
/// whether called from put-away, restart recovery or a return.
pub(in crate::git) async fn unregister(
    git: Git, project: &Path, root: &Path, mark: Option<&str>, index: Index,
) -> Result<(), String> {
    let Some(mark) = mark else { return Ok(()) };
    let Some(dir) = super::registered(git, project, root).await else { return Ok(()) };
    if !kuvo_engine::mark(&dir).is_ok_and(|found| found.as_deref() == Some(mark)) {
        return Ok(());
    }
    super::underway(&dir).map_err(|why| why.why)?;
    if let Index::Saved { tree, objects } = index
        && !gone(&dir.join("index"))
        && !same_index(git, project, &dir, &tree, &objects).await
    {
        return Err("Its staged files changed while it was away. Both copies are kept.".to_owned());
    }
    if gone(root) {
        git.own(project, &["worktree", "remove", "--force", &root.to_string_lossy()]).await?;
    }
    Ok(())
}

/// Deletes a folder and all in it, also what's marked read-only.
pub(crate) fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Ok(()) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(_) => {}
    }
    let mut folders = vec![path.to_owned()];
    while let Some(at) = folders.pop() {
        writable(&at)?;
        for entry in fs::read_dir(&at)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                folders.push(entry.path());
            } else if cfg!(windows) {
                let _ = writable(&entry.path());
            }
        }
    }
    fs::remove_dir_all(path)
}

/// The branch it can be on again, or why it can't.
async fn branch(git: Git, back: &Back<'_>) -> Result<Option<(String, bool)>, String> {
    let Some(name) = back.on else { return Ok(None) };
    let full = format!("refs/heads/{name}");
    let now = git.text(back.project, &["rev-parse", "--verify", "--quiet", &full]).await.ok();
    match now {
        None => Ok(Some((name.to_owned(), false))),
        Some(now) if now != back.head => Err(format!("The branch {name} has moved on since then")),
        Some(_) => {
            let listed = git.own(back.project, &["worktree", "list", "--porcelain"]).await?;
            let listed = String::from_utf8_lossy(&listed);
            let mut at = "";
            for line in listed.lines() {
                if let Some(path) = line.strip_prefix("worktree ") {
                    at = path;
                } else if line.strip_prefix("branch ") == Some(&full) && Path::new(at) != back.root {
                    return Err(format!("The branch {name} is checked out in {at} now"));
                }
            }
            Ok(Some((name.to_owned(), true)))
        }
    }
}

/// The checkout and the index live in different folders. A surviving
/// checkout alone cannot stand in for the saved staged tree.
pub(in crate::git) async fn same_index(
    git: Git, project: &Path, gitdir: &Path, expected: &str, objects: &str,
) -> bool {
    let path = gitdir.join("index");
    let Some(index) = path.to_str() else { return false };
    if !fs::symlink_metadata(&path).is_ok_and(|info| info.is_file()) { return false; }
    git.run(project, &["diff", "--cached", "--quiet", expected], super::Intent::Own,
        &[("GIT_INDEX_FILE", index), ("GIT_ALTERNATE_OBJECT_DIRECTORIES", objects), ("GIT_NO_LAZY_FETCH", "1")])
        .await.is_ok()
}

async fn fill(git: Git, back: &Back<'_>, objects: &str) -> Result<Came, String> {
    let mut came = Came::default();
    // A beta may have saved only HEAD, with no separate staged parent.
    let tree = match (back.commit, back.kept) {
        (Some(commit), Some(_)) => format!("{commit}^2^{{tree}}"),
        _ => back.head.to_owned(),
    };
    let index = Index::Saved { tree, objects: objects.to_owned() };
    unregister(git, back.project, back.root, back.marked, index).await?;
    let aside = back.aside.to_string_lossy();
    let on = branch(git, back).await.unwrap_or_else(|why| {
        came.off_branch = Some(why);
        None
    });
    // A stop inside Git before the mark is written must never reserve a branch.
    git.files(back.project, &["worktree", "add", "--detach", &aside, back.head], &[]).await.map_err(failed)?;
    let gitdir = git.text(back.aside, &["rev-parse", "--absolute-git-dir"]).await.map(PathBuf::from).map_err(failed)?;
    kuvo_engine::set_mark(&gitdir, back.mark).map_err(|error| failed(error.to_string()))?;
    if let Some((name, exists)) = &on {
        let args: &[&str] = if *exists {
            &["checkout", "--no-guess", name]
        } else {
            &["checkout", "-b", name, back.head]
        };
        if git.files(back.aside, args, &[]).await.is_err() {
            came.off_branch = Some(if *exists {
                format!("Git can’t use the branch {name} here now")
            } else {
                format!("The branch {name} is gone and can’t be made again")
            });
        }
        if git.text(back.aside, &["rev-parse", "HEAD"]).await.map_err(failed)? != back.head {
            return Err(failed(String::new()));
        }
    }
    if let Some(commit) = back.commit {
        let env = [("GIT_ALTERNATE_OBJECT_DIRECTORIES", objects)];
        git.files(back.aside, &["read-tree", "-m", "-u", "HEAD", commit], &env).await.map_err(failed)?;
        // (An older Kuvo kept only one parent: what was staged isn't known apart.)
        let staged = match back.kept {
            Some(_) => format!("{commit}^2^{{tree}}"),
            None => "HEAD".to_owned(),
        };
        git.files(back.aside, &["read-tree", "-m", &staged], &env).await.map_err(failed)?;
    }
    let from = back.kept.map(|(home, id)| folder(home, id));
    came.without_ignored = from.as_deref().is_some_and(gone);
    if let Some(from) = from.filter(|_| !came.without_ignored) {
        let gitdir = gitdir.clone();
        let aside = back.aside.to_owned();
        came.left_out = on_own_thread(git.low, move || put_back(&from, &aside, &gitdir))
            .await
            .and_then(|done| done)
            .map_err(|error| {
                if error.kind() == io::ErrorKind::StorageFull {
                    failed("No space left".into())
                } else {
                    "Its kept files couldn’t be put back. They’re still kept.".to_owned()
                }
            })?;
    }
    // (Not whether it succeeds: it says so too where a file needs a look.)
    let _ = git.files(back.aside, &["update-index", "-q", "--refresh"], &[]).await;
    // (On the disk before what was kept goes.)
    let made = back.aside.to_owned();
    on_own_thread(git.low, move || {
        // The index, HEAD and reflog can be on another volume entirely.
        kuvo_store::files::sync_tree(&gitdir, kuvo_os::files::parent(&gitdir)?)?;
        kuvo_store::files::sync_large_tree(&made, kuvo_os::files::parent(&made)?)
    })
        .await
        .and_then(|done| done)
        .map_err(|error| failed(error.to_string()))?;
    Ok(came)
}

/// What Git didn't hold, and the permissions. What's left out.
fn put_back(from: &Path, root: &Path, gitdir: &Path) -> io::Result<Vec<String>> {
    let note = Note::read(from)?;
    let files = from.join(FILES);
    let mut folders = vec![PathBuf::new()];
    while let Some(at) = folders.pop() {
        for entry in fs::read_dir(files.join(&at))? {
            let entry = entry?;
            let place = at.join(entry.file_name());
            let kind = entry.file_type()?;
            let kind = if kind.is_dir() {
                folders.push(place.clone());
                Kind::Folder
            } else if kind.is_symlink() {
                Kind::Link
            } else {
                Kind::File
            };
            copy(&entry.path(), &root.join(&place), kind)?;
        }
    }
    match fs::create_dir_all(gitdir.join("logs")).and_then(|()| fs::copy(from.join(LOG), gitdir.join("logs/HEAD"))) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    set_modes(root, &note.modes)?;
    Ok(note.left_out)
}

/// Innermost first: a folder can be one nothing may be changed in.
fn set_modes(root: &Path, modes: &BTreeMap<String, u32>) -> io::Result<()> {
    let mut places: Vec<_> = modes.iter().map(|(name, mode)| (named(name), *mode)).collect();
    places.sort_by(|a, b| b.0.cmp(&a.0));
    for (place, mode) in places {
        let path = root.join(place);
        let info = fs::symlink_metadata(&path)?;
        if info.file_type().is_symlink() {
            continue;
        }
        let mut permissions = info.permissions();
        #[cfg(unix)]
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, mode);
        #[cfg(not(unix))]
        permissions.set_readonly(mode != 0);
        fs::set_permissions(path, permissions)?;
    }
    Ok(())
}
