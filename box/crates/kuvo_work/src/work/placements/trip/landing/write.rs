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
    fn checkout(
        &self,
        p: &Plan,
        git: &Git<'_>,
        dry: bool,
        resume: bool,
    ) -> io::Result<Vec<String>> {
        let a = &p.before.work;
        let b = &p.after.work;
        if a == b {
            return Ok(vec![]);
        }
        let old = git.tree(a)?;
        let new = git.tree(b)?;
        let names = old
            .keys()
            .chain(new.keys())
            .filter(|n| old.get(*n) != new.get(*n))
            .collect::<BTreeSet<_>>();
        let hidden = if p.plain {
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
                Ok(!diff.contains(*n) && !self.blocked(n, tree, &hidden)?)
            };
            if matches(&old, &before)? {
                pending.insert((*n).clone(), new.get(*n).cloned());
            } else if !resume {
                return Err(changed(n));
            } else if !matches(&new, &after)? {
                skipped.push((*n).clone());
            }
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
        self.check_repo(p, git, false)?;
        self.checkout(p, git, true, false)?;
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
        if state.phase == Phase::Prepared {
            self.check(&p, &git)?;
            self.record(p.action, Phase::Writing)?;
        }
        self.publish(p, &git, state.phase == Phase::Writing)
    }
    pub(super) fn publish(&self, mut p: Plan, git: &Git<'_>, resume: bool) -> io::Result<Report> {
        self.check_repo(&p, git, resume)?;
        let skipped = self.checkout(&p, git, false, resume)?;
        if !skipped.is_empty() {
            let old = git.tree(&p.before.work)?;
            let delta = skipped
                .iter()
                .map(|n| (n.clone(), old.get(n).cloned()))
                .collect();
            p.after.work = git.patch_tree(Some(&p.after.work), &delta, p.after.work.len())?;
            p.report.files = p.report.files.saturating_sub(skipped.len());
            p.report.left.extend(skipped);
            self.save(&p)?;
        }
        self.publish_repo(&p, git)?;
        self.record(p.action, Phase::Done)?;
        Ok(p.report)
    }
    pub fn recover(&self) -> io::Result<()> {
        if self.state()?.is_some_and(|s| s.phase == Phase::Writing) {
            self.finish()?;
        }
        Ok(())
    }
}
