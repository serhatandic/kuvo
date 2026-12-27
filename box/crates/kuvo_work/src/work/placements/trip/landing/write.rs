//! Before touching any original the whole attempt is recoverable. The
//! new files, original locations, index, phase records and identity proof
//! are ready. Rollback uses renames, never a new copy of the contents.
use super::*;

fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    kuvo_os::files::publish_new_alone(from, to)?;
    files::sync_parent(to)?;
    files::remove_file_synced(from)?;
    files::sync_parent(from)
}
fn present(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

impl Landing {
    pub fn finish(&self) -> io::Result<Report> {
        self.start_writing(&mut || Ok(()))
    }

    fn reserve_phases(&self, action: Action, step: &mut Step<'_>) -> io::Result<()> {
        for (name, phase) in [
            ("rollback", Phase::RollingBack),
            ("done", Phase::Done),
            ("restored", Phase::Prepared),
        ] {
            let bytes = serde_json::to_vec(&State {
                version: 1,
                action,
                phase,
            })?;
            files::write_atomic(&self.dir(action).join(name), &bytes)?;
            step()?;
        }
        Ok(())
    }
    fn advance(&self, action: Action, name: &str) -> io::Result<()> {
        files::replace_synced(
            &self.dir(action).join(name),
            &self.journal.join("state.json"),
        )
    }

    /// Called before admitting a returning conversation. Repeat the
    /// checks after a long handoff or when combining changed the plan.
    pub fn preflight(&self) -> io::Result<()> {
        let state = self.state()?.ok_or_else(damaged)?;
        if state.phase != Phase::Prepared {
            return Err(damaged());
        }
        let plan = self.plan(state.action)?;
        self.stage(&plan, &mut || Ok(()))?;
        Ok(())
    }

    fn stage(&self, plan: &Plan, step: &mut Step<'_>) -> io::Result<Attempt> {
        let mut area = self.workspace(plan)?;
        let mut disk = Disk::here(area.work())?;
        if cfg!(windows) {
            disk.path_limit = Some(259usize.saturating_sub(self.folder.as_os_str().len()));
        }
        disk.check(
            plan.edits
                .keys()
                .chain(plan.conflicts.keys())
                .map(String::as_str),
        )?;
        for (name, edit) in &plan.edits {
            area.ensure(self)?;
            if !self.eligible(name)? || self.current(name)? != edit.before {
                return Err(changed(name));
            }
            let path = self.folder.join(name);
            let parent = path.parent().ok_or_else(damaged)?;
            for ancestor in parent.ancestors() {
                if present(ancestor)? {
                    if !fs::symlink_metadata(ancestor)?.is_dir() || !area.local(ancestor)? {
                        return Err(changed(name));
                    }
                    break;
                }
            }
            let before = if let Some(old) = &edit.before {
                kuvo_os::files::movable(&path).map_err(|_| changed(name))?;
                let proof = FileProof::read(&path)?;
                if proof.digest != old.digest || !area.local(&path)? {
                    return Err(changed(name));
                }
                self.bytes(old)?;
                Some(proof)
            } else {
                None
            };
            let after = if let Some(file) = &edit.after {
                let prepared = area.name(name, "new");
                let data = self.bytes(file)?;
                files::write_generated_new(&prepared, |target| {
                    use std::io::Write;
                    target.write_all(&data)?;
                    #[cfg(target_os = "macos")]
                    if before.is_some() {
                        kuvo_os::files::copy_access_and_attributes(&path, target)?;
                    }
                    Ok(())
                })?;
                step()?;
                let mode = before.as_ref().map_or(edit.bits, |f| f.bits);
                kuvo_os::files::set_permission_bits(&prepared, mode)?;
                fs::File::open(&prepared)?.sync_all()?;
                step()?;
                let proof = FileProof::read(&prepared)?;
                if proof.digest != file.digest {
                    return Err(damaged());
                }
                Some(proof)
            } else {
                None
            };
            area.edits.insert(name.clone(), Change { before, after });
        }
        if let Some(repo) = &plan.repo {
            self.stage_index(&mut area, repo, step)?;
        }
        let proof = serde_json::to_vec(&area)?;
        files::write_new(
            &self.journal.join(format!("attempt-{}.json", area.id)),
            &proof,
        )?;
        step()?;
        files::write_atomic(&self.dir(plan.action).join("attempt.json"), &proof)?;
        step()?;
        self.reserve_phases(plan.action, step)?;
        Ok(area)
    }

    pub(super) fn start_writing(&self, step: &mut Step<'_>) -> io::Result<Report> {
        let state = self.state()?.ok_or_else(damaged)?;
        let mut plan = self.plan(state.action)?;
        if state.phase == Phase::Done {
            self.settle(&mut plan)?;
            return Ok(plan.report);
        }
        if !plan.conflicts.is_empty() {
            return Err(io::Error::other("Some files still need combining."));
        }
        if state.phase == Phase::RollingBack {
            self.rollback(&plan, step)?;
            return Err(changed("The project"));
        }
        let area = if state.phase == Phase::Prepared {
            let a = self.stage(&plan, step)?;
            self.record(plan.action, Phase::Writing)?;
            step()?;
            a
        } else {
            self.attempt(&plan)?
        };
        let mut stopped = false;
        let result = area.publish(self, &plan, &mut || {
            let next = step();
            stopped = next.is_err();
            next
        });
        if let Err(err) = result {
            if !stopped {
                area.ensure(self)?;
                if let Some(repo) = &plan.repo
                    && area.committed(self, repo)?
                {
                    return Err(err);
                }
                // Even if recording the decision fails, restore the
                // originals. No journal allocation is needed to do so.
                let recorded = self.advance(plan.action, "rollback");
                self.rollback(&plan, step)?;
                recorded?;
            }
            return Err(err);
        }
        self.advance(plan.action, "done")?;
        step()?;
        self.settle(&mut plan)?;
        Ok(plan.report)
    }
    pub fn recover(&self) -> io::Result<()> {
        let Some(state) = self.state()? else {
            return Ok(());
        };
        match state.phase {
            Phase::Prepared => Ok(()),
            Phase::Done => self.settle(&mut self.plan(state.action)?),
            Phase::Writing => self.finish().map(|_| ()),
            Phase::RollingBack => self.rollback(&self.plan(state.action)?, &mut || Ok(())),
        }
    }
    fn rollback(&self, plan: &Plan, step: &mut Step<'_>) -> io::Result<()> {
        let area = self.attempt(plan)?;
        area.revert_index()?;
        step()?;
        for (name, change) in area.edits.iter().rev() {
            area.ensure(self)?;
            if live::behind_link(&self.folder, name) {
                return Err(changed(name));
            }
            let path = self.folder.join(name);
            let old = area.name(name, "old");
            if let Some(own) = &change.after
                && own.matches(&path)?
                && self.eligible(name)?
            {
                let out = area.name(name, "back");
                if !present(&out)? {
                    move_new(&path, &out)?;
                    step()?;
                }
            }
            if let Some(original) = &change.before
                && original.identity.same(&old)
            {
                // A concurrent save always wins, even if it has the
                // planned contents. Keep the displaced original as well.
                if !present(&path)? {
                    area.ensure(self)?;
                    move_new(&old, &path)?;
                    step()?;
                }
            }
        }
        self.advance(plan.action, "restored")?;
        step()
    }
}

impl Attempt {
    fn publish(&self, job: &Landing, plan: &Plan, step: &mut Step<'_>) -> io::Result<()> {
        self.ensure(job)?;
        if let Some(repo) = &plan.repo
            && self.committed(job, repo)?
        {
            return Ok(());
        }
        self.lock(step)?;
        for (name, change) in &self.edits {
            self.ensure(job)?;
            let path = job.folder.join(name);
            let old = self.name(name, "old");
            let new = self.name(name, "new");
            if !job.eligible(name)? {
                return Err(changed(name));
            }
            if let Some(made) = &change.after
                && made.matches(&path)?
            {
                continue;
            }
            if let Some(before) = &change.before {
                if !present(&old)? {
                    if !before.matches(&path)?
                        || before.bits
                            != kuvo_os::files::permission_bits(&fs::symlink_metadata(&path)?)
                    {
                        return Err(changed(name));
                    }
                    self.ensure(job)?;
                    move_new(&path, &old)?;
                    step()?;
                    if !before.identity.same(&old) {
                        return Err(changed(name));
                    }
                } else if !before.identity.same(&old) {
                    return Err(changed(name));
                }
            }
            self.ensure(job)?;
            if present(&path)? || live::behind_link(&job.folder, name) {
                return Err(changed(name));
            }
            if let Some(after) = &change.after {
                if !after.matches(&new)? {
                    return Err(damaged());
                }
                if let Some(parent) = path.parent()
                    && !parent.try_exists()?
                {
                    files::create_private_dirs(parent)?;
                    step()?;
                }
                self.ensure(job)?;
                if live::behind_link(&job.folder, name) {
                    return Err(changed(name));
                }
                move_new(&new, &path).map_err(|_| changed(name))?;
                step()?;
            }
        }
        if let Some(repo) = &plan.repo {
            self.publish_git(job, repo, step)?
        }
        Ok(())
    }
}
