//! A vanished checkout can still have a live Git operation. A commit cannot
//! represent an unmerged index, and unregistering would erase the operation.
//! Rebuild only the missing files and reconnect the original registration.

use super::{Git, Intent, Stays, back, on_own_thread, registered, survey};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Seek, Write},
    path::Path,
    process::Stdio,
};

/// Resolving both ends of a Git link through the same redirected parent
/// proves nothing about where the files will go. Check the recorded path
/// itself, and keep the directory open across the checkout.
pub(in crate::git) fn checkout_parent(root: &Path) -> Result<kuvo_os::files::PinnedDirectory, Stays> {
    use kuvo_os::files::{PinnedDirectory, node_real_path, plain_directory, same_folder};
    let changed =
        || Stays::until_changed("Its folder or a folder above it has moved or become a link. Its files are kept.");
    let parent = root.parent().ok_or_else(changed)?;
    let pinned = PinnedDirectory::open(parent).map_err(|_| changed())?;
    let resolved = parent.canonicalize().map_err(|_| changed())?;
    let expected = node_real_path(parent.to_owned());
    // macOS records temporary homes under /var and /tmp, while realpath
    // spells the same system-owned locations under /private.
    #[cfg(target_os = "macos")]
    let expected = if expected.starts_with("/var") || expected.starts_with("/tmp") {
        Path::new("/private").join(expected.strip_prefix("/").map_err(|_| changed())?)
    } else {
        expected
    };
    if !same_folder(&node_real_path(resolved), &expected) {
        return Err(changed());
    }
    match fs::symlink_metadata(root) {
        Ok(info) if plain_directory(root, &info) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        _ => return Err(changed()),
    }
    pinned.check().map_err(|_| changed())?;
    Ok(pinned)
}

fn blocked() -> Stays {
    Stays::until_changed(
        "Git couldn’t rebuild the folder from its index. The index and the unfinished operation are still in the project.",
    )
}

fn name(path: &Path) -> Result<&str, Stays> {
    path.to_str().ok_or_else(blocked)
}

/// The live registration must still have the same index and operation,
/// even if the process stopped between checkout and publication.
async fn original(dir: &Path) -> Result<String, Stays> {
    use sha2::{Digest, Sha256};
    let index = dir.join("index");
    let mut hash = Sha256::new();
    hash.update(format!("{:?}\n", survey::operation(dir)));
    on_own_thread(true, move || {
        let mut file = kuvo_os::files::open_plain(&index)?;
        io::copy(&mut file, &mut hash)?;
        Ok::<_, io::Error>(hex::encode(hash.finalize()))
    })
    .await
    .and_then(|result| result)
    .map_err(|_| blocked())
}

pub(in crate::git) struct Resume {
    conflicts: Vec<u8>,
    before: String,
}

/// A sweep must leave this registration alone. On entry we can reconnect
/// it once Git has released its locks, without touching any operation files.
pub(in crate::git) async fn resume(git: Git, project: &Path, dir: &Path, enter: bool) -> Result<Option<Resume>, Stays> {
    survey::unlocked(dir)?;
    let operation = survey::operation(dir);
    let index = dir.join("index");
    match fs::symlink_metadata(&index) {
        Ok(info) if info.is_file() => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound && operation.is_none() => return Ok(None),
        _ => {
            return Err(Stays::until_changed(
                "Git’s index is missing or unreadable. Its unfinished operation is still in the project.",
            ));
        }
    }

    let gitdir = format!("--git-dir={}", name(dir)?);
    let before = if enter { Some(original(dir).await?) } else { None };
    let conflicts = git.own(project, &[&gitdir, "ls-files", "--unmerged", "-z"]).await.map_err(|_| blocked())?;
    let Some(before) = before else {
        if let Some(why) = operation {
            return Err(Stays::until_changed(why));
        }
        if !conflicts.is_empty() {
            return Err(Stays::until_changed("Its Git index still has unresolved conflicts."));
        }
        return Ok(None);
    };
    Ok(Some(Resume { conflicts, before }))
}

impl Resume {
    pub(in crate::git) async fn rebuild(
        self,
        git: Git,
        project: &Path,
        root: &Path,
        dir: &Path,
        scratch: &Path,
    ) -> Result<String, Stays> {
        let Self { conflicts, before } = self;
        let gitdir = format!("--git-dir={}", name(dir)?);
        let index = dir.join("index");
        let parent = checkout_parent(root)?;
        let held = kuvo_os::files::PinnedDirectory::open(scratch).map_err(|_| blocked())?;
        let checkout = scratch.join("files");
        fs::create_dir(&checkout).map_err(|e| Stays::failed(&checkout, &e))?;
        // Even commands that normally update stat information or undo an earlier
        // conflict resolution can only write to this disposable index.
        let copy = scratch.join("index");
        kuvo_store::files::write_generated_new(&copy, |file| {
            io::copy(&mut kuvo_os::files::open_plain(&index)?, file).map(drop)
        })
        .map_err(|e| Stays::failed(&index, &e))?;
        let worktree = format!("--work-tree={}", name(&checkout)?);
        let lead = [gitdir.as_str(), worktree.as_str()];
        let env = [("GIT_INDEX_FILE", name(&copy)?), ("GIT_NO_LAZY_FETCH", "1")];
        git.run(project, &[&lead[..], &["checkout-index", "--all"]].concat(), Intent::Own, &env)
            .await
            .map_err(|_| blocked())?;
        parent.check().and_then(|_| held.check()).map_err(|_| blocked())?;
        if !conflicts.is_empty() {
            restore_conflicts(git, project, &lead, &env, scratch, &conflicts).await?;
        }

        parent.check().and_then(|_| held.check()).map_err(|_| blocked())?;
        let made = checkout.clone();
        on_own_thread(git.low, move || kuvo_store::files::sync_large_tree(&made, kuvo_os::files::parent(&made)?))
            .await
            .and_then(|done| done)
            .map_err(|e| Stays::failed(&checkout, &e))?;

        Ok(before)
    }
}

/// A false result means the old index is no longer authoritative. Keep
/// the rebuilt files and copied index together for manual recovery.
pub(in crate::git) async fn publish_resume(
    git: Git,
    project: &Path,
    root: &Path,
    scratch: &Path,
    mark: &str,
    before: &str,
) -> Result<bool, Stays> {
    let parent = checkout_parent(root)?;
    let held = kuvo_os::files::PinnedDirectory::open(scratch).map_err(|_| blocked())?;
    let Some(dir) = registered(git, project, root).await else { return Ok(false) };
    if kuvo_engine::mark(&dir).ok().flatten().as_deref() != Some(mark) || original(&dir).await.as_deref() != Ok(before)
    {
        return Ok(false);
    }
    survey::unlocked(&dir)?;
    parent.check().and_then(|_| held.check()).map_err(|_| blocked())?;
    let checkout = scratch.join("files");
    let destination = kuvo_os::files::parent(root).map_err(|_| blocked())?;
    if fs::symlink_metadata(&checkout).is_err_and(|error| error.kind() == io::ErrorKind::NotFound) {
        // The rename may have completed immediately before the stop.
        if super::gitdir_of(git, project, root).await.as_deref() != Some(dir.as_path()) {
            return Ok(false);
        }
    } else {
        let files = held.open_dir("files").map_err(|_| blocked())?;
        back::free(root).map_err(Stays::until_changed)?;
        let link = name(&dir)?;
        #[cfg(windows)]
        let link = link.replace('\\', "/");
        let expected = format!("gitdir: {link}\n");
        let entry = checkout.join(".git");
        match fs::symlink_metadata(&entry) {
            Ok(info) if info.is_file() && fs::read(&entry).ok().as_deref() == Some(expected.as_bytes()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                kuvo_store::files::write_new(&entry, expected.as_bytes()).map_err(|e| Stays::failed(&checkout, &e))?;
            }
            _ => return Ok(false),
        }
        parent.check().and_then(|_| held.check()).and_then(|_| files.check()).map_err(|_| blocked())?;
        drop(files);
        let _ = fs::remove_dir(root);
        kuvo_os::files::publish_new_alone(&checkout, root).map_err(|e| Stays::failed(root, &e))?;
    }
    kuvo_os::files::sync_dir(destination).map_err(|e| Stays::failed(root, &e))?;
    Ok(true)
}

/// checkout-index skips unmerged entries. Restore the remaining side of
/// delete/modify conflicts, and let Git recreate markers only for files
/// with both sides. A blanket restore --merge would unresolve staged edits.
async fn restore_conflicts(
    git: Git,
    project: &Path,
    lead: &[&str],
    env: &[(&str, &str)],
    scratch: &Path,
    conflicts: &[u8],
) -> Result<(), Stays> {
    let mut stages = BTreeMap::new();
    for entry in conflicts.split(|b| *b == 0).filter(|row| !row.is_empty()) {
        let tab = entry.iter().position(|b| *b == b'\t').ok_or_else(blocked)?;
        let stage = match entry[..tab].last() {
            Some(b'1') => 0,
            Some(b'2') => 1,
            Some(b'3') => 2,
            _ => return Err(blocked()),
        };
        *stages.entry(&entry[tab + 1..]).or_insert(0) |= stage;
    }
    // A repository can name an external merge program. Use the indexed
    // version on our side in that case, leaving all stages available.
    let keys =
        git.own(project, &[lead, &["config", "--list", "--name-only", "-z"]].concat()).await.map_err(|_| blocked())?;
    let custom = keys.split(|b| *b == 0).any(|key| key.starts_with(b"merge.") && key.ends_with(b".driver"));
    for (sides, command) in [
        (1, &["checkout-index", "--stage=2", "-z", "--stdin"][..]),
        (2, &["checkout-index", "--stage=3", "-z", "--stdin"]),
        (
            3,
            &[
                "--literal-pathspecs",
                "restore",
                "--worktree",
                "--merge",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ],
        ),
    ] {
        let mut paths = tempfile::tempfile_in(scratch).map_err(|_| blocked())?;
        for (path, stage) in &stages {
            let wanted = if custom && *stage == 3 { 1 } else { *stage };
            if wanted == sides {
                paths.write_all(path).and_then(|()| paths.write_all(&[0])).map_err(|_| blocked())?;
            }
        }
        if paths.rewind().is_err() {
            return Err(blocked());
        }
        if paths.metadata().map_err(|_| blocked())?.len() > 0 {
            git.stream(project, &[lead, command].concat(), env, paths.into(), Stdio::null())
                .await
                .map_err(|_| blocked())?;
        }
    }
    Ok(())
}
