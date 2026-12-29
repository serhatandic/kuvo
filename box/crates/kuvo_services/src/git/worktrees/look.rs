//! Looking at a file of a worktree that's put away: read from what was kept, so the worktree
//! doesn't come back only because someone looks at an old session.

use super::super::put_away;
use super::*;
use kuvo_store::folders::real;
use std::{collections::BTreeSet, io, path::Component, time::SystemTime};

/// Where a file of a worktree that's put away can be read.
pub(crate) struct Kept {
    pub(crate) path: PathBuf,
    /// Git keeps it: this is a copy, gone with this.
    pub(crate) copy: Option<tempfile::TempPath>,
}

impl Owner {
    /// `file` as it was when its worktree was put away. `None` where it's in none, or wasn't kept.
    /// At most `most` bytes: a larger one is an error.
    pub(crate) async fn kept_file(&self, file: &Path, most: u64) -> io::Result<Option<Kept>> {
        let Ok(records) = read(&self.home) else { return Ok(None) };
        let (whole, place) = (real(file), Place::of(file));
        let inside = |saved: &Saved| {
            let root = &saved.tree.root;
            if let Ok(inside) = file.strip_prefix(root).or_else(|_| whole.strip_prefix(real(root))) {
                return Some(inside.to_owned());
            }
            // (Written in other capitals: the same number of names, from the end.)
            let names = real(root).components().count();
            Place::of(root).holds(&place).then(|| whole.components().skip(names).collect())
        };
        let Some((saved, place)) = records.restorable.iter().find_map(|saved| Some((saved, inside(saved)?))) else {
            return Ok(None);
        };
        if !place.components().all(|part| matches!(part, Component::Normal(_))) {
            return Ok(None);
        }
        let beside = self.home.join("box/put-away").join(saved.id.as_deref().unwrap_or_default());
        if saved.id.is_some() {
            let path = beside.join(put_away::FILES).join(&place);
            if std::fs::metadata(&path).is_ok_and(|found| found.is_file()) {
                return Ok(Some(Kept { path, copy: None }));
            }
        }
        let Some(name) = place.to_str().map(|name| if cfg!(windows) { name.replace('\\', "/") } else { name.to_owned() }) else {
            return Ok(None);
        };
        let git = put_away::Git { low: false };
        let project = &saved.tree.project;
        let commit = saved.snapshot.as_deref().unwrap_or(&saved.head);
        // (`100755 blob <id>    <size>\t<name>`; a link or a folder isn't a file to read.)
        let list = ["--literal-pathspecs", "ls-tree", "--full-tree", "--long", commit, "--", &name];
        let objects = put_away::Store::new(&self.home, project, &saved.pin()).reading().map_err(io::Error::other)?;
        let bytes = git.saved(project, &list, &objects).await.map_err(io::Error::other)?;
        let listed = String::from_utf8_lossy(&bytes);
        let mut row = listed.split_whitespace();
        let (Some(mode @ ("100644" | "100755")), Some("blob"), Some(_), Some(size)) = (row.next(), row.next(), row.next(), row.next()) else {
            return Ok(None);
        };
        if size.parse::<u64>().map_err(io::Error::other)? > most {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let bytes = git
            .files(project, &["cat-file", "--filters", &format!("{commit}:{name}")], &[("GIT_ALTERNATE_OBJECT_DIRECTORIES", &objects)])
            .await
            .map_err(io::Error::other)?;
        let ending = place.extension().map(|ending| format!(".{}", ending.to_string_lossy())).unwrap_or_default();
        kuvo_store::files::create_private_dirs(&beside)?;
        let mut copy = tempfile::Builder::new().prefix(".look-").suffix(&ending).tempfile_in(&beside)?;
        io::Write::write_all(&mut copy, &bytes)?;
        #[cfg(unix)]
        if mode == "100755" {
            use std::os::unix::fs::PermissionsExt;
            copy.as_file().set_permissions(std::fs::Permissions::from_mode(0o700))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        // (The same each time it's looked at: its picture is made once.)
        copy.as_file().set_modified(SystemTime::UNIX_EPOCH + Duration::from_millis(saved.at.unwrap_or_default()))?;
        let copy = copy.into_temp_path();
        Ok(Some(Kept { path: copy.to_path_buf(), copy: Some(copy) }))
    }

    /// Someone needs what's in `folder`: its worktree is there, and stays until this is dropped.
    pub(crate) async fn enter(&self, folder: &Path) -> Result<kuvo_store::folders::Inside, Refusal> {
        self.engine.folders().enter(folder).await.map_err(|error| conflict(error.to_string()))
    }
}

/// A worktree that's put away with changes nobody committed.
#[derive(Debug, PartialEq)]
pub(crate) struct Unsaved {
    pub(crate) root: PathBuf,
    pub(crate) project: PathBuf,
    /// How many files Git or Kuvo keeps for it. Not known: one, so it's still named.
    pub(crate) files: usize,
}

/// Those put away with changes, of the projects `of` picks. An error: the records can't be read.
pub(crate) async fn unsaved(home: &Path, of: impl Fn(&Path) -> bool) -> Result<Vec<Unsaved>, Refusal> {
    let records = read(home)?;
    let mut found = Vec::new();
    for saved in records.restorable.into_iter().filter(|saved| of(&saved.tree.project)) {
        let Some(snapshot) = saved.snapshot.as_deref() else { continue };
        let beside = saved.id.as_ref().map(|id| home.join("box/put-away").join(id).join(put_away::FILES));
        let copies = beside.map_or(0, |files| files_in(&files));
        // (`<snapshot>^2` is what was staged: put back since, only it has the change.)
        let mut changed = BTreeSet::new();
        let mut known = true;
        let objects = put_away::Store::new(home, &saved.tree.project, &saved.pin()).reading().map_err(storage)?;
        for commit in [snapshot.to_owned(), format!("{snapshot}^2")] {
            match (put_away::Git { low: false }).saved(&saved.tree.project, &["diff", "--name-only", "--no-renames", &saved.head, &commit], &objects).await {
                Ok(names) => changed.extend(String::from_utf8_lossy(&names).lines().map(str::to_owned)),
                // (One saved before 0.8 has no staging of its own.)
                Err(_) if saved.id.is_none() && commit != snapshot => {}
                Err(_) => known = false,
            }
        }
        let files = (changed.len() + copies).max(usize::from(!known));
        if files > 0 {
            found.push(Unsaved { root: saved.tree.root, project: saved.tree.project, files });
        }
    }
    Ok(found)
}

fn files_in(folder: &Path) -> usize {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    entries.map(|entry| if entry.file_type().is_ok_and(|kind| kind.is_dir()) { files_in(&entry.path()) } else { 1 }).sum()
}
