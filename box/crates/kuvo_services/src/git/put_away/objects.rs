//! One private object database per project. Only the commands here see the other
//! database, and only for that invocation. Neither repository depends on the other.
//! Writers (including removal of the last pin) take the owner's put-away lock.

use super::{DURABLE, Git, Intent, LIMIT, on_own_thread, safe};
use sha2::{Digest, Sha256};
use std::{
    io::Seek,
    path::{Path, PathBuf},
    process::Stdio,
};

type Result<T> = std::result::Result<T, String>;

pub(crate) struct Store {
    pub(crate) path: PathBuf,
}

fn path_text(path: &Path) -> Result<&str> {
    path.to_str().ok_or_else(|| "Git can’t read this folder name.".into())
}

fn alternate(path: &Path) -> Result<String> {
    // Git accepts a C-quoted element, including the platform's path separator.
    let path = path_text(path)?;
    Ok(format!("\"{}\"", path.replace('\\', "\\\\").replace('"', "\\\"")))
}

fn check(id: &str) -> Result<()> {
    if id.is_empty() || !id.bytes().all(|c| c.is_ascii_alphanumeric()) {
        return Err("Unknown worktree ID.".into());
    }
    Ok(())
}

impl Store {
    pub(crate) fn new(home: &Path, project: &Path) -> Self {
        let name = hex::encode(Sha256::digest(project.as_os_str().as_encoded_bytes()));
        Self {
            path: home.join("box/put-away-git").join(name),
        }
    }

    /// Only Kuvo writes here, with the project's objects visible while making a snapshot.
    pub(super) async fn begin(&self, git: Git, project: &Path) -> Result<(String, String)> {
        let project_objects = git
            .text(project, &["rev-parse", "--path-format=absolute", "--git-path", "objects"])
            .await?;
        if !self.path.join("HEAD").is_file() {
            kuvo_store::files::create_private_dirs(&self.path).map_err(|e| e.to_string())?;
            let format = git.text(project, &["rev-parse", "--show-object-format"]).await?;
            git.own(
                project,
                &[
                    "init",
                    "--quiet",
                    "--bare",
                    "--template=",
                    &format!("--object-format={format}"),
                    path_text(&self.path)?,
                ],
            )
            .await?;
        }
        Ok((
            path_text(&self.path.join("objects"))?.to_owned(),
            alternate(Path::new(&project_objects))?,
        ))
    }

    /// Read a snapshot through the project's filters, also before an older one moves over.
    pub(crate) fn reading(&self) -> Result<String> {
        let objects = self.path.join("objects");
        if objects.is_dir() {
            alternate(&objects)
        } else {
            Ok(String::new())
        }
    }

    pub(crate) async fn pin(&self, git: Git, project: &Path, id: &str, commit: &str) -> Result<()> {
        check(id)?;
        check(commit)?;
        let (_, source) = self.begin(git, project).await?;
        let dir = path_text(&self.path)?;
        let private = ["--git-dir", dir];
        let pin = format!("refs/kept/{id}");
        let old = git
            .text(
                project,
                &[&private[..], &["for-each-ref", "--format=%(objectname)", &pin]].concat(),
            )
            .await?;
        if old.is_empty() {
            // Copy everything Git would otherwise have to look up in the project,
            // skipping the histories already kept for its other worktrees.
            transfer(git, project, &private, &source, commit, &self.path).await?;
            git.write(project, &[&private[..], &["update-ref", &pin, commit, ""]].concat(), &[])
                .await?;
        } else if old != commit {
            return Err("Something else is kept under that name.".into());
        }
        // No alternate here. An incomplete copy cannot take the place of the original.
        git.stream(
            project,
            &[&private[..], &["rev-list", "--objects", "--missing=error", commit]].concat(),
            &[],
            Stdio::null(),
            Stdio::null(),
        )
        .await?;
        let path = self.path.clone();
        on_own_thread(git.low, move || {
            kuvo_store::files::sync_large_tree(&path, path.ancestors().nth(2).unwrap())
        })
        .await
        .and_then(|done| done)
        .map_err(|e| e.to_string())
    }

    /// The checkout needs the parents (HEAD, the index and history), never the
    /// snapshot tree. Even a local clone copies unreachable project objects.
    pub(crate) async fn restore(&self, git: Git, project: &Path, commit: &str) -> Result<()> {
        check(commit)?;
        let source = self.reading()?;
        if !source.is_empty() {
            transfer(git, project, &[], &source, &format!("{commit}^@"), &self.path).await?;
        }
        Ok(())
    }

    /// A stop after pinning but before the move was recorded. The first
    /// parent is the worktree's HEAD even when its original index has gone.
    pub(crate) async fn unfinished(&self, git: Git, id: &str) -> Result<Option<(String, String)>> {
        check(id)?;
        if !self.path.try_exists().map_err(|e| e.to_string())? {
            return Ok(None);
        }
        let pin = format!("refs/kept/{id}");
        let row = git.text(&self.path, &[
            "--git-dir", path_text(&self.path)?, "for-each-ref", "--format=%(objectname) %(parent)", &pin,
        ]).await?;
        if row.is_empty() { return Ok(None); }
        let mut ids = row.split_whitespace();
        match (ids.next(), ids.next()) {
            (Some(commit), Some(head)) => Ok(Some((commit.to_owned(), head.to_owned()))),
            _ => Err("Unreadable saved worktree.".into()),
        }
    }

    pub(crate) async fn drop_pin(&self, git: Git, id: &str, expected: Option<&str>) -> Result<()> {
        check(id)?;
        if !self.path.try_exists().map_err(|e| e.to_string())? {
            return Ok(());
        }
        let dir = path_text(&self.path)?;
        let pin = format!("refs/kept/{id}");
        let old = git
            .text(
                &self.path,
                &["--git-dir", dir, "for-each-ref", "--format=%(objectname)", &pin],
            )
            .await?;
        if !old.is_empty() {
            if expected.is_some_and(|expected| expected != old) {
                return Err("The saved worktree changed.".into());
            }
            git.write(&self.path, &["--git-dir", dir, "update-ref", "-d", &pin, &old], &[])
                .await?;
        }
        git.write(
            &self.path,
            &["--git-dir", dir, "-c", "gc.autoDetach=false", "gc", "--quiet", "--prune=now"],
            &[],
        )
        .await?;
        Ok(())
    }
}

/// Pack just the objects the destination doesn't already name. Keep lists and
/// packs off the command line and out of memory, even for a long history.
async fn transfer(git: Git, project: &Path, dest: &[&str], source: &str, tip: &str, scratch: &Path) -> Result<()> {
    let env = [
        ("GIT_ALTERNATE_OBJECT_DIRECTORIES", source),
        ("GIT_NO_REPLACE_OBJECTS", "1"),
        ("GIT_NO_LAZY_FETCH", "1"),
    ];
    let error = |e: std::io::Error| e.to_string();
    let mut names = tempfile::tempfile_in(scratch).map_err(error)?;
    let list = [dest, &["rev-list", "--objects", "--no-object-names", tip, "--not", "--all"]].concat();
    git.stream(project, &list, &env, Stdio::null(), names.try_clone().map_err(error)?.into())
        .await?;
    if names.metadata().map_err(error)?.len() == 0 {
        return Ok(());
    }
    names.rewind().map_err(error)?;
    let mut pack = tempfile::tempfile_in(scratch).map_err(error)?;
    git.stream(
        project,
        &[dest, &["pack-objects", "--quiet", "--stdout"]].concat(),
        &env,
        names.into(),
        pack.try_clone().map_err(error)?.into(),
    )
    .await?;
    pack.rewind().map_err(error)?;
    git.stream(
        project,
        &[dest, &DURABLE, &["index-pack", "--stdin"]].concat(),
        &[],
        pack.into(),
        Stdio::null(),
    )
    .await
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
        let out = safe::run_with_files(folder, args, Intent::Own, env, LIMIT, self.low, Some((input, output))).await?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).into_owned())
        }
    }
}
