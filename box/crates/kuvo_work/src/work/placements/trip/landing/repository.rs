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
        if away.head != base.head && away.head != home.head {
            if base.branch.is_some()
                && home.branch == base.branch
                && away.branch == base.branch
                && let (Some(old), Some(new)) = (&home.head, &away.head)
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
        let incoming = git.tree(&away.index)?;
        let current = git.tree(&home.index)?;
        let before = git.tree(&base.index)?;
        let committed = away
            .head
            .as_deref()
            .map(|id| git.tree(id))
            .transpose()?
            .unwrap_or_default();
        let mut delta = BTreeMap::new();
        for name in before.keys().chain(incoming.keys()) {
            if protected.contains(name)
                || current.get(name) != before.get(name)
                || current.get(name) == incoming.get(name)
            {
                continue;
            }
            if report.uncommitted && incoming.get(name) == committed.get(name) {
                continue;
            }
            delta.insert(name.clone(), incoming.get(name).cloned());
        }
        let next = git.patch_tree(Some(&home.index), &delta, home.index.len())?;
        Ok(Repository {
            branch: home.branch.clone(),
            from: home.head.clone(),
            to,
            index: home.index.clone(),
            next,
        })
    }

    pub(super) fn reverse_repo(&self, old: &Repository) -> io::Result<Repository> {
        let git = Git::scratch(&self.folder, &self.cache)?;
        let from = git.optional(&["rev-parse", "--verify", "--quiet", "HEAD"])?;
        let branch = git.optional(&["symbolic-ref", "-q", "HEAD"])?;
        let to = if branch == old.branch && from == old.to {
            old.from.clone()
        } else {
            from.clone()
        };
        let index = git.index_tree()?;
        if branch != old.branch {
            return Ok(Repository {
                branch,
                from,
                to,
                index: index.clone(),
                next: index,
            });
        }
        let current = git.tree(&index)?;
        let original = git.tree(&old.index)?;
        let landed = git.tree(&old.next)?;
        let protected = git.protected()?;
        let mut delta = BTreeMap::new();
        for name in original.keys().chain(landed.keys()) {
            if !protected.contains(name)
                && current.get(name) == landed.get(name)
                && current.get(name) != original.get(name)
            {
                delta.insert(name.clone(), original.get(name).cloned());
            }
        }
        let next = git.patch_tree(Some(&index), &delta, index.len())?;
        Ok(Repository {
            branch,
            from,
            to,
            index,
            next,
        })
    }

    pub(super) fn check_repository(&self, repo: &Repository) -> io::Result<()> {
        let git = Git::scratch(&self.folder, &self.cache)?;
        let head = git.optional(&["rev-parse", "--verify", "--quiet", "HEAD"])?;
        let branch = git.optional(&["symbolic-ref", "--quiet", "HEAD"])?;
        if branch != repo.branch || head != repo.from && head != repo.to {
            return Err(changed("The branch"));
        }
        let index = git.index_tree()?;
        if index != repo.index && index != repo.next {
            return Err(changed("The staged files"));
        }
        let at = PathBuf::from(git.text(&["rev-parse", "--absolute-git-dir"])?);
        for marker in [
            "MERGE_HEAD",
            "rebase-apply",
            "rebase-merge",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
        ] {
            if at.join(marker).try_exists()? {
                return Err(changed("The branch"));
            }
        }
        Ok(())
    }

    pub(super) fn publish_repository(
        &self,
        repo: &Repository,
        back: bool,
        step: &mut Step<'_>,
    ) -> io::Result<()> {
        self.check_repository(repo)?;
        let git = Git::scratch(&self.folder, &self.cache)?;
        let real = Git::at(&self.folder);
        let (from, to, old, new) = if back {
            (&repo.to, &repo.from, &repo.next, &repo.index)
        } else {
            (&repo.from, &repo.to, &repo.index, &repo.next)
        };
        if old != new || from != to {
            let staged = tempfile::Builder::new()
                .prefix("trip-")
                .tempdir_in(&self.cache)?;
            let pack = staged.path().join("objects");
            let target = Trees {
                branch: repo.branch.clone(),
                head: to.clone(),
                index: new.clone(),
                work: new.clone(),
            };
            let mut have = target.clone();
            have.head = from.clone();
            // The original index may not be a stored tree in the real repository.
            // Exclude only commits it actually holds, never a private tree.
            if let Some(head) = &from {
                have.index = head.clone();
                have.work = head.clone();
            }
            git.send(&target, from.is_some().then_some(&have), &pack)?;
            real.import(&pack)?;
            step()?;
        }
        if old != new && git.index_tree()? != *new {
            let dir = PathBuf::from(real.text(&["rev-parse", "--absolute-git-dir"])?);
            let lock = dir.join("index.lock");
            let index = dir.join("index");
            let temp = self.cache.join("index");
            // Git writers all take index.lock. Recheck under the lock before
            // publishing. Keep the original flags on every untouched entry.
            // The lock must be recognisable after a restart. Link the
            // prepared index under Git's lock name in one operation. Never
            // adopt or unlink another program's lock.
            let ready = self.journal.join("pending-index");
            let same = || -> io::Result<bool> {
                let one = kuvo_os::files::file_stamp(&ready)?;
                let other = kuvo_os::files::file_stamp(&lock)?;
                Ok(one.device == other.device && one.file == other.file)
            };
            if lock.try_exists()? {
                if !same().unwrap_or(false) {
                    return Err(changed("The staged files"));
                }
                files::remove_file_synced(&lock)?;
            }
            let stamp = if index.try_exists()? {
                let stamp = kuvo_os::files::file_stamp(&index)?;
                files::write_generated(&temp, |into| {
                    io::copy(&mut kuvo_os::files::open_plain(&index)?, into).map(|_| ())
                })?;
                Some(stamp)
            } else {
                None
            };
            let prior = git.tree(old)?;
            let next = git.tree(new)?;
            let mut delta = BTreeMap::new();
            for name in prior.keys().chain(next.keys()) {
                if prior.get(name) != next.get(name) {
                    delta.insert(name.clone(), next.get(name).cloned());
                }
            }
            if git.edit_index(&delta, new.len())? != *new {
                return Err(damaged());
            }
            files::write_atomic(&ready, &fs::read(&temp)?)?;
            step()?;
            files::link_synced(&ready, &lock)?;
            step()?;
            let result = (|| {
                let current = if index.try_exists()? {
                    Some(kuvo_os::files::file_stamp(&index)?)
                } else {
                    None
                };
                if !same()? || current != stamp || git.index_tree()? != *old {
                    return Err(changed("The staged files"));
                }
                files::replace_synced(&lock, &index)
            })();
            if result.is_err() && same().unwrap_or(false) {
                let _ = files::remove_file_synced(&lock);
            }
            result?;
            files::remove_file_synced(&ready)?;
            step()?;
        }
        if from != to {
            let branch = repo
                .branch
                .as_deref()
                .filter(|b| b.starts_with("refs/heads/"))
                .ok_or_else(damaged)?;
            let (from, to) = (
                from.as_deref().ok_or_else(damaged)?,
                to.as_deref().ok_or_else(damaged)?,
            );
            git::check_oid(from)?;
            git::check_oid(to)?;
            if real.text(&["rev-parse", "--verify", "HEAD"])? != to {
                real.run(&["update-ref", branch, to, from])?;
                step()?;
            }
        }
        Ok(())
    }
}
