//! An interruption is recovered from the intent plus the original files
//! moved aside. No retry overwrites a third version that appeared meanwhile.
use super::*;

impl Landing {
    fn protected(&self, plan: &Plan) -> io::Result<()> {
        if !fs::symlink_metadata(&self.folder)?.is_dir() {
            return Err(damaged());
        }
        if let Some(repo) = &plan.repo {
            self.check_repository(repo)?;
            let protected = Git::at(&self.folder).protected()?;
            if let Some(name) = plan.edits.keys().find(|name| protected.contains(*name)) {
                return Err(changed(name));
            }
        }
        Ok(())
    }

    pub fn finish(&self) -> io::Result<Report> {
        self.start_writing(&mut || Ok(()))
    }

    pub(super) fn start_writing(&self, step: &mut Step<'_>) -> io::Result<Report> {
        let state = self.state()?.ok_or_else(damaged)?;
        let plan = self.plan(state.action)?;
        if state.phase == Phase::Done {
            return Ok(plan.report);
        }
        if !plan.conflicts.is_empty() {
            return Err(io::Error::other("Some files still need combining."));
        }
        if state.phase == Phase::RollingBack {
            self.rollback(&plan)?;
            return Err(changed("The project"));
        }
        if state.phase == Phase::Prepared {
            self.protected(&plan)?;
            for (name, edit) in &plan.edits {
                if self.current(name)? != edit.before {
                    return Err(changed(name));
                }
                if let Some(file) = &edit.after {
                    self.bytes(file)?;
                }
            }
            self.record(plan.action, Phase::Writing)?;
            step()?;
        }
        // The test observer aborts *outside* error handling to model a crash,
        // including immediately after a successful individual publish.
        let mut stopped = false;
        let result = self.protected(&plan).and_then(|_| {
            self.write(&plan, false, &mut || {
                let result = step();
                stopped = result.is_err();
                result
            })
        });
        if let Err(error) = result {
            if !stopped {
                self.record(plan.action, Phase::RollingBack)?;
                self.rollback(&plan)?;
            }
            return Err(error);
        }
        self.record(plan.action, Phase::Done)?;
        step()?;
        Ok(plan.report)
    }

    pub fn recover(&self) -> io::Result<()> {
        let Some(state) = self.state()? else {
            return Ok(());
        };
        match state.phase {
            Phase::Prepared | Phase::Done => Ok(()),
            Phase::Writing => self.finish().map(|_| ()),
            Phase::RollingBack => self.rollback(&self.plan(state.action)?),
        }
    }

    fn rollback(&self, plan: &Plan) -> io::Result<()> {
        self.write(plan, true, &mut || Ok(()))?;
        self.record(plan.action, Phase::Prepared)
    }

    fn write(&self, plan: &Plan, back: bool, step: &mut Step<'_>) -> io::Result<()> {
        let dir = self.dir(plan.action);
        let held = live::Aside {
            folder: self.folder.clone(),
            into: dir.join(if back { "undoing" } else { "originals" }),
        };
        let originals = live::Aside {
            folder: self.folder.clone(),
            into: dir.join("originals"),
        };
        if !fs::symlink_metadata(&self.folder)?.is_dir() {
            return Err(damaged());
        }
        for (name, edit) in &plan.edits {
            let (old, new) = if back {
                (&edit.after, &edit.before)
            } else {
                (&edit.before, &edit.after)
            };
            // A later path may have been changed or removed by another
            // writer before we reached it. Only undo our own publications.
            let proof = dir.join("created").join(hex::encode(Sha256::digest(name)));
            if back {
                if let Some(original) = &edit.before {
                    if !originals.at(name, &original.digest).is_file() {
                        continue;
                    }
                } else {
                    let Some(bytes) = files::read(&proof)? else {
                        continue;
                    };
                    let Ok(stamp) = kuvo_os::files::file_stamp(&self.folder.join(name)) else {
                        continue;
                    };
                    if bytes != format!("{}-{}", stamp.device, stamp.file).as_bytes() {
                        continue;
                    }
                }
            }
            let now = self.current(name)?;
            if now == *new {
                continue;
            }
            let moved = old
                .as_ref()
                .is_some_and(|file| held.at(name, &file.digest).is_file());
            if &now != old && !(now.is_none() && (moved || back)) {
                if back {
                    continue;
                }
                return Err(changed(name));
            }
            if let Some(file) = now {
                if file.mode == "120000" {
                    return Err(changed(name));
                }
                let at = self.folder.join(name);
                if kuvo_os::files::file_stamp(&at)?.device
                    != kuvo_os::files::file_stamp(&dir.join("plan.json"))?.device
                {
                    return Err(io::Error::other(format!(
                        "Keep {name} on the same disk as Kuvo to bring it home."
                    )));
                }
                if !held.take(name, &file.digest)? {
                    return Err(changed(name));
                }
                files::sync_parent(&held.at(name, &file.digest))?;
                step()?;
            }
            if let Some(file) = new {
                let bytes = self.bytes(file)?;
                if file.mode == "120000" {
                    return Err(changed(name));
                }
                let prepared = dir.join("publish");
                files::write_atomic(&prepared, &bytes)?;
                kuvo_os::files::set_permission_bits(&prepared, edit.bits)?;
                step()?;
                if !back && old.is_none() {
                    let stamp = kuvo_os::files::file_stamp(&prepared)?;
                    files::write_atomic(
                        &proof,
                        format!("{}-{}", stamp.device, stamp.file).as_bytes(),
                    )?;
                    step()?;
                }
                if !live::place(&self.folder, name, &prepared)? {
                    return Err(changed(name));
                }
                files::sync_parent(&self.folder.join(name))?;
                step()?;
            }
        }
        if let Some(repo) = &plan.repo {
            self.publish_repository(repo, back, step)?;
        }
        Ok(())
    }
}
