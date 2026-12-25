//! Keeping the store within its budget, and catching up with what happened while Kuvo was closed.
use super::*;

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
        let mut after = String::new();
        loop {
            let batch = self.artifacts.page(&after)?;
            let Some(last) = batch.last() else { return Ok(()) };
            after = last.id.clone();
            self.artifacts.write(|database| {
                for mut artifact in batch {
                    let mime = type_of(&artifact.path, artifact.kind == Kind::File || artifact.mime == "application/octet-stream");
                    if artifact.mime != mime {
                        artifact.mime = mime.to_owned();
                        database.put(&artifact.header)?;
                    }
                    for version in &mut artifact.versions {
                        let Some(copy) = version.copy() else { continue };
                        if !valid_copy_hash(copy) { return Err(io::Error::from(io::ErrorKind::InvalidData).into()); }
                        if self.copy_path(copy).try_exists()? { continue; }
                        version.kept = false;
                        database.put_version(&artifact.header.id, version)?;
                    }
                }
                Ok(())
            })?;
        }
    }
}
