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
    import_from(folder, cache, base, archive, None)
}

pub(in crate::work::placements::trip) fn import_from(
    folder: &Path,
    cache: &Path,
    base: &Snapshot,
    archive: &Path,
    original: Option<&Path>,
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
    if let Some(path) = original {
        let files = if let Some(git) = &incoming.git {
            Git::scratch(folder, cache)?.tree(&git.work)?
        } else {
            incoming.files.clone()
        };
        manifest.original.ok_or_else(damaged)?.save(path, files)?;
    }
    Ok(incoming)
}

impl Landing {
    pub(super) fn repository(
        &self,
        git: &Git<'_>,
        p: &mut Plan,
        base: &Trees,
        away: &Trees,
        local: &Map,
        left: &BTreeSet<String>,
    ) -> io::Result<()> {
        let home = &p.before;
        let mut take = home.head == base.head
            && home.branch == base.branch
            && home.index == base.index
            && git.protected()?.is_empty();
        let commits = away.head != base.head && away.head != home.head;
        if commits {
            take &= match (&base.head, &away.head) {
                (Some(a), Some(b)) if base.branch.is_some() && base.branch == away.branch => {
                    git.ancestor(a, b)?
                }
                _ => false,
            };
        }
        if away.index != base.index {
            // A reduced base can lose staged-only blobs. When home
            // keeps its own index, preserve every distinct incoming stage.
            let old = if !take
                && self
                    .cache
                    .parent()
                    .is_some_and(|d| d.join("digests").is_file())
                && git.run(&["cat-file", "-e", &base.index]).is_err()
            {
                Map::new()
            } else {
                git.tree(&base.index)?
            };
            let incoming = git.tree(&away.index)?;
            let changed = old
                .keys()
                .chain(incoming.keys())
                .filter(|n| old.get(*n) != incoming.get(*n))
                .collect::<BTreeSet<_>>();
            for name in &changed {
                if compare::unsupported(old.get(*name), incoming.get(*name))
                    || self.blocked(name, local, left)?
                {
                    take = false;
                }
            }
            if !take {
                p.report.kept_index = true;
                // A staged-only file might exist in neither working tree.
                let work = git.tree(&away.work)?;
                for name in changed {
                    if let Some(file) = incoming.get(name)
                        && work.get(name) != Some(file)
                    {
                        self.copy_side(git, "staged", name, file)?;
                    }
                }
            }
        }
        if take {
            p.after.index = away.index.clone();
            if commits && let (Some(a), Some(b)) = (&base.head, &away.head) {
                p.after.head = Some(b.clone());
                p.report.commits = git
                    .text(&["rev-list", "--count", &format!("{a}..{b}")])?
                    .parse()
                    .map_err(|_| damaged())?;
            }
        } else {
            p.report.uncommitted = commits;
        }
        Ok(())
    }

    pub(super) fn available(&self, p: &Plan, git: &Git<'_>) -> io::Result<()> {
        if p.project != identity(&self.folder)? {
            return Err(changed("The folder"));
        }
        if p.plain {
            return Ok(());
        }
        let dir = PathBuf::from(git.text(&["rev-parse", "--absolute-git-dir"])?);
        if dir.join("index.lock").try_exists()? {
            return Err(io::Error::other(
                "Git has locked the staging area. Try again when it’s finished.",
            ));
        }
        for marker in [
            "MERGE_HEAD",
            "rebase-apply",
            "rebase-merge",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
        ] {
            if dir.join(marker).try_exists()? {
                return Err(io::Error::other(
                    "Finish the merge or rebase in this folder, then try again.",
                ));
            }
        }
        Ok(())
    }

    /// A restarted checkout may have installed the index but not advanced
    /// the branch yet. Any other Git state belongs to the person.
    pub(super) fn matches_repo(&self, p: &Plan, git: &Git<'_>) -> io::Result<bool> {
        let head = git.optional(&["rev-parse", "--verify", "--quiet", "HEAD"])?;
        let index = git.index_tree()?;
        Ok(
            git.optional(&["symbolic-ref", "-q", "HEAD"])? == p.before.branch
                && (head == p.before.head || head == p.after.head)
                && (index == p.before.index || index == p.after.index)
                && git.protected()?.is_empty(),
        )
    }

    pub(super) fn publish_repo(&self, p: &mut Plan, git: &Git<'_>) -> io::Result<bool> {
        if p.plain {
            return Ok(false);
        }
        self.available(p, git)?;
        let staged = p.before.index != p.after.index;
        let commits = p.before.head != p.after.head;
        if !staged && !commits {
            return Ok(false);
        }
        let old = git.tree(&p.before.index)?;
        let new = git.tree(&p.after.index)?;
        let work = git.tree(&p.after.work)?;
        // A staged-only addition can collide with an ignored file even
        // though it didn't participate in checkout at all.
        let changed = old
            .keys()
            .chain(new.keys())
            .filter(|n| old.get(*n) != new.get(*n))
            .collect::<BTreeSet<_>>();
        for n in &changed {
            if self.blocked(n, &work, &BTreeSet::new())? && !p.report.left.contains(n) {
                p.report.left.push((*n).clone());
            }
        }
        if p.report.left.is_empty() && self.matches_repo(p, git)? {
            match self.install_repo(p, git) {
                Ok(()) => return Ok(true),
                Err(e) => {
                    self.available(p, git)?;
                    if self.matches_repo(p, git)? {
                        return Err(e);
                    }
                }
            }
        }
        p.report.kept_index |= staged;
        p.report.uncommitted |= commits;
        p.report.commits = 0;
        for n in changed {
            if let Some(file) = new.get(n)
                && (work.get(n) != Some(file) || p.report.left.contains(n))
            {
                self.copy_side(git, "staged", n, file)?;
            }
        }
        Ok(false)
    }

    fn install_repo(&self, p: &Plan, git: &Git<'_>) -> io::Result<()> {
        let real = Git::at(&self.folder);
        let pack = git.index_path()?.with_file_name("publish");
        let target = Trees {
            work: p.before.index.clone(),
            ..p.after.clone()
        };
        let have = p.before.head.as_ref().map(|h| Trees {
            head: None,
            index: h.clone(),
            work: h.clone(),
            branch: None,
        });
        git.send(&target, have.as_ref(), &pack)?;
        real.import(&pack)?;
        if !self.matches_repo(p, git)? {
            return Err(changed("The staged files"));
        }
        if git.index_tree()? != p.after.index {
            // Two-tree merge under Git's lock refuses an overlapping restage.
            real.run(&["read-tree", "-i", "-m", &p.before.index, &p.after.index])?;
            if git.index_tree()? != p.after.index {
                return Err(changed("The staged files"));
            }
        }
        if p.before.head != p.after.head
            && real.optional(&["rev-parse", "--verify", "--quiet", "HEAD"])? != p.after.head
        {
            real.advance(
                p.before.branch.as_deref().ok_or_else(damaged)?,
                p.before.head.as_deref().ok_or_else(damaged)?,
                p.after.head.as_deref().ok_or_else(damaged)?,
            )?;
        }
        Ok(())
    }
}
