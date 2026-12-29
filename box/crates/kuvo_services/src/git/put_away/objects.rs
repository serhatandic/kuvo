//! One pack per worktree, outside the project. Only commits already in the
//! project anchor it there. A snapshot, index or worktree file is never a ref
//! in the project. The pack is never a repository Git can clean or publish.

use super::{DURABLE, Git, Intent, LIMIT, Stays, on_own_thread, safe};
use kuvo_store::files;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, BufRead, BufReader, Seek, Write},
    path::{Path, PathBuf},
    process::Stdio,
};

type Result<T> = std::result::Result<T, String>;
const NO_FETCH: [(&str, &str); 2] = [("GIT_NO_REPLACE_OBJECTS", "1"), ("GIT_NO_LAZY_FETCH", "1")];
const BASES: &str = "refs/kuvo/bases/";

/// A fetch can prune an entire destination namespace between two sweeps,
/// including when only the command line asks for pruning. Check every
/// remote and every positive destination, including partial wildcards.
pub(in crate::git) async fn check_fetch(
    git: Git,
    project: &Path,
) -> std::result::Result<(), Stays> {
    let config = git
        .own(project, &["config", "--list", "-z"])
        .await
        .map_err(|_| Stays::for_now("Git couldn’t check where a fetch writes."))?;
    for setting in config.split(|b| *b == 0) {
        let setting = String::from_utf8_lossy(setting);
        let Some((key, spec)) = setting.split_once('\n') else {
            continue;
        };
        if !key.starts_with("remote.") || !key.ends_with(".fetch") || spec.starts_with('^') {
            continue;
        }
        let Some((_, dest)) = spec.split_once(':') else {
            continue;
        };
        let overlaps = match dest.split_once('*') {
            Some((prefix, _)) => BASES.starts_with(prefix) || prefix.starts_with(BASES),
            None => dest.starts_with(BASES),
        };
        if overlaps {
            return Err(Stays::until_changed(
                "A Git fetch could remove the commits this worktree needs. Its folder stays here.",
            ));
        }
    }
    Ok(())
}

pub(crate) struct Store {
    pub(crate) path: PathBuf,
    project: PathBuf,
    prefix: String,
}

pub(super) enum RestoreError {
    MissingCommits,
    Failed(String),
}

impl From<String> for RestoreError {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Saved {
    format_version: u32,
    commit: String,
    head: String,
    bases: BTreeSet<String>,
}

fn error(e: io::Error) -> String {
    e.to_string()
}

fn path_text(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| "Git can’t read this folder name.".into())
}

fn alternate(path: &Path) -> Result<String> {
    // Git accepts a C-quoted element, including the platform's path separator.
    let path = path_text(path)?;
    Ok(format!(
        "\"{}\"",
        path.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

fn oid(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|c| c.is_ascii_hexdigit())
}

impl Store {
    pub(crate) fn new(home: &Path, project: &Path, id: &str) -> Self {
        let mut key = Sha256::new();
        key.update(project.as_os_str().as_encoded_bytes());
        key.update([0]);
        key.update(id);
        let key = hex::encode(key.finalize());
        Self {
            path: home.join("box/put-away-git").join(&key),
            project: project.to_owned(),
            prefix: format!("{BASES}{key}/"),
        }
    }

    pub(super) async fn begin(&self, git: Git) -> Result<(String, String)> {
        let objects = git
            .text(&self.project, &["rev-parse", "--git-path", "objects"])
            .await?;
        let draft = self.path.join("draft");
        files::create_private_dirs(&draft).map_err(error)?;
        Ok((
            path_text(&draft)?.to_owned(),
            alternate(&self.project.join(objects))?,
        ))
    }

    pub(crate) fn reading(&self) -> Result<String> {
        let objects = self.path.join("objects");
        if objects.is_dir() {
            alternate(&objects)
        } else {
            Ok(String::new())
        }
    }

    fn read(&self) -> Result<Option<Saved>> {
        let saved = files::read_json::<Saved>(&self.path.join("saved.json")).map_err(error)?;
        if let Some(row) = &saved
            && (row.format_version != 1
                || !oid(&row.commit)
                || !row.bases.contains(&row.head)
                || !row.bases.iter().all(|id| oid(id)))
        {
            return Err("Unreadable saved worktree.".into());
        }
        Ok(saved)
    }

    /// The second parent captures exactly what was staged when the
    /// snapshot was made, independently of any later change to the index.
    pub(in crate::git) fn saved_index(&self) -> Result<super::Index> {
        let row = self.read()?.ok_or("The saved worktree is missing.")?;
        Ok(super::Index::Saved {
            tree: format!("{}^2^{{tree}}", row.commit),
            objects: self.reading()?,
        })
    }

    /// The first parent is the checkout tip in every snapshot, including
    /// those made before the tip could be in the private pack.
    pub(crate) async fn unfinished(&self, git: Git) -> Result<Option<(String, String)>> {
        let Some(row) = self.read()? else {
            return Ok(None);
        };
        let head = git
            .saved(
                &self.project,
                &["rev-parse", &format!("{}^1", row.commit)],
                &self.reading()?,
            )
            .await?;
        let head = String::from_utf8(head).map_err(|e| e.to_string())?;
        let head = head.trim();
        if !oid(head) {
            return Err("The saved worktree has no base.".into());
        }
        Ok(Some((row.commit, head.to_owned())))
    }

    /// Run in the original repository, with its own shallow boundary and
    /// promised objects. Don't depend on a worktree branch or a mutable
    /// Kuvo ref for commits that haven't made it into the project yet.
    async fn save(&self, git: Git, commit: &str) -> Result<Saved> {
        if !oid(commit) {
            return Err("Unknown worktree commit.".into());
        }
        let draft = self.path.join("draft");
        let source = if draft.is_dir() {
            alternate(&draft)?
        } else {
            String::new()
        };
        let env = [
            ("GIT_ALTERNATE_OBJECT_DIRECTORIES", source.as_str()),
            NO_FETCH[0],
            NO_FETCH[1],
        ];
        // HEAD here is the project's checkout, not the one going away.
        // Stop where the worktree and its reflog meet shared history.
        let boundary = git
            .run(
                &self.project,
                &[
                    "rev-list",
                    "--boundary",
                    commit,
                    "--not",
                    "HEAD",
                    "--remotes",
                ],
                Intent::Own,
                &env,
            )
            .await?;
        let mut bases: BTreeSet<_> = String::from_utf8_lossy(&boundary)
            .lines()
            .filter_map(|line| line.strip_prefix('-').filter(|id| oid(id)))
            .map(str::to_owned)
            .collect();
        files::create_private_dirs(&self.path).map_err(error)?;
        let mut names = self.names(git, &bases, commit, &env).await?;
        // The v1 reader excludes *all* bases when importing. Its head
        // must be a base, so give it a shared anchor, never a private tip.
        // With disjoint histories the pack is complete and the project
        // checkout is a valid (unrelated) exclusion for that reader.
        if bases.is_empty() {
            let anchor = git
                .text(&self.project, &["rev-parse", "--verify", "HEAD^{commit}"])
                .await?;
            if !oid(&anchor) {
                return Err("The project has no base.".into());
            }
            bases.insert(anchor);
        }
        let head = bases.first().ok_or("The project has no base.")?.clone();
        let row = Saved {
            format_version: 1,
            commit: commit.to_owned(),
            head,
            bases,
        };
        // Include staged-only and undone objects, which the checkout size
        // cannot tell us about. The rehearsal is already gone by now.
        let mut sizes = tempfile::tempfile_in(&self.path).map_err(error)?;
        git.stream(
            &self.project,
            &["cat-file", "--batch-check=%(objectsize)"],
            &env,
            names.try_clone().map_err(error)?.into(),
            sizes.try_clone().map_err(error)?.into(),
        )
        .await?;
        sizes.rewind().map_err(error)?;
        let mut needed = 0u64;
        for size in BufReader::new(sizes).lines() {
            let bytes = size
                .map_err(error)?
                .parse::<u64>()
                .map_err(|e| e.to_string())?;
            needed = needed.saturating_add(bytes).saturating_add(128);
        }
        if kuvo_os::platform::available_space(&self.path).is_ok_and(|free| free < needed) {
            return Err("No space left".into());
        }
        names.rewind().map_err(error)?;
        let pack = self.path.join("objects/pack");
        // No published manifest yet. A failed pack from a beta migration
        // can be rebuilt while the beta's own ref is still present.
        if pack.try_exists().map_err(error)? {
            files::remove_tree_synced(&pack).map_err(error)?;
        }
        files::create_private_dirs(&pack).map_err(error)?;
        // Git writes a temporary pack in its object database, then renames
        // it to the requested destination. Keep both on Kuvo's volume.
        let (draft_objects, project_objects) = self.begin(git).await?;
        git.stream(
            &self.project,
            &["pack-objects", "--quiet", path_text(&pack.join("pack"))?],
            &[
                ("GIT_OBJECT_DIRECTORY", &draft_objects),
                ("GIT_ALTERNATE_OBJECT_DIRECTORIES", &project_objects),
                NO_FETCH[0],
                NO_FETCH[1],
            ],
            names.into(),
            Stdio::null(),
        )
        .await?;
        for entry in fs::read_dir(&pack).map_err(error)? {
            let path = entry.map_err(error)?.path();
            // Git's pack files can be read-only. Windows needs a writable
            // handle to flush them, and these belong only to this snapshot.
            #[cfg(windows)]
            super::keep::writable(&path).map_err(error)?;
            if path.extension().is_some_and(|ext| ext == "pack") {
                git.own(
                    &self.project,
                    &["index-pack", "--verify", path_text(&path)?],
                )
                .await?;
            }
        }
        if draft.is_dir() {
            super::remove(&draft).map_err(error)?;
        }
        let objects = self.reading()?;
        git.saved(&self.project, &["cat-file", "-e", commit], &objects)
            .await?;
        let path = self.path.clone();
        on_own_thread(git.low, move || {
            files::sync_tree(&path, path.ancestors().nth(2).unwrap())
        })
        .await
        .and_then(|done| done)
        .map_err(error)?;
        files::write_secret(
            &self.path.join("saved.json"),
            &serde_json::to_vec(&row).map_err(|e| e.to_string())?,
        )
        .map_err(error)?;
        Ok(row)
    }

    async fn names(
        &self,
        git: Git,
        bases: &BTreeSet<String>,
        tip: &str,
        env: &[(&str, &str)],
    ) -> Result<File> {
        let mut revisions = tempfile::tempfile_in(&self.path).map_err(error)?;
        writeln!(revisions, "{tip}").map_err(error)?;
        for base in bases {
            writeln!(revisions, "^{base}").map_err(error)?;
        }
        revisions.rewind().map_err(error)?;
        let mut names = tempfile::tempfile_in(&self.path).map_err(error)?;
        git.stream(
            &self.project,
            &["rev-list", "--objects", "--no-object-names", "--stdin"],
            env,
            revisions.into(),
            names.try_clone().map_err(error)?.into(),
        )
        .await?;
        names.rewind().map_err(error)?;
        Ok(names)
    }

    pub(super) async fn allocated(&self, git: Git) -> io::Result<u64> {
        let mut total = super::allocated(&self.path)?;
        for name in [self.prefix.clone(), format!("logs/{}", self.prefix)] {
            let path = git
                .text(&self.project, &["rev-parse", "--git-path", &name])
                .await
                .map_err(io::Error::other)?;
            let refs = self.project.join(path);
            if refs.try_exists()? {
                total = total.saturating_add(super::allocated(&refs)?);
            }
        }
        Ok(total)
    }

    /// A symbolic ref can resolve to the expected commit and still belong
    /// to someone else. Never count it as our pin or delete it on expiry.
    pub(crate) async fn existing(git: Git, project: &Path) -> Result<BTreeMap<String, String>> {
        let lines = git
            .text(
                project,
                &[
                    "for-each-ref",
                    "--format=%(refname) %(objectname) %(symref)",
                    BASES,
                ],
            )
            .await?;
        Ok(lines
            .lines()
            .filter_map(|line| {
                let (name, target) = line.trim_end().split_once(' ')?;
                Some((name.to_owned(), target.to_owned()))
            })
            .collect())
    }

    // One exact ref per v1 manifest entry. Never claim a second name
    // which another version cannot account for when expiring this save.
    fn name(&self, base: &str) -> String {
        format!("{}{base}", self.prefix)
    }

    /// Repeating migration after a stop only needs to recheck the bases.
    pub(crate) async fn pin(
        &self,
        git: Git,
        commit: &str,
        known: Option<&BTreeMap<String, String>>,
    ) -> Result<()> {
        let installing = known.is_none();
        let listed;
        let known = match known {
            Some(known) => known,
            None => {
                listed = Self::existing(git, &self.project).await?;
                &listed
            }
        };
        let row = match self.read()? {
            Some(row) if row.commit == commit => row,
            Some(_) => return Err("The saved worktree changed.".into()),
            None if !installing => return Err("The saved worktree is missing.".into()),
            // A new save reserves a fresh namespace. Never adopt someone
            // else's names, even if the target happens to agree.
            None if known.keys().any(|name| name.starts_with(&self.prefix)) => {
                return Err("The saved worktree’s Git references have changed.".into());
            }
            None => self.save(git, commit).await?,
        };
        for base in row.bases {
            let name = self.name(&base);
            if let Some(target) = known.get(&name) {
                if target != &base && installing {
                    return Err("The saved worktree’s Git references have changed.".into());
                }
                // A changed or symbolic name belongs to someone else.
                continue;
            }
            git.write(
                &self.project,
                &["update-ref", "--no-deref", &name, &base, ""],
                &NO_FETCH,
            )
            .await?;
        }
        Ok(())
    }

    /// Only the parents belong back in the project's objects. The private
    /// working tree is read through an alternate for this checkout only.
    pub(super) async fn restore(
        &self,
        git: Git,
        commit: &str,
        head: &str,
    ) -> std::result::Result<(), RestoreError> {
        let Some(row) = self.read()? else {
            return Ok(());
        };
        if row.commit != commit || !oid(head) {
            return Err(RestoreError::Failed("The saved worktree changed.".into()));
        }
        // A shallow re-clone may have the tip but none of its parents.
        // Conversely the tip can now be private. Stop the walk only at
        // commits actually present here. Git must be able to account for
        // every other parent before anything is imported.
        let mut present = row.bases;
        present.insert(head.to_owned());
        let mut bases = tempfile::tempfile_in(&self.path).map_err(error)?;
        for id in &present {
            writeln!(bases, "{id}").map_err(error)?;
        }
        bases.rewind().map_err(error)?;
        let missing = self.missing(git, bases).await?;
        let count = present.len();
        for id in BufReader::new(missing).lines() {
            present.remove(&id.map_err(error)?);
        }
        let source = self.reading()?;
        let env = [
            ("GIT_ALTERNATE_OBJECT_DIRECTORIES", source.as_str()),
            NO_FETCH[0],
            NO_FETCH[1],
        ];
        let parents = git
            .run(
                &self.project,
                &["rev-parse", &format!("{}^@", row.commit)],
                Intent::Own,
                &env,
            )
            .await?;
        let parents = String::from_utf8(parents).map_err(|e| e.to_string())?;
        if parents.lines().next() != Some(head) {
            return Err(RestoreError::Failed("The saved worktree changed.".into()));
        }
        let names = match self.names(git, &present, parents.trim(), &env).await {
            Ok(names) => names,
            Err(_) if count != present.len() => return Err(RestoreError::MissingCommits),
            Err(error) => return Err(error.into()),
        };
        // The project normally still has all the real objects, especially
        // on a retry. Import only those already pruned or never there.
        let names = self.missing(git, names).await?;
        if names.metadata().map_err(error)?.len() == 0 {
            return Ok(());
        }
        let mut pack = tempfile::tempfile_in(&self.path).map_err(error)?;
        git.stream(
            &self.project,
            &["pack-objects", "--quiet", "--stdout"],
            &env,
            names.into(),
            pack.try_clone().map_err(error)?.into(),
        )
        .await?;
        pack.rewind().map_err(error)?;
        git.stream(
            &self.project,
            &[&DURABLE[..], &["index-pack", "--stdin"]].concat(),
            &[],
            pack.into(),
            Stdio::null(),
        )
        .await
        .map_err(Into::into)
    }

    async fn missing(&self, git: Git, names: File) -> Result<File> {
        let mut have = tempfile::tempfile_in(&self.path).map_err(error)?;
        git.stream(
            &self.project,
            &["cat-file", "--batch-check=%(objectname)"],
            &NO_FETCH,
            names.into(),
            have.try_clone().map_err(error)?.into(),
        )
        .await?;
        have.rewind().map_err(error)?;
        let mut names = tempfile::tempfile_in(&self.path).map_err(error)?;
        for line in BufReader::new(have).lines() {
            let line = line.map_err(error)?;
            if let Some(id) = line.strip_suffix(" missing").filter(|id| oid(id)) {
                writeln!(names, "{id}").map_err(error)?;
            } else if !oid(&line) {
                return Err("Unknown worktree object.".into());
            }
        }
        names.rewind().map_err(error)?;
        Ok(names)
    }

    /// Expiry can proceed without Git only on a drive that's still here.
    /// A broken link, permission error or inaccessible Git directory is
    /// inconclusive. Git can also find a repository above the project.
    pub(in crate::git) fn project_gone(&self) -> bool {
        if super::super::projects::is_gone(&self.project) {
            return true;
        }
        let Ok(project) = self.project.canonicalize() else {
            return false;
        };
        project.is_dir()
            && project.ancestors().all(|dir| {
                [".git", "HEAD"].iter().all(|name| {
                    fs::symlink_metadata(dir.join(name))
                        .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
                })
            })
    }

    pub(crate) async fn drop_pin(&self, git: Git, expected: Option<&str>) -> Result<()> {
        if let Some(row) = self.read()? {
            if expected.is_some_and(|expected| expected != row.commit) {
                return Err("The saved worktree changed.".into());
            }
            let known = match Self::existing(git, &self.project).await {
                Ok(known) => known,
                Err(_) if self.project_gone() => BTreeMap::new(),
                Err(error) => return Err(error),
            };
            for base in row.bases {
                let name = self.name(&base);
                if known.get(&name) == Some(&base) {
                    git.write(
                        &self.project,
                        &["update-ref", "--no-deref", "-d", &name, &base],
                        &[],
                    )
                    .await?;
                }
            }
        }
        if self.path.try_exists().map_err(error)? {
            files::remove_tree_synced(&self.path).map_err(error)?;
        }
        Ok(())
    }
}
impl Git {
    pub(super) async fn stream(
        self,
        folder: &Path,
        args: &[&str],
        env: &[(&str, &str)],
        input: Stdio,
        output: Stdio,
    ) -> Result<()> {
        let out = safe::run_with_files(
            folder,
            args,
            Intent::Own,
            env,
            LIMIT,
            self.low,
            Some((input, output)),
        )
        .await?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).into_owned())
        }
    }
}
