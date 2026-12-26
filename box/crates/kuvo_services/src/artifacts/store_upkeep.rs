//! Keeping the store within its budget, and catching up with what happened while Kuvo was closed.
use super::*;
use jiff::SignedDuration;

impl StoreInner {
    pub(super) fn clear_older(&mut self, before: Option<&str>) -> Result<usize, StoreError> {
        let mut cleared = 0;
        for (id, n, at, _) in self.artifacts.older()? {
            if before.is_none_or(|before| at.as_str() < before) && self.clear_version(&id, n, NoCopy::Cleared)? { cleared += 1; }
        }
        Ok(cleared)
    }

    pub(super) fn clear_version(&mut self, id: &str, n: u64, reason: NoCopy) -> Result<bool, StoreError> {
        let Some(mut artifact) = self.artifacts.get(id)? else { return Ok(false) };
        let Some(version) = artifact.versions.iter_mut().find(|v| v.n == n && v.kept) else { return Ok(false) };
        version.kept = false;
        version.reason = Some(reason);
        let snap = version.clone();
        self.write_entry(&artifact, Some(&snap))?;
        self.told(artifact);
        Ok(true)
    }

    /// Clear older versions, oldest first, until they fit the budget. Whether any went.
    pub(super) fn settle(&mut self) -> Result<bool, StoreError> {
        let budget = self.budget();
        if self.artifacts.copy_bytes()? <= budget { return Ok(false) }
        let older = self.artifacts.older()?;
        let mut left: u64 = older.iter().map(|(_, _, _, size)| *size).sum();
        let mut cleared = false;
        for (id, n, _, size) in older {
            if left <= budget { break; }
            cleared |= self.clear_version(&id, n, NoCopy::Cleared)?;
            left = left.saturating_sub(size);
        }
        Ok(cleared)
    }

    /// Keep since when each file was seen gone, or that it's back. Those gone for long enough.
    pub(super) fn note_gone(&mut self, seen: &[(String, bool, Option<String>)]) -> Result<Vec<Due>, StoreError> {
        let (now, mut due, mut told) = (stamp(self.now()), Vec::new(), Vec::new());
        self.artifacts.write(|database| {
            for (id, gone, _) in seen {
                let Some(mut artifact) = database.get(id)? else { continue };
                if *gone != artifact.gone.is_some() {
                    artifact.gone = gone.then(|| now.clone());
                    database.put(&artifact.header)?;
                    told.push(artifact);
                } else if *gone {
                    due.push(Due { id: id.clone(), path: artifact.header.path, sessions: artifact.header.where_.sessions });
                }
            }
            Ok(())
        })?;
        for artifact in told { self.told(artifact); }
        Ok(due)
    }

    /// What's kept of a file that went before this is due to go.
    pub(super) fn kept_since(&self) -> String { stamp(self.now() - SignedDuration::from_hours(24 * gone::KEPT_FOR_DAYS)) }

    /// Forget files that are still gone, or keep them for good where they're `named`.
    pub(super) fn clear_gone(&mut self, files: &[Due], named: &BTreeSet<String>) -> Result<(), StoreError> {
        if self.root.join("restore-intent.json").try_exists()? {
            return Err(io::Error::other("An interrupted restore must be finished before another write").into());
        }
        let (now, since) = (stamp(self.now()), self.kept_since());
        let copies = self.artifacts.write(|database| {
            let mut copies = BTreeSet::new();
            for Due { id, .. } in files {
                let Some(mut artifact) = database.get(id)? else { continue };
                if !goes_with_its_file(&artifact) || artifact.gone.as_ref().is_none_or(|gone| *gone > since) || !is_gone(Path::new(&artifact.path)) {
                    continue;
                }
                if named.contains(id) {
                    artifact.shown = Some(now.clone());
                    database.put(&artifact.header)?;
                } else {
                    copies.extend(database.remove(id)?);
                }
            }
            Ok(copies)
        })?;
        for copy in copies {
            if valid_copy_hash(&copy) && !self.artifacts.uses(&copy)? {
                let _ = kuvo_store::files::remove_file_synced(&self.copy_path(&copy));
            }
        }
        Ok(())
    }

    /// Mark the files replies showed since, and correct what this Kuvo knows better: a file's
    /// type, and a copy that isn't there any more.
    pub(super) fn catch_up(&self, shown: &[ShownCitation]) -> Result<(), StoreError> {
        self.artifacts.write(|database| {
            for citation in shown {
                let Some(mut artifact) = database.get(&ArtifactStore::id_of(&citation.path))? else { continue };
                let when = Timestamp::from_millisecond(citation.at_ms).map(stamp).unwrap_or_else(|_| stamp(self.now()));
                if artifact.shown.as_deref().is_some_and(|before| before >= when.as_str()) { continue; }
                artifact.shown = Some(when);
                database.put(&artifact.header)?;
            }
            Ok(())
        })?;
        let here = self.copies_here()?;
        let (mut types, mut lost, mut valid) = (Vec::new(), Vec::new(), true);
        self.artifacts.types(|id, path, kind, mime| {
            let known = type_of(path, kind == Kind::File || mime == "application/octet-stream");
            if known != mime { types.push((id.to_owned(), known.to_owned())); }
        })?;
        self.artifacts.copies(|id, n, copy| {
            valid &= valid_copy_hash(copy);
            if !here.contains(copy.trim_start_matches("sha256:")) { lost.push((id.to_owned(), n)); }
        })?;
        if !valid { return Err(io::Error::from(io::ErrorKind::InvalidData).into()); }
        if types.is_empty() && lost.is_empty() { return Ok(()); }
        self.artifacts.write(|database| {
            for (id, mime) in types {
                let Some(mut artifact) = database.get(&id)? else { continue };
                artifact.mime = mime;
                database.put(&artifact.header)?;
            }
            for (id, n) in lost {
                let Some(mut version) = database.get(&id)?.and_then(|artifact| artifact.versions.into_iter().find(|version| version.n == n)) else { continue };
                version.kept = false;
                database.put_version(&id, &version)?;
            }
            Ok(())
        })
    }

    /// The copies on disk, by their hash.
    fn copies_here(&self) -> io::Result<HashSet<String>> {
        let folders = match fs::read_dir(self.root.join("copies")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(HashSet::new()),
            folders => folders?,
        };
        let mut here = HashSet::new();
        for folder in folders {
            let folder = folder?;
            if !folder.file_type()?.is_dir() { continue; }
            for copy in fs::read_dir(folder.path())? { here.extend(copy?.file_name().into_string().ok()); }
        }
        Ok(here)
    }
}
