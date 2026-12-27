//! A renamed original can still be open in an editor. Never discard
//! bytes written through that handle, even when Undo has already run.
use super::*;

impl Landing {
    fn attempts(&self) -> io::Result<Vec<(PathBuf, Attempt)>> {
        let mut attempts = Vec::new();
        for entry in fs::read_dir(&self.journal)? {
            let path = entry?.path();
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if !name.starts_with("attempt-") || !name.ends_with(".json") {
                continue;
            }
            let a: Attempt = serde_json::from_reader(kuvo_os::files::open_plain(&path)?)?;
            if format!("attempt-{}.json", a.id) != name {
                return Err(damaged());
            }
            a.ensure(self)?;
            attempts.push((path, a));
        }
        Ok(attempts)
    }
    pub(super) fn saves(&self) -> io::Result<Vec<String>> {
        let path = self.journal.join("saves.json");
        let mut saved: BTreeSet<String> = files::read_json(&path)?.unwrap_or_default();
        for (_, area) in self.attempts()? {
            for (name, edit) in &area.edits {
                for (side, proof) in [("old", &edit.before), ("back", &edit.after)] {
                    let Some(proof) = proof else { continue };
                    let held = area.name(name, side);
                    if !held.try_exists()? {
                        continue;
                    }
                    if !proof.identity.same(&held) {
                        return Err(changed(name));
                    }
                    if proof.matches(&held)? {
                        continue;
                    }
                    if !valid(name) || live::behind_link(&self.folder, name) {
                        return Err(changed(name));
                    }
                    for n in 1..=1000 {
                        let suffix = if n == 1 {
                            String::new()
                        } else {
                            format!(" {n}")
                        };
                        let leaf = Path::new(name)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .ok_or_else(damaged)?;
                        let other = Path::new(name)
                            .with_file_name(format!("{leaf} (saved during move){suffix}"));
                        let copy = self.folder.join(&other);
                        area.ensure(self)?;
                        if !proof.identity.same(&copy) {
                            match files::link_synced(&held, &copy) {
                                Ok(()) => {}
                                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && n < 1000 => {
                                    continue;
                                }
                                Err(e) => return Err(e),
                            }
                        }
                        if saved.insert(other.to_string_lossy().replace('\\', "/")) {
                            files::write_atomic(&path, &serde_json::to_vec(&saved)?)?;
                        }
                        break;
                    }
                }
            }
        }
        Ok(saved.into_iter().collect())
    }
    pub(super) fn settle(&self, plan: &mut Plan) -> io::Result<()> {
        let area = self.attempt(plan)?;
        if let Some(repo) = &plan.repo {
            area.release_git(self, repo)?;
        }
        plan.report.left.extend(self.saves()?);
        Ok(())
    }
    /// Only the caller knows when Undo has expired. Returning an error
    /// leaves these files under protection. The caller keeps the journal.
    pub fn retire(&self) -> io::Result<Vec<String>> {
        self.recover()?;
        let copies = self.saves()?;
        for (record, area) in self.attempts()? {
            for (name, edit) in &area.edits {
                for (side, proof) in [
                    ("new", &edit.after),
                    ("old", &edit.before),
                    ("back", &edit.after),
                ] {
                    let held = area.name(name, side);
                    if !held.try_exists()? {
                        continue;
                    }
                    let proof = proof.as_ref().ok_or_else(damaged)?;
                    if !proof.matches(&held)?
                        && !copies.iter().any(|p| {
                            valid(p)
                                && !live::behind_link(&self.folder, p)
                                && proof.identity.same(&self.folder.join(p))
                        })
                    {
                        return Err(changed(name));
                    }
                    files::remove_file_synced(&held)?;
                }
            }
            if let Some(change) = &area.stage {
                for (leaf, proof) in [
                    ("pending-index", &change.after),
                    ("previous-index", &change.before),
                ] {
                    let path = area.index().join(leaf);
                    if path.try_exists()? {
                        if !proof.as_ref().ok_or_else(damaged)?.matches(&path)? {
                            return Err(changed("The staged files"));
                        }
                        files::remove_file_synced(&path)?;
                    }
                }
            }
            if area.work() != area.index() {
                files::remove_empty_dir_synced(area.index())?;
            }
            files::remove_empty_dir_synced(area.work())?;
            files::remove_file_synced(&record)?;
        }
        Ok(copies)
    }
}
