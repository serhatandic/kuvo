//! Import the return into the private object directory first. Only the
//! selected commit and index enter the home repository, at publication.
use super::*;

/// Apply a return pack to the private base, without writing the worktree.
pub fn import(
    folder: &Path,
    cache: &Path,
    base: &Snapshot,
    archive: &Path,
) -> io::Result<Snapshot> {
    let scratch = tempfile::Builder::new().prefix("trip-").tempdir_in(cache)?;
    let unpacked = scratch.path().join("incoming");
    pack::unpacking(
        archive,
        &unpacked,
        &AtomicBool::new(false),
        pack::Budget::Copy,
    )?;
    let manifest: pack::Manifest =
        serde_json::from_reader(fs::File::open(unpacked.join("manifest.json"))?)?;
    if manifest.format_version != 2 || manifest.git != base.git.is_some() {
        return Err(damaged());
    }
    let mut incoming = base.clone();
    if !manifest.omitted.iter().all(|s| valid(s)) {
        return Err(damaged());
    }
    incoming.left.extend(manifest.omitted);
    if let Some(prior) = base.git.as_ref() {
        let changes = manifest.trip.ok_or_else(damaged)?;
        let git = Git::scratch(folder, cache)?;
        if manifest.bundle {
            git.import(&unpacked.join("bundle"))?;
        }
        git.restore(&changes, Some(prior))?;
        incoming.git = Some(changes.trees);
    } else {
        for (name, file) in manifest.files {
            if !valid(&name) || private(&name) || file.env {
                return Err(damaged());
            }
            if file.digest == pack::DELETED {
                incoming.files.remove(&name);
                continue;
            }
            let path = unpacked.join("files").join(&name);
            if !file.sent || !pack::valid_id(&file.digest) || !pack::verified(&path, &file.digest)?
            {
                return Err(damaged());
            }
            let kept = cache.join(&file.digest);
            if !kept.try_exists()? {
                files::replace_synced(&path, &kept)?;
            }
            incoming.files.insert(
                name,
                File {
                    digest: file.digest,
                    mode: if file.exec { "100755" } else { "100644" }.into(),
                },
            );
        }
    }
    Ok(incoming)
}

impl Landing {
    pub(super) fn repository(
        &self,
        git: &Git<'_>,
        base: &Trees,
        home: &Trees,
        away: &Trees,
        protected: &BTreeSet<String>,
        report: &mut Report,
    ) -> io::Result<Repository> {
        let mut to = home.head.clone();
        let unchanged = home.head == base.head && home.branch == base.branch;
        if away.head != base.head && away.head != home.head {
            if unchanged
                && home.index == base.index
                && base.branch.is_some()
                && away.branch == base.branch
                && let (Some(old), Some(new)) = (&base.head, &away.head)
                && git.ancestor(old, new)?
            {
                report.commits = git
                    .text(&["rev-list", "--count", &format!("{old}..{new}")])?
                    .parse()
                    .map_err(|_| damaged())?;
                to = Some(new.clone());
            } else {
                report.uncommitted = true;
            }
        }
        let mut repo = Repository {
            branch: home.branch.clone(),
            from: home.head.clone(),
            to,
            index: home.index.clone(),
            next: home.index.clone(),
        };
        if unchanged
            && home.index == base.index
            && !report.uncommitted
            && self.safe_index(git, &base.index, &away.index, protected)?
        {
            repo.next = away.index.clone();
        } else if away.index != base.index {
            report.kept_index = true;
            // Moving HEAD alone would turn unchanged local entries into
            // staged reversions of the incoming commit.
            if repo.from != repo.to {
                repo.to = repo.from.clone();
                report.uncommitted = true;
                report.commits = 0;
            }
        }
        Ok(repo)
    }

    fn safe_index(
        &self,
        git: &Git<'_>,
        old: &str,
        new: &str,
        protected: &BTreeSet<String>,
    ) -> io::Result<bool> {
        if old == new {
            return Ok(true);
        }
        if !git.protected()?.is_empty() {
            return Ok(false);
        }
        let old = git.tree(old)?;
        let new = git.tree(new)?;
        for name in old.keys().chain(new.keys()) {
            if old.get(name) == new.get(name) {
                continue;
            }
            if old
                .get(name)
                .zip(new.get(name))
                .is_some_and(|(a, b)| a.mode != b.mode)
                || excluded(protected, name)
                || [old.get(name), new.get(name)]
                    .into_iter()
                    .flatten()
                    .any(|f| f.mode == "120000")
                || !self.eligible(name)?
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(super) fn reverse_repo(&self, old: &Repository) -> io::Result<Repository> {
        let git = Git::scratch(&self.folder, &self.cache)?;
        let branch = git.optional(&["symbolic-ref", "-q", "HEAD"])?;
        if branch != old.branch {
            return Err(io::Error::other("This folder is on another branch now."));
        }
        let from = git.optional(&["rev-parse", "--verify", "--quiet", "HEAD"])?;
        if from != old.to {
            return Err(io::Error::other(
                "You’ve committed since the changes came home.",
            ));
        }
        let index = git.index_tree()?;
        let mut next = index.clone();
        if index == old.next && self.safe_index(&git, &old.next, &old.index, &BTreeSet::new())? {
            next = old.index.clone();
        } else if old.from != old.to {
            return Err(changed("The staged files"));
        }
        Ok(Repository {
            branch,
            from,
            to: old.from.clone(),
            index,
            next,
        })
    }
    pub(super) fn check_repository(&self, repo: &Repository) -> io::Result<()> {
        let git = Git::scratch(&self.folder, &self.cache)?;
        let head = git.optional(&["rev-parse", "--verify", "--quiet", "HEAD"])?;
        let branch = git.optional(&["symbolic-ref", "--quiet", "HEAD"])?;
        if branch != repo.branch || head != repo.from {
            return Err(changed("The branch"));
        }
        if git.index_tree()? != repo.index
            || !self.safe_index(&git, &repo.index, &repo.next, &BTreeSet::new())?
        {
            return Err(changed("The staged files"));
        }
        let dir = PathBuf::from(git.text(&["rev-parse", "--absolute-git-dir"])?);
        for marker in [
            "MERGE_HEAD",
            "rebase-apply",
            "rebase-merge",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
        ] {
            if dir.join(marker).try_exists()? {
                return Err(changed("The branch"));
            }
        }
        Ok(())
    }
    pub(super) fn stage_index(
        &self,
        attempt: &mut Attempt,
        repo: &Repository,
        step: &mut Step<'_>,
    ) -> io::Result<()> {
        self.check_repository(repo)?;
        if repo.index == repo.next && repo.from == repo.to {
            return Ok(());
        }
        let git = Git::scratch(&self.folder, &self.cache)?;
        let real = Git::at(&self.folder);
        let dir = attempt.git_dir()?;
        if dir.join("index.lock").try_exists()? {
            return Err(changed("The staged files"));
        }
        let target = Trees {
            branch: repo.branch.clone(),
            head: repo.to.clone(),
            index: repo.next.clone(),
            work: repo.next.clone(),
        };
        let have = repo.from.as_ref().map(|id| Trees {
            branch: None,
            head: None,
            index: id.clone(),
            work: id.clone(),
        });
        let pack = git.index_path()?.with_file_name("import");
        git.send(&target, have.as_ref(), &pack)?;
        real.import(&pack)?;
        step()?;
        if repo.index == repo.next {
            return Ok(());
        }
        let path = dir.join("index");
        let before = if path.try_exists()? {
            let original = attempt.index().join("previous-index");
            files::link_synced(&path, &original)?;
            step()?;
            Some(FileProof::read(&original)?)
        } else {
            None
        };
        // Build the complete index from the intended tree and validate
        // its actual stage entries, not a tree derived from a partial patch.
        git.run(&["read-tree", &repo.next])?;
        let want = git.tree(&repo.next)?;
        let rows = git.run(&["ls-files", "--stage", "-z"])?;
        let mut seen = BTreeMap::new();
        for line in utf8(&rows)?.split_terminator('\0') {
            let (meta, name) = line.split_once('\t').ok_or_else(damaged)?;
            let mut parts = meta.split_whitespace();
            let mode = parts.next().ok_or_else(damaged)?.to_owned();
            let digest = parts.next().ok_or_else(damaged)?.to_owned();
            if parts.next() != Some("0")
                || seen
                    .insert(name.to_owned(), File { mode, digest })
                    .is_some()
            {
                return Err(damaged());
            }
        }
        if seen != want || git.text(&["write-tree"])? != repo.next {
            return Err(damaged());
        }
        let ready = attempt.index().join("pending-index");
        files::write_new(&ready, &fs::read(git.index_path()?)?)?;
        step()?;
        attempt.stage = Some(Change {
            before,
            after: Some(FileProof::read(&ready)?),
        });
        Ok(())
    }
}

impl Attempt {
    fn git_dir(&self) -> io::Result<&Path> {
        Ok(&self.project.git.as_ref().ok_or_else(damaged)?.0)
    }
    fn reference(&self) -> String {
        format!("refs/kuvo/landings/{}", self.id)
    }
    pub fn committed(&self, job: &Landing, repo: &Repository) -> io::Result<bool> {
        if repo.from == repo.to {
            return Ok(false);
        }
        let git = Git::at(&job.folder);
        Ok(git.optional(&["rev-parse", "--verify", "--quiet", &self.reference()])? == repo.to)
    }
    pub fn release_git(&self, job: &Landing, repo: &Repository) -> io::Result<()> {
        self.unlock()?;
        if self.committed(job, repo)? {
            Git::at(&job.folder).run(&[
                "update-ref",
                "-d",
                &self.reference(),
                repo.to.as_deref().ok_or_else(damaged)?,
            ])?;
        }
        Ok(())
    }
    pub fn lock(&self, step: &mut Step<'_>) -> io::Result<()> {
        let Some(stage) = &self.stage else {
            return Ok(());
        };
        let dir = self.git_dir()?;
        let lock = dir.join("index.lock");
        let index = dir.join("index");
        let made = stage.after.as_ref().ok_or_else(damaged)?;
        if made.matches(&index)? {
            return Ok(());
        }
        if !lock.try_exists()? {
            files::link_synced(&self.index().join("pending-index"), &lock)?;
            step()?;
        }
        let old = match &stage.before {
            Some(before) => before.matches(&index)?,
            None => !index.try_exists()?,
        };
        if !old || !made.matches(&lock)? {
            return Err(changed("The staged files"));
        }
        Ok(())
    }
    pub fn unlock(&self) -> io::Result<()> {
        if let Some(stage) = &self.stage {
            let lock = self.git_dir()?.join("index.lock");
            if stage.after.as_ref().is_some_and(|p| p.identity.same(&lock)) {
                files::remove_file_synced(&lock)?;
            }
        }
        Ok(())
    }
    pub fn revert_index(&self) -> io::Result<()> {
        self.unlock()?;
        if let Some(stage) = &self.stage {
            let dir = self.git_dir()?;
            let index = dir.join("index");
            let lock = dir.join("index.lock");
            let made = stage.after.as_ref().ok_or_else(damaged)?;
            if !made.matches(&index)? {
                return Ok(());
            }
            if let Some(before) = &stage.before {
                let backup = self.index().join("previous-index");
                if !before.matches(&backup)? {
                    return Err(changed("The old index"));
                }
                if !before.identity.same(&lock) {
                    files::link_synced(&backup, &lock)?;
                }
                if made.matches(&index)? {
                    files::replace_synced(&lock, &index)?
                } else {
                    files::remove_file_synced(&lock)?;
                }
            } else {
                files::remove_file_synced(&index)?;
            }
        }
        Ok(())
    }
    pub fn publish_git(
        &self,
        job: &Landing,
        repo: &Repository,
        step: &mut Step<'_>,
    ) -> io::Result<()> {
        self.ensure(job)?;
        let dir = self.git_dir()?;
        let index = dir.join("index");
        if let Some(stage) = &self.stage {
            let made = stage.after.as_ref().ok_or_else(damaged)?;
            if !made.matches(&index)? {
                self.lock(step)?;
                job.check_repository(repo)?;
                files::replace_synced(&dir.join("index.lock"), &index)?;
                step()?;
            }
            if !made.matches(&index)? {
                return Err(changed("The staged files"));
            }
        } else {
            job.check_repository(repo)?;
        }
        if repo.from != repo.to {
            self.ensure(job)?;
            let branch = repo
                .branch
                .as_deref()
                .filter(|s| s.starts_with("refs/heads/"))
                .ok_or_else(damaged)?;
            let from = repo.from.as_deref().ok_or_else(damaged)?;
            let to = repo.to.as_deref().ok_or_else(damaged)?;
            Git::at(&job.folder).advance(branch, from, to, &self.reference())?;
            step()?;
        }
        Ok(())
    }
}
