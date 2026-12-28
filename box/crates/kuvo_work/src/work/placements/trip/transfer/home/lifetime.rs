//! A comparison base can be reduced to digests only. Never retire an
//! unlanded return, a live working folder or a journal with unsaved edits.
use super::*;

const DAY: u64 = 86400;
const MONTH: u64 = 30 * DAY;

fn fits(folder: &Path, mut room: u64) -> io::Result<bool> {
    let mut pending = vec![folder.to_owned()];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(next)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                pending.push(entry.path());
            } else {
                let Some(left) = room.checked_sub(entry.metadata()?.len()) else {
                    return Ok(false);
                };
                room = left;
            }
        }
    }
    Ok(true)
}

/// Keep the canonical inventory of the departure, including protected
/// names. A later sender is told to delta its Git trees against HEAD.
pub(in crate::work::placements::trip::transfer) fn reduce(
    folder: &Path,
    at: &Path,
    max: u64,
) -> io::Result<()> {
    let _guard = try_file_lock(&at.join(".import"))?;
    let cache = at.join("base");
    let done = at.join("digests");
    if !done.try_exists()? {
        if fits(&cache, max)? {
            return Ok(());
        }
        let file = at.join("base.json");
        let mut original: Snapshot = read(&file)?;
        if let Some(trees) = &original.git {
            let git = Git::scratch(folder, &cache)?;
            original.files = git.tree(&trees.work)?;
            write(&file, &original)?;
        }
        files::write_new(&done, &[])?;
    }
    files::remove_tree_synced(&cache)?;
    files::create_private_dirs(&cache)
}

impl Placements {
    // Only discard a pointer that still belongs to this trip.
    fn forget_pointers(&self, id: &str, row: &Record) -> io::Result<()> {
        for session in &row.sessions {
            let path = self.pointer(session);
            let _guard = try_file_lock(&path.with_extension("lock"))?;
            if files::read(&path)?.as_deref() == Some(id.as_bytes()) {
                files::remove_file_synced(&path)?;
            }
        }
        Ok(())
    }

    pub(in crate::work::placements::trip::transfer) fn expire_trip(
        &self,
        id: &str,
        row: &Record,
        now: u64,
    ) -> io::Result<bool> {
        let at = root(&self.home, id)?;
        let age = now.saturating_sub(row.created);
        if !row.source && row.home {
            let origin = row.origin.as_ref().ok_or_else(damaged)?;
            let (base, kept) = original(&self.home, origin, &row.sessions)?;
            let _guard = guard(&self.home, &kept)?;
            let marker = marker(&self.home, &kept);
            let current = files::read(&marker)?.as_deref() == Some(id.as_bytes());
            let since = if at.join("outcome.json").try_exists()? {
                let status = outcome(&at)?;
                if !matches!(status.state.as_str(), "landed" | "undone") {
                    return Ok(false);
                }
                let since = now.saturating_sub(status.at);
                if current && since < WEEK {
                    return Ok(false);
                }
                since
            } else if !row.ready && age > DAY {
                age
            } else {
                return Ok(false);
            };
            let journal = at.join("landing");
            if journal.try_exists()? {
                let job = Landing::new(&kept.folder, &base.join("base"), &journal);
                job.retire()?;
                files::remove_tree_synced(&journal)?;
            }
            self.forget_pointers(id, row)?;
            if current {
                files::remove_file_synced(&marker)?;
            }
            // Keep a divergent branch available in the private object
            // directory for the full month.
            if since >= MONTH && row.ready && kept.sessions.len() == 1 {
                files::write_atomic(&base.join("closed"), &[])?;
            }
            return Ok(since >= MONTH || !row.ready);
        }
        if row.source {
            let origin = row.origin.as_ref().ok_or_else(damaged)?;
            if row.ready && origin.trip == id {
                let _guard = guard(&self.home, row)?;
                let mut ends = None;
                for (other, incoming) in self.only_trips() {
                    if !incoming.home || incoming.origin.as_ref() != Some(origin) {
                        continue;
                    }
                    let result = outcome(&root(&self.home, &other)?)?;
                    if !matches!(result.state.as_str(), "landed" | "undone") {
                        return Ok(false);
                    }
                    ends = Some(ends.unwrap_or(0u64).max(result.at));
                }
                if ends.is_some() {
                    return Ok(false);
                }
                if at.join("closed").try_exists()? {
                    // An arrival on behalf of one session must not remove
                    // the base for the others still travelling.
                    if row.sessions.len() == 1 {
                        return Ok(true);
                    }
                }
                if age >= 90 * DAY && !at.join("digests").try_exists()? {
                    reduce(&row.folder, &at, 0)?;
                }
                return Ok(false);
            }
            return Ok(age >= DAY);
        }
        if let Some(bytes) = files::read(&at.join("retired"))? {
            let when = utf8(&bytes)?.parse::<u64>().map_err(|_| damaged())?;
            if !at.join("work").try_exists()? && now.saturating_sub(when) >= WEEK {
                self.forget_pointers(id, row)?;
                return Ok(true);
            }
        }
        Ok(!row.ready && age >= DAY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::work::placements::trip::tests::repo;
    #[test]
    fn a_return_with_only_digests_preserves_both_sides_of_a_conflict() {
        for tracked in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            let folder = if tracked {
                repo(dir)
            } else {
                let p = dir.join("plain");
                fs::create_dir(&p).unwrap();
                p
            };
            fs::write(folder.join("page"), "not committed").unwrap();
            fs::write(folder.join("later"), "draft").unwrap();
            if tracked {
                crate::work::placements::trip::tests::git(&folder, &["add", "later"]);
            }
            let at = dir.join("origin");
            let cache = at.join("base");
            let before = capture(&folder, &cache, &Disk::default()).unwrap();
            write(&at.join("base.json"), &before).unwrap();
            let pack = dir.join("out");
            before.pack(&folder, &cache, None, &pack).unwrap();
            let copy = dir.join("away");
            let got = receive(&pack, &copy, None).unwrap();
            reduce(&folder, &at, 1).unwrap();
            assert!(at.join("digests").exists());
            fs::write(copy.join("page"), "away").unwrap();
            fs::write(folder.join("page"), "here").unwrap();
            fs::write(folder.join("later"), "edited at home").unwrap();
            if tracked {
                crate::work::placements::trip::tests::git(&folder, &["add", "later"]);
            }
            fs::write(copy.join("new"), "also away").unwrap();
            if tracked {
                crate::work::placements::trip::tests::git(&copy, &["add", "new"]);
            }
            let back = dir.join("back");
            let temp = dir.join("scratch");
            let away = capture(&copy, &temp, &Disk::default()).unwrap();
            away.pack_from(&copy, &temp, Some(&got), &back, None, true)
                .unwrap();
            let start = read(&at.join("base.json")).unwrap();
            let incoming = landing::import(&folder, &cache, &start, &back).unwrap();
            let here = capture(&folder, &cache, &Disk::default()).unwrap();
            let job = Landing::new(&folder, &cache, &dir.join("journal"));
            let result = job
                .prepare(&start, &here, &incoming, Action::Land, "Away")
                .unwrap();
            assert_eq!(result.conflicts, ["page"]);
            job.finish().unwrap();
            assert_eq!(fs::read(folder.join("page")).unwrap(), b"here");
            assert_eq!(fs::read(folder.join("later")).unwrap(), b"edited at home");
            assert_eq!(fs::read(dir.join("journal/away/page")).unwrap(), b"away");
            assert_eq!(fs::read(folder.join("new")).unwrap(), b"also away");
        }
    }
}
