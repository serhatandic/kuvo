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
            self.forget_pointers(id, row)?;
            if current {
                files::remove_file_synced(&marker)?;
            }
            return Ok(true);
        }
        if let Some(bytes) = files::read(&at.join("retired"))? {
            let when = utf8(&bytes)?.parse::<u64>().map_err(|_| damaged())?;
            retire_copy(&self.home, id, row)?;
            if row.folder.try_exists()? {
                return Ok(false);
            }
            if !at.join("closed").exists() {
                let _ = self.tell_source(id, row);
                return Ok(false);
            }
            if now.saturating_sub(when) >= WEEK {
                self.forget_pointers(id, row)?;
                return Ok(true);
            }
        }
        Ok(false)
    }
}
