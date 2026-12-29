//! read-tree is the one writer. A restart compares the working files to
//! both saved trees, then checks out just the paths still at the old value.
use super::*;

fn differences(git: &Git<'_>, tree: &str) -> io::Result<BTreeSet<String>> {
    git.run(&["read-tree", "--empty"])?;
    git.run(&["read-tree", "--no-sparse-checkout", tree])?;
    git.run(&["update-index", "-q", "--refresh"])?;
    Ok(
        utf8(&git.run(&["diff-files", "--no-renames", "--name-only", "-z"])?)?
            .split_terminator('\0')
            .map(str::to_owned)
            .collect(),
    )
}

impl Landing {
    pub(super) fn checkout(
        &self,
        p: &Plan,
        git: &Git<'_>,
        dry: bool,
        resume: bool,
        combination: Option<&[String; 2]>,
    ) -> io::Result<Vec<String>> {
        let (a, b) = match combination {
            Some([here, result]) => (here, result),
            None => (&p.before.work, &p.after.work),
        };
        // Even a result identical to home must still be eligible at publication.
        if a == b && combination.is_none() {
            return Ok(vec![]);
        }
        let old = git.tree(a)?;
        let new = git.tree(b)?;
        let names = old
            .keys()
            .chain(new.keys())
            .filter(|n| combination.is_some() || old.get(*n) != new.get(*n))
            .collect::<BTreeSet<_>>();
        let hidden = if combination.is_some() {
            self.hidden_inputs(p, git)?
        } else if p.plain {
            BTreeSet::new()
        } else {
            git.protected()?
        };
        let after = if resume {
            differences(git, b)?
        } else {
            BTreeSet::new()
        };
        let before = differences(git, a)?;
        let mut pending = BTreeMap::new();
        let mut skipped = vec![];
        for n in &names {
            let matches = |tree: &Map, diff: &BTreeSet<String>| -> io::Result<bool> {
                Ok(!diff.contains(*n)
                    && !self.blocked(n, tree, &hidden)?
                    && (combination.is_none() || combine::open_regular(&self.folder, n)?.is_some()))
            };
            if matches(&old, &before)? {
                if old.get(*n) != new.get(*n) {
                    pending.insert((*n).clone(), new.get(*n).cloned());
                }
            } else if !resume || !matches(&new, &after)? {
                skipped.push((*n).clone());
            }
        }
        if combination.is_some()
            && !resume
            && let Some(name) = skipped.first()
        {
            return Err(changed(name));
        }
        if pending.is_empty() {
            return Ok(skipped);
        }
        let partial;
        let target = if pending.len() == names.len() {
            b
        } else {
            partial = git.patch_tree(Some(a), &pending, a.len())?;
            differences(git, a)?;
            &partial
        };
        let mut args = vec!["read-tree", "--no-sparse-checkout", "-m", "-u", a, target];
        if dry {
            args.insert(1, "-n");
        }
        git.run(&args)?;
        if !dry {
            // A checkout can report success despite an individual I/O failure.
            let diff = differences(git, target)?;
            for name in pending.keys() {
                if diff.contains(name) || self.blocked(name, &new, &hidden)? {
                    return Err(changed(name));
                }
            }
        }
        Ok(skipped)
    }

    pub(super) fn check(&self, p: &Plan, git: &Git<'_>) -> io::Result<()> {
        self.available(p, git)?;
        let skipped = self.checkout(p, git, true, false, None)?;
        if p.action != Action::Land
            && let Some(name) = skipped.first()
        {
            return Err(changed(name));
        }
        Ok(())
    }
    pub fn preflight(&self) -> io::Result<()> {
        let p = self.plan(Action::Land)?;
        self.check(&p, &self.git(p.plain)?)
    }
    pub fn finish(&self) -> io::Result<Report> {
        let state = self.state()?.ok_or_else(damaged)?;
        let p = self.plan(state.action)?;
        if state.phase == Phase::Done {
            return Ok(p.report);
        }
        let git = self.git(p.plain)?;
        if let Some(pair) = state.combination {
            return self.publish_combination(p, &git, &pair);
        }
        if state.phase == Phase::Prepared {
            self.check(&p, &git)?;
            self.record(p.action, Phase::Writing)?;
        }
        self.publish(p, &git, state.phase == Phase::Writing)
    }
    pub(super) fn publish(&self, mut p: Plan, git: &Git<'_>, resume: bool) -> io::Result<Report> {
        if p.reverse.is_none() {
            self.available(&p, git)?;
            let skipped = self.checkout(&p, git, false, resume, None)?;
            p.report.left.extend(skipped);
            let published = self.publish_repo(&mut p, git)?;
            self.observe(&mut p, git, published)?;
            self.save(&p)?;
        }
        self.record(p.action, Phase::Done)?;
        Ok(p.report)
    }

    // A clean addition can still be ignored here when we keep home's
    // index. Retain only the known blob Git sees unchanged on disk.
    // Never add ignored files to the inventory used for sending.
    pub(super) fn observed(
        &self,
        git: &Git<'_>,
        snapshot: &Snapshot,
        expected: &str,
    ) -> io::Result<Trees> {
        let mut actual = self.current(git, snapshot)?;
        if snapshot.git.is_none() || actual.work == expected {
            return Ok(actual);
        }
        let work = git.tree(&actual.work)?;
        let planned = git.tree(expected)?;
        let mut extra = BTreeMap::new();
        for (name, file) in &planned {
            if !work.contains_key(name)
                && !private(name)
                && !self.blocked(name, &planned, &snapshot.left)?
            {
                extra.insert(name.clone(), Some(file.clone()));
            }
        }
        if !extra.is_empty() {
            let diff = differences(git, expected)?;
            extra.retain(|name, _| !diff.contains(name));
            actual.work = git.patch_tree(Some(&actual.work), &extra, actual.work.len())?;
        }
        Ok(actual)
    }

    // Undo starts from the result we actually saw. Its target reverses
    // owned edits only, never a concurrent commit, restage or extra file.
    pub(super) fn observe(&self, p: &mut Plan, git: &Git<'_>, published: bool) -> io::Result<()> {
        let snapshot = capture(&self.folder, &self.cache, &Disk::default())?;
        let actual = self.observed(git, &snapshot, &p.after.work)?;
        let mut reverse = actual.clone();
        if published
            && actual.branch == p.after.branch
            && actual.head == p.after.head
            && actual.index == p.after.index
        {
            reverse.head = p.before.head.clone();
            reverse.index = p.before.index.clone();
        }
        let before = git.tree(&p.before.work)?;
        let planned = git.tree(&p.after.work)?;
        let observed = git.tree(&actual.work)?;
        let mut undo = BTreeMap::new();
        let mut changes = 0;
        let left = p.report.left.iter().cloned().collect::<BTreeSet<_>>();
        for n in before.keys().chain(planned.keys()).collect::<BTreeSet<_>>() {
            if before.get(n) == planned.get(n) {
                continue;
            }
            changes += 1;
            if left.contains(n) {
                continue;
            }
            if observed.get(n) == planned.get(n) && !protected(&snapshot.left, n) {
                undo.insert(n.clone(), before.get(n).cloned());
            } else {
                p.report.left.push(n.clone());
            }
        }
        reverse.work = git.patch_tree(Some(&actual.work), &undo, actual.work.len())?;
        p.report.files = p.report.files.saturating_sub(changes) + undo.len();
        p.reverse = Some(reverse);
        p.after = actual;
        Ok(())
    }

    pub fn recover(&self) -> io::Result<()> {
        if self.state()?.is_some_and(|s| s.phase == Phase::Writing) {
            self.finish()?;
        }
        Ok(())
    }
}

impl Landing {
    /// A private destination has no live sessions before admission. Each
    /// pass starts at the last acknowledged tree. It may already be part
    /// way through checkout after a restart. Refuse any unrelated edits.
    pub(in crate::work::placements::trip) fn update_copy(
        &self,
        prior: &Snapshot,
        next: &Snapshot,
    ) -> io::Result<()> {
        let plain = prior.git.is_none();
        let git = self.git(plain)?;
        let tree = |s: &Snapshot| match &s.git {
            Some(t) => Ok(t.clone()),
            None => self.current(&git, s),
        };
        let before = tree(prior)?;
        let after = tree(next)?;
        if before.branch != after.branch {
            return Err(changed("The branch"));
        }
        let p = Plan {
            project: identity(&self.folder)?,
            action: Action::Land,
            plain,
            before,
            after,
            reverse: None,
            report: Report::default(),
        };
        self.available(&p, &git)?;
        if !plain && !self.matches_repo(&p, &git)? {
            return Err(changed("The staged files"));
        }
        if let Some(name) = self.checkout(&p, &git, false, true, None)?.first() {
            return Err(changed(name));
        }
        if !plain {
            let real = Git::at(&self.folder);
            let stored = git.index_path()?.with_file_name("pass");
            git.send(&p.after, Some(&p.before), &stored)?;
            real.import(&stored)?;
            if git.index_tree()? != p.after.index {
                real.run(&["read-tree", "-i", "-m", &p.before.index, &p.after.index])?;
            }
            if p.before.head != p.after.head
                && real.optional(&["rev-parse", "--verify", "--quiet", "HEAD"])? != p.after.head
            {
                let target = p.after.head.as_deref().ok_or_else(damaged)?;
                let empty = "0".repeat(target.len());
                real.run(&[
                    "update-ref",
                    "HEAD",
                    target,
                    p.before.head.as_deref().unwrap_or(&empty),
                ])?;
            }
        }
        Ok(())
    }
}
