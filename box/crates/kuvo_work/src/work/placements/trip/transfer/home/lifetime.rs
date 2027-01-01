//! A copy owns its comparison point until it and every copy made from it
//! have retired. Each edge is acknowledged by its immediate source.
use super::*;
const DAY: u64 = 86400;

impl Placements {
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
    pub(in crate::work::placements::trip::transfer) fn close_child(
        &self,
        peer: &str,
        id: &str,
    ) -> io::Result<Value> {
        let child = root(&self.home, id)?;
        if child.with_extension("json").try_exists()? {
            let _lock = try_file_lock(&child.join(".transfer"))?;
            let row = record(&child)?;
            if !row.source || row.home || !row.ready || row.peer != peer {
                return Err(damaged());
            }
            if !child.join("closed").try_exists()? {
                files::write_new(&child.join("closed"), &[])?;
            }
            // A push on the visitor can settle the last outstanding commit
            // without another pack. Don't point to the retired directory.
            for (back, _) in self.only_trips().filter(|(_, card)| {
                card.home && card.peer == peer && card.origin == row.origin
            }) {
                let at = root(&self.home, &back)?;
                notice::clear(&at, id)?;
            }
            self.told.send_modify(|n| *n = n.wrapping_add(1));
        }
        Ok(json!(true))
    }
    fn has_child(&self, folder: &Path) -> io::Result<bool> {
        for entry in fs::read_dir(self.home.join("run/trips"))? {
            let path = entry?.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let at = path.with_extension("");
            let child = record(&at)?;
            if child.source
                && !child.home
                && child.folder == folder
                && !at.join("closed").try_exists()?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
    pub(super) fn tell_source(&self, id: &str, row: &Record) -> io::Result<()> {
        let at = root(&self.home, id)?;
        if !at.join("retired").is_file()
            || at.join("closed").exists()
            || row.folder.exists()
            || self.has_child(&row.folder)?
        {
            return Ok(());
        }
        self.close_source(id, &row.peer, false)
    }
    pub(in crate::work::placements::trip::transfer) fn close_source(
        &self,
        id: &str,
        peer: &str,
        abort: bool,
    ) -> io::Result<()> {
        let at = root(&self.home, id)?;
        let link = link(self)?.clone();
        let peer = decode_exact(peer).ok_or_else(damaged)?;
        if !link.reachable(&peer) {
            return Ok(());
        }
        let lock = try_file_lock(&at.join(".closing"))?;
        let message = if abort { json!({"tripAbort":id}) } else { json!({"tripClosed":id}) };
        tokio::spawn(async move {
            let _lock = lock;
            if link.ask(peer, message, Duration::from_secs(15)).await.is_ok_and(|v| v == true) {
                let _ = files::write_new(&at.join("closed"), &[]);
            }
        });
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
        if row.source {
            if row.home {
                // Try Again can accept the switch's files later. Keep the
                // pinned comparison while that visit is waiting, at most a week.
                if age < WEEK && row.folder.is_dir()
                    && let Some(visit) = row.folder.parent()
                    && !returned(visit, id).is_file()
                {
                    return Ok(false);
                }
                return Ok(age >= DAY);
            }
            if !at.join("closed").is_file() {
                return Ok(false);
            }
            let _lock = guard(&self.home, row)?;
            return Ok(!self
                .only_trips()
                .any(|(_, r)| r.home && r.origin == row.origin));
        }
        if row.home {
            let (_, kept) = original(&self.home, row.origin.as_ref().ok_or_else(damaged)?)?;
            let _lock = guard(&self.home, &kept)?;
            let state = outcome(&at)?;
            let marker = marker(&self.home, &kept);
            let current = files::read(&marker)?.as_deref() == Some(id.as_bytes());
            let replaced = !current && state.phase == Phase::Done && state.state == "waits";
            if !(replaced || matches!(state.state, "landed" | "undone" | "separate"))
                || now.saturating_sub(state.at.max(row.created)) < WEEK
            {
                return Ok(false);
            }
            // Older homes put the only staged version in the Undo journal.
            keep_staged(&self.home, id, &at)?;
            self.forget_pointers(id, row)?;
            if current {
                files::remove_file_synced(&marker)?;
            }
            return Ok(true);
        }
        if let Some(bytes) = files::read(&at.join("retired"))? {
            let when = utf8(&bytes)?.parse::<u64>().map_err(|_| damaged())?;
            // Once closed, a folder at the old name cannot be ours to retire.
            if at.join("closed").try_exists()? && row.folder.try_exists()? {
                return Ok(false);
            }
            let Some(retired) = retire_copy(&self.home, id, row)? else {
                return Ok(false);
            };
            if !at.join("closed").exists() {
                let _ = self.tell_source(id, row);
                return Ok(false);
            }
            if now.saturating_sub(when) >= WEEK {
                if !self.expire_retired(row, &at, &retired)? {
                    return Ok(false);
                }
                self.forget_pointers(id, row)?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    // Closing acknowledges retirement, not receipt of the files. Only a
    // return accepted at home can authorize removing the retired work.
    fn expire_retired(&self, row: &Record, at: &Path, retired: &Path) -> io::Result<bool> {
        let parent = retired.parent().ok_or_else(damaged)?;
        if !row.ready || !parent.try_exists()? || !at.join("visitor").try_exists()? {
            return Ok(true);
        }
        let point = Point::at(at, row.origin.as_ref().ok_or_else(damaged)?)?;
        if !matches!(point, Point::Returned(_))
            || !fs::symlink_metadata(self.home.join("trash"))?.is_dir()
            || !fs::symlink_metadata(parent)?.is_dir()
        {
            return Ok(true);
        }
        let folders = self.engine.get().ok_or_else(unavailable)?.folders();
        let Some(old) = folders.close(&row.folder) else {
            return Ok(false);
        };
        let Some(closed) = folders.close(parent) else {
            return Ok(false);
        };
        let accepted = point.snapshot(at, false)?;
        // Take the folder out of reach of saves to its old path before
        // scanning. A restart during the scan finds it under the same name.
        let checking = parent.join(".checking");
        if retired.try_exists()? {
            if fs::symlink_metadata(&checking).is_ok() || !same_folder(retired, &row.identity)? {
                return Ok(true);
            }
            files::replace_synced(retired, &checking)?;
        }
        if !checking.try_exists()? || !same_folder(&checking, &row.identity)? {
            return Ok(true);
        }
        let verified = fully_returned(&checking, at, &accepted);
        let busy = old.wanted() || closed.wanted();
        if !same_folder(&checking, &row.identity)? || fs::symlink_metadata(retired).is_ok() {
            return Ok(true);
        }
        if matches!(verified, Ok(true)) && !busy {
            files::remove_tree_synced(&checking)?;
            let _ = files::remove_empty_dir_synced(parent);
        } else {
            files::replace_synced(&checking, retired)?;
            verified?;
        }
        Ok(!busy)
    }
}

// The transfer inventory deliberately skips ignored, private and generated
// files. Walk the actual directory as well, including those names, before
// discarding anything. A mismatch leaves the whole copy in the trash.
fn fully_returned(folder: &Path, at: &Path, accepted: &Snapshot) -> io::Result<bool> {
    if !accepted.left.is_empty() {
        return Ok(false);
    }
    let cache = at.join("base");
    let git_files;
    let expected = if let Some(trees) = &accepted.git {
        if !ordinary_metadata(&folder.join(".git"))? {
            return Ok(false);
        }
        let git = Git::scratch(folder, &cache)?;
        // Read Git again after the rename. A new commit in the trash,
        // including a new stash entry, is not covered by the old receipt.
        let base = read::<Snapshot>(&at.join("base.json"))?.git.ok_or_else(damaged)?;
        if commits::outstanding(at, folder, &base)?
            || !git::received(
                folder,
                &cache,
                trees,
                &BTreeSet::new(),
                None,
                &Revisions::new(),
                &mut Revisions::new(),
            )?
        {
            return Ok(false);
        }
        git_files = git.tree(&trees.work)?;
        &git_files
    } else {
        &accepted.files
    };
    let mut dirs = vec![folder.to_owned()];
    let mut seen = 0;
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            let relative = path.strip_prefix(folder).map_err(|_| damaged())?;
            let name = relative
                .to_str()
                .ok_or_else(damaged)?
                .replace(std::path::MAIN_SEPARATOR, "/");
            if accepted.git.is_some() && name == ".git" && kind.is_dir() {
                continue;
            }
            if kind.is_dir() {
                dirs.push(path);
                continue;
            }
            let Some(file) = expected.get(&name) else {
                return Ok(false);
            };
            // received() also checked the exact target of each tracked link.
            let link = accepted.git.is_some() && file.mode == "120000" && kind.is_symlink();
            if !(kind.is_file() || link) || !valid(&name) {
                return Ok(false);
            }
            if accepted.git.is_none()
                && (!pack::verified(&path, &file.digest)?
                    || !cfg!(windows) && (file.mode == "100755") != pack::executable(&path))
            {
                return Ok(false);
            }
            seen += 1;
        }
    }
    Ok(seen == expected.len())
}

// Git does not include its own directory in a tree. Keep extra work there
// too, including custom hooks, other checkouts and interrupted operations.
fn ordinary_metadata(meta: &Path) -> io::Result<bool> {
    if !fs::symlink_metadata(meta)?.is_dir() {
        return Ok(false);
    }
    let mut dirs = vec![meta.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let name = path
                .strip_prefix(meta)
                .map_err(|_| damaged())?
                .to_str()
                .ok_or_else(damaged)?
                .replace(std::path::MAIN_SEPARATOR, "/");
            let kind = entry.file_type()?;
            if kind.is_dir() {
                if !matches!(
                    name.split('/').next(),
                    Some("hooks" | "info" | "logs" | "refs" | "objects" | "branches")
                ) {
                    return Ok(false);
                }
                dirs.push(path);
                continue;
            }
            if !kind.is_file() || name.ends_with(".lock") {
                return Ok(false);
            }
            match name.as_str() {
                "config" | "description" | "HEAD" | "index" | "packed-refs" | "info/exclude"
                | "logs/HEAD" | "COMMIT_EDITMSG" | "ORIG_HEAD" | "FETCH_HEAD"
                | "refs/stash" | "logs/refs/stash" => {}
                s if s.starts_with("hooks/") && s.ends_with(".sample") => {}
                s if ["refs/heads/", "refs/tags/", "refs/remotes/"].iter()
                    .any(|prefix| s.strip_prefix("logs/").unwrap_or(s).starts_with(prefix)) => {}
                "objects/info/commit-graph" => {
                    if Git::at(meta.parent().ok_or_else(damaged)?)
                        .run(&["commit-graph", "verify"]).is_err() {
                        return Ok(false);
                    }
                }
                s if s.starts_with("objects/") => {
                    let object = &s["objects/".len()..];
                    let Some((prefix, file)) = object.split_once('/') else {
                        return Ok(false);
                    };
                    let id = if prefix == "pack" {
                        let Some((pack, "pack" | "idx" | "rev")) = file.rsplit_once('.') else {
                            return Ok(false);
                        };
                        pack.strip_prefix("pack-").unwrap_or_default().to_owned()
                    } else if prefix.len() == 2 {
                        format!("{prefix}{file}")
                    } else {
                        return Ok(false);
                    };
                    if git::check_oid(&id).is_err() {
                        return Ok(false);
                    }
                }
                _ => return Ok(false),
            }
        }
    }
    Ok(true)
}
