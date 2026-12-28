//! The original may be on an unplugged disk. Rebuild only from the private
//! incoming trees. Never create an empty project at the old mount point.
use super::*;

fn materialize(at: &Path, cache: &Path, dest: &Path) -> io::Result<()> {
    let shot: Snapshot = read(&at.join("base.json"))?;
    let scratch = tempfile::Builder::new().prefix("trip-").tempdir_in(cache)?;
    let pack = scratch.path().join("project");
    if let Some(trees) = shot.git {
        Git::plain(cache, cache)?.send(&trees, None, &pack)?;
        fs::create_dir(dest)?;
        let git = Git::at(dest);
        git.run(&["init", "--quiet"])?;
        git.import(&pack)?;
        git.install(&trees)?;
    } else {
        shot.pack(cache, cache, None, &pack)?;
        receive(&pack, dest, None)?;
    }
    Ok(())
}

impl Placements {
    pub(super) async fn separate(&self, id: &str, row: &Record) -> io::Result<Value> {
        let (at, base, kept, landing) = job(&self.home, id)?;
        let _lock = guard(&self.home, &kept)?;
        let state = journal(&at)?;
        landing.verify(state.action, &kept.identity)?;
        if !at.join("admitted").is_file()
            || files::read(&marker(&self.home, &kept))?.as_deref() != Some(id.as_bytes())
        {
            return Err(damaged());
        }
        let folder = match state.result {
            Resolution::Separate { ready: true, .. } => return shown(&self.home, id),
            Resolution::Separate {
                folder,
                identity: stamp,
                ..
            } if same_folder(&folder, &stamp).unwrap_or(false) => folder,
            Resolution::Wait(_) | Resolution::Separate { .. }
                if !same_folder(&row.folder, &kept.identity).unwrap_or(false) =>
            {
                let name = row.origin.as_ref().ok_or_else(damaged)?.project.clone();
                let target = self.new_folder(&name)?;
                let stage = tempfile::Builder::new()
                    .prefix(".kuvo-")
                    .tempdir_in(target.parent().ok_or_else(damaged)?)?;
                let path = stage.path().join("project");
                let (source, dest) = (at.clone(), path.clone());
                blocking(move || materialize(&source, &base.join("base"), &dest)).await?;
                let stamp = identity(&path)?;
                resolve(
                    &at,
                    Resolution::Separate {
                        folder: target.clone(),
                        identity: stamp.clone(),
                        ready: false,
                    },
                )?;
                Self::place_staged(&path, &target)
                    .await
                    .map_err(io::Error::other)?;
                if !same_folder(&target, &stamp)? {
                    return Err(changed_home());
                }
                target
            }
            _ => return Err(changed_home()),
        };
        let source = self
            .engine
            .get()
            .and_then(|e| e.agent_source())
            .ok_or_else(unavailable)?;
        let rows = source.inventory().await?;
        let mut family: BTreeSet<_> = row.sessions.iter().cloned().collect();
        loop {
            let count = family.len();
            for item in &rows {
                let h = &item.header;
                if let Some(child) = h.get("id").and_then(Value::as_str)
                    && [
                        h.get("parentID"),
                        h.get("metadata").and_then(|m| m.pointer("/kuvo/sideOf")),
                    ]
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .any(|p| family.contains(p))
                {
                    family.insert(child.to_owned());
                }
            }
            if family.len() == count {
                break;
            }
        }
        for item in &rows {
            let h = &item.header;
            let Some(session) = h
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| family.contains(*s))
            else {
                continue;
            };
            let dir = Path::new(
                h.get("location")
                    .and_then(|v| v["directory"].as_str())
                    .ok_or_else(damaged)?,
            );
            if dir.starts_with(&folder) {
                continue;
            }
            let suffix = dir.strip_prefix(&kept.folder).map_err(|_| changed_home())?;
            if !suffix
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                return Err(damaged());
            }
            let dest = if suffix.as_os_str().is_empty() {
                folder.clone()
            } else {
                folder.join(suffix)
            };
            source
                .recover_project(
                    session,
                    dir.to_str().ok_or_else(damaged)?,
                    dest.to_str().ok_or_else(damaged)?,
                )
                .await?;
        }
        let mut state = journal(&at)?;
        let Resolution::Separate { ready, .. } = &mut state.result else {
            return Err(damaged());
        };
        *ready = true;
        state.at = now();
        state.write(&at.join("landing"))?;
        shown(&self.home, id)
    }

    pub(in crate::work::placements) fn resume_returns(&self) {
        for (id, row) in self.only_trips().filter(|(_, r)| r.home) {
            let Ok(at) = root(&self.home, &id) else {
                continue;
            };
            if !at.join("admitted").is_file()
                || self
                    .home
                    .join("run/moves")
                    .join(format!("{id}.json"))
                    .exists()
            {
                continue;
            }
            let Ok(state) = journal(&at) else {
                self.release(row.sessions);
                continue;
            };
            let places = self.clone();
            tokio::spawn(async move {
                if matches!(state.result, Resolution::Pending) {
                    let _ = places.home_action(&id, "resume").await;
                } else {
                    if state.notify {
                        places.notify_sessions(&id, &row).await;
                    }
                    places.release(row.sessions);
                }
            });
        }
    }

    pub(super) async fn notify_sessions(&self, id: &str, row: &Record) {
        let Ok((at, _, kept, _)) = job(&self.home, id) else {
            return;
        };
        let Ok(_guard) = guard(&self.home, &kept) else {
            return;
        };
        let Ok(mut state) = journal(&at) else { return };
        if !state.notify
            || !matches!(state.result, Resolution::Accepted)
            || files::read(&marker(&self.home, &kept))
                .ok()
                .flatten()
                .as_deref()
                != Some(id.as_bytes())
        {
            return;
        }
        let Some(agent) = self.engine.get().and_then(|e| e.agent_move()) else {
            return;
        };
        let words = if state.action == Action::Undo {
            "The person undid the changes brought home. Re-read the current files before continuing."
        } else {
            "The person put back the changes brought home. Re-read the current files before continuing."
        };
        let mut pending = false;
        for session in &row.sessions {
            if self
                .current_trip(session)
                .ok()
                .flatten()
                .is_some_and(|(current, _)| current == id)
            {
                pending |= agent.moved_instruction(session, words).await.is_err();
            }
        }
        if !pending {
            state.notify = false;
            let _ = state.write(&at.join("landing"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recover_without_original_folder_or_git_objects() -> io::Result<()> {
        for tracked in [false, true] {
            let t = super::super::tests::Trip::new(tracked)?;
            fs::rename(&t.folder, t.temp.path().join("removed"))?;
            let dest = t.temp.path().join("replacement");
            materialize(&t.at, &t.base.join("base"), &dest)?;
            assert_eq!(fs::read(dest.join("page"))?, b"away");
            if tracked {
                assert_eq!(
                    crate::work::placements::trip::tests::git(&dest, &["show", ":staged"]),
                    "saved draft"
                );
            }
        }
        Ok(())
    }
}
