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

fn blocked() -> Stays {
    Stays::until_changed(
        "Git couldn’t rebuild the folder from its index. The index and the unfinished operation are still in the project.",
    )
}

fn name(path: &Path) -> Result<&str, Stays> {
    path.to_str().ok_or_else(blocked)
}

/// A sweep must leave this registration alone. On entry we can reconnect
/// it once Git has released its locks, without touching any operation files.
pub(in crate::git) async fn resume(
    git: Git,
    project: &Path,
    root: &Path,
    dir: &Path,
    mark: &str,
    enter: bool,
) -> Result<bool, Stays> {
    survey::unlocked(dir)?;
    let operation = survey::operation(dir);
    let index = dir.join("index");
    match fs::symlink_metadata(&index) {
        Ok(info) if info.is_file() => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound && operation.is_none() => return Ok(false),
        _ => {
            return Err(Stays::until_changed(
                "Git’s index is missing or unreadable. Its unfinished operation is still in the project.",
            ));
        }
    }
    let before = survey::index(dir).ok_or_else(blocked)?;
    let gitdir = format!("--git-dir={}", name(dir)?);
    let conflicts = git.own(project, &[&gitdir, "ls-files", "--unmerged", "-z"]).await.map_err(|_| blocked())?;
    if !enter {
        if let Some(why) = operation {
            return Err(Stays::until_changed(why));
        }
        if !conflicts.is_empty() {
            return Err(Stays::until_changed("Its Git index still has unresolved conflicts."));
        }
        return Ok(false);
    }
    let parent = root.parent().ok_or_else(blocked)?;
    let scratch =
        tempfile::Builder::new().prefix(".kuvo-resume-").tempdir_in(parent).map_err(|e| Stays::failed(parent, &e))?;
    let checkout = scratch.path().join("files");
    fs::create_dir(&checkout).map_err(|e| Stays::failed(&checkout, &e))?;
    // Even commands that normally update stat information or undo an earlier
    // conflict resolution can only write to this disposable index.
    let copy = scratch.path().join("index");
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
    if !conflicts.is_empty() {
        restore_conflicts(git, project, &lead, &env, scratch.path(), &conflicts).await?;
    }

    let link = name(dir)?;
    #[cfg(windows)]
    let link = link.replace('\\', "/");
    kuvo_store::files::write_atomic(&checkout.join(".git"), format!("gitdir: {link}\n").as_bytes())
        .map_err(|e| Stays::failed(&checkout, &e))?;
    let made = checkout.clone();
    on_own_thread(git.low, move || kuvo_store::files::sync_large_tree(&made, kuvo_os::files::parent(&made)?))
        .await
        .and_then(|done| done)
        .map_err(|e| Stays::failed(&checkout, &e))?;

    if registered(git, project, root).await.as_deref() != Some(dir)
        || kuvo_engine::mark(dir).ok().flatten().as_deref() != Some(mark)
        || survey::index(dir) != Some(before)
        || survey::operation(dir) != operation
    {
        return Err(Stays::for_now("Git changed the worktree while its folder was being rebuilt. Try again."));
    }
    survey::unlocked(dir)?;
    back::free(root).map_err(Stays::until_changed)?;
    // At most an empty directory may have reappeared. Never replace a
    // checkout which appeared after the check.
    let _ = fs::remove_dir(root);
    kuvo_os::files::publish_new_alone(&checkout, root).map_err(|e| Stays::failed(root, &e))?;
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
