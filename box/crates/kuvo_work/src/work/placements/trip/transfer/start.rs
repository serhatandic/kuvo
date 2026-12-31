//! The first session in a project on another computer has no turn to
//! interrupt. Its placement needs one final pass and the same trip base.
use super::*;
use crate::work::placements::model::{How, Placed, Placement, State};

#[derive(Serialize, Deserialize)]
struct Start {
    id: String,
    directory: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    retry: bool,
    disk: Disk,
}

impl Placements {
    pub(in crate::work::placements) fn first_folder(&self, from: &str, id: &str) -> Option<String> {
        let key = decode_exact(from)?;
        let view = link(self).ok()?.reader().view();
        if view.project_trips(&key) == Some(false) {
            return None;
        }
        Some(
            root(&self.home, &id.replacen("plc_", "mov_", 1))
                .ok()?
                .join("work")
                .to_str()?
                .to_owned(),
        )
    }
    // A first turn can already be queued against this directory. Keep
    // its reservation while waiting for an unambiguous announcement.
    pub(in crate::work::placements) async fn trip_ready(&self, p: &Placement) -> Option<bool> {
        let key = decode_exact(&p.from)?;
        let link = link(self).ok()?;
        let mut reader = link.reader().watch();
        let mut waiting = false;
        loop {
            if let Some(ready) = reader.view().project_trips(&key)
                && link.reachable(&key)
            {
                if waiting {
                    self.step(&p.id, |p| {
                        p.state = State::Checking;
                        p.waiting = None;
                    })?;
                }
                return Some(ready);
            }
            if !waiting {
                self.wait_away(&p.id);
                waiting = true;
            }
            reader.changed().await.ok()?;
        }
    }
    pub(in crate::work::placements) fn visiting(&self, p: &Placement) -> bool {
        !p.legacy && p.directory
            .as_deref()
            .is_some_and(|s| Path::new(s).starts_with(self.home.join("run/trips")))
    }
    pub(in crate::work::placements) fn live_visit(&self, p: &Placement) -> bool {
        p.directory.as_deref().is_some_and(|d| self.trip_at(Path::new(d)).is_some())
    }
    pub(super) fn initial_offer(&self, from: ComputerKey, ask: Value) -> io::Result<Value> {
        let Start { id, directory, disk, retry } = serde_json::from_value(ask)?;
        let at = root(&self.home, &id)?;
        let (folder, entry) = source::listed(&self.home, &directory).ok_or_else(changed)?;
        let trip = ProjectTrip {
            id: id.clone(),
            folder: folder.clone(),
            home: false,
            env: Some(false),
            sessions: vec![],
            peer: encode(&from),
        };
        files::create_private_dirs(&at)?;
        let _request = try_file_lock(&at.join(".start"))?;
        if let Some(aborted) = files::read(&at.join("aborted"))? {
            if !retry || aborted != trip.peer.as_bytes() {
                return Err(changed());
            }
            files::remove_file_synced(&at.join("aborted"))?;
        }
        let listed = at.join("listed.json");
        if !listed.try_exists()? {
            write(&listed, &entry.get("id"))?;
        }
        if read::<Option<Value>>(&listed)?.as_ref() != entry.get("id") {
            return Err(changed());
        }
        if at.with_extension("json").exists() {
            let old = record(&at)?;
            if !old.source
                || old.peer != trip.peer
                || old.folder != folder
                || !old.sessions.is_empty()
                || old.identity != home::identity(&folder)?
            {
                return Err(damaged());
            }
        }
        if !at.join("choice.json").try_exists()? {
            self.freeze(&trip, None, None)?;
        }
        let sent = self.build_pass(&trip, true, 0, &disk, None)?;
        let mut kept = record(&at)?;
        let (_, current) = source::listed(&self.home, &directory).ok_or_else(changed)?;
        if current.get("id") != entry.get("id") || home::identity(&folder)? != kept.identity {
            return Err(changed());
        }
        if !kept.ready {
            kept.ready = true;
            write(&at.with_extension("json"), &kept)?;
        }
        Ok(json!({"origin":kept.origin,"pack":sent.pack,"space":sent.space}))
    }
    pub(super) fn abort_start(&self, peer: &str, id: &str) -> io::Result<Value> {
        let at = root(&self.home, id)?;
        files::create_private_dirs(&at)?;
        let _start = try_file_lock(&at.join(".start"))?;
        if at.with_extension("json").try_exists()? {
            let row = record(&at)?;
            if !row.source || row.peer != peer || !row.sessions.is_empty() {
                return Err(damaged());
            }
            if at.join("admitted").try_exists()? {
                return self.close_child(peer, id);
            }
        }
        self.settle(peer, id, false, None)?;
        Ok(json!(true))
    }
    pub(in crate::work::placements) fn cancel_visit(&self, p: &Placement) -> io::Result<()> {
        let id = p.id.replacen("plc_", "mov_", 1);
        let at = root(&self.home, &id)?;
        if !p.reservation() || at.join("closed").try_exists()? {
            return Ok(());
        }
        files::create_private_dirs(&at)?;
        let _start = try_file_lock(&at.join(".start"))?;
        if !at.join("aborted").try_exists()? || at.with_extension("json").try_exists()? {
            self.settle(&p.from, &id, false, None)?;
        }
        if !at.join("aborted").try_exists()? {
            return Ok(());
        }
        self.close_source(&id, &p.from, true)
    }
    pub(super) fn admit_start(&self, peer: &str, id: &str) -> io::Result<Value> {
        let at = root(&self.home, id)?;
        let row = record(&at)?;
        if !row.source
            || row.peer != peer
            || !row.sessions.is_empty()
            || !row.ready
            || !at.join("listed.json").is_file()
        {
            return Err(damaged());
        }
        check(&at, &row)?;
        self.settle(peer, id, true, None)?;
        Ok(json!(true))
    }
    pub(in crate::work::placements) async fn start_visit(&self, p: &Placement) -> io::Result<()> {
        let link = link(self)?;
        let key = decode_exact(&p.from).ok_or_else(damaged)?;
        let id = p.id.replacen("plc_", "mov_", 1);
        let at = root(&self.home, &id)?;
        let dest = at.join("work");
        if p.directory.as_deref().map(Path::new) != Some(&dest) {
            return Err(damaged());
        }
        files::create_private_dirs(&at)?;
        let _start = try_file_lock(&at.join(".start"))?;
        let path = at.with_extension("json");
        let (local, peer, source) = (at.clone(), p.from.clone(), p.source.clone());
        if !blocking(move || installed(&local, &peer, &source)).await? {
            self.step(&p.id, |p| p.state = State::Copying);
            let disk = Disk::here(&at)?;
            let retry = at.join("aborted").try_exists()?;
            // Settle a previous Stop before allowing an explicit retry
            // to reuse this session's reserved folder.
            let _closing = if retry {
                let lock = at.join(".closing");
                let guard = blocking(move || kuvo_store::locks::file_lock(&lock)).await?;
                if !at.join("closed").try_exists()?
                    && link.ask(key, json!({"tripAbort":id}), Duration::from_secs(15)).await.map_err(refused)? != true
                {
                    return Err(damaged());
                }
                Some(guard)
            } else {
                None
            };
            let request = Start { retry, id: id.clone(), directory: p.source.clone(), disk };
            let answer =
                link.ask(key, json!({"tripStart":request}), Duration::from_secs(600)).await.map_err(refused)?;
            if retry {
                files::remove_file_synced(&at.join("closed"))?;
                files::remove_file_synced(&at.join("aborted"))?;
            }
            let pack: pack::Built = serde_json::from_value(answer["pack"].clone())?;
            if !pack::valid_id(&pack.id)
                || answer["space"].as_u64().ok_or_else(damaged)?
                    > kuvo_os::platform::available_space(&at)?.saturating_sub(64 << 20)
            {
                return Err(io::Error::other("Check the free space for this project."));
            }
            let origin: Origin = serde_json::from_value(answer["origin"].clone())?;
            if origin.computer != p.from || origin.trip != id || origin.directory != p.source {
                return Err(damaged());
            }
            let row = Record {
                version: 1,
                peer: p.from.clone(),
                origin: Some(origin.clone()),
                identity: String::new(),
                from: origin.name.clone(),
                stays: None,
                created: now(),
                folder: dest.clone(),
                source: false,
                home: false,
                ready: false,
                sessions: vec![],
            };
            if path.exists() {
                let old = record(&at)?;
                if old.origin != row.origin || old.source || old.folder != dest || old.peer != row.peer {
                    return Err(damaged());
                }
            } else {
                files::write_new(&path, &serde_json::to_vec(&row)?)?;
            }
            let archive = self
                .pull_into(link, key, &at.join("pull"), &pack, |n, total| {
                    self.progress(&p.id, n, total)
                })
                .await
                .map_err(|e| match e {
                    Pull::Failed(s) => io::Error::other(s),
                    _ => unavailable(),
                })?;
            if !self.begin_write(&p.id) {
                return Err(unavailable());
            }
            let offer = Offer {
                basis: None,
                origin: Some(origin),
                id: id.clone(),
                pack,
                last: true,
                pass: 0,
                seed: None,
                sessions: vec![],
                stays: None,
            };
            let local = at.clone();
            blocking(move || {
                // Cleanup can already own the lock when the last chunk arrives.
                // Wait on the blocking worker, as for a move's incoming pack.
                let _lock = kuvo_store::locks::file_lock_within(&local.join(".transfer"), Duration::from_secs(2))?;
                let mut row = row;
                row.identity = receive_copy(&local, &offer, &archive, None)?;
                finish_install(&local, row)
            })
            .await?;
        }
        let row = record(&at)?;
        if row.folder != dest || row.source || row.peer != p.from || row.identity != home::identity(&dest)? {
            return Err(damaged());
        }
        if !at.join("admitted").exists() {
            if link.ask(key, json!({"tripStarted":id}), Duration::from_secs(15)).await.map_err(refused)? != true {
                return Err(damaged());
            }
            files::write_new(&at.join("admitted"), &[])?;
        }
        let shot: Snapshot = read(&at.join("base.json"))?;
        let placed = Placed { head: shot.git.and_then(|g| g.head), ..Default::default() };
        self.git_finished(&p.id, placed, false, Some(How::Copy));
        Ok(())
    }
}

fn finish_install(at: &Path, mut row: Record) -> io::Result<()> {
    row.ready = true;
    write(&at.with_extension("json"), &row)?;
    files::remove_tree_synced(&at.join("pull"))
}

// An older visitor could already have retried. A different download means
// home may have replaced its base. Keep both copies, even through Stop.
pub(super) fn pending_stamp(at: &Path, folder: &Path) -> io::Result<Option<String>> {
    let (pack, stamp): (pack::Built, String) = read(&at.join("pending.json"))?;
    if !folder.try_exists()? || !home::same_folder(folder, &stamp)? {
        return Ok(None);
    }
    pack.check()?;
    let pull = at.join("pull");
    if pull.try_exists()? {
        let expected = pull.join(format!("{}.part", pack.id));
        for entry in fs::read_dir(pull)? {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "part") && path != expected {
                return Err(damaged());
            }
        }
    }
    Ok(Some(stamp))
}

// The rename can survive a stop just before ready is saved. Asking for a
// new pack then could replace the comparison base on the source computer.
pub(super) fn installed(at: &Path, peer: &str, source: &str) -> io::Result<bool> {
    if !at.with_extension("json").try_exists()? {
        return Ok(false);
    }
    let _lock = kuvo_store::locks::file_lock_within(&at.join(".transfer"), Duration::from_secs(2))?;
    let mut row = record(at)?;
    if row.ready {
        return Ok(true);
    }
    let pending = at.join("pending.json");
    if !pending.try_exists()? || at.join("aborted").try_exists()? {
        return Ok(false);
    }
    let origin = row.origin.as_ref().ok_or_else(damaged)?;
    if row.source || row.home || !row.sessions.is_empty() || row.folder != at.join("work")
        || row.peer != peer || origin.computer != peer || origin.directory != source
        || at.file_name().and_then(|s| s.to_str()) != Some(origin.trip.as_str())
    {
        return Err(damaged());
    }
    let Some(stamp) = pending_stamp(at, &row.folder)? else {
        // Before the rename the empty reservation can still be there.
        return if Placements::empty(&row.folder) { Ok(false) } else { Err(damaged()) };
    };
    if !matches!(home::Point::at(at, origin)?, home::Point::Departure(_)) {
        return Err(damaged());
    }
    let _: Snapshot = read(&at.join("base.json"))?;
    row.identity = stamp;
    finish_install(at, row)?;
    Ok(true)
}

fn changed() -> io::Error {
    io::Error::other("This project isn’t listed on its original computer any more.")
}
pub(super) fn check(at: &Path, row: &Record) -> io::Result<()> {
    if row.sessions.is_empty() {
        let id: Option<Value> = read(&at.join("listed.json"))?;
        let (_, entry) = source::listed(
            at.parent()
                .and_then(Path::parent)
                .and_then(Path::parent)
                .ok_or_else(damaged)?,
            row.folder.to_str().ok_or_else(damaged)?,
        )
        .ok_or_else(changed)?;
        if entry.get("id") != id.as_ref() {
            return Err(changed());
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_two_participants_exchange_the_start() {
        let id = format!("mov_{}", "a".repeat(16));
        let start = json!({"tripStart":Start{retry:false,id:id.clone(),directory:"/Users/example/Projects/website".into(),disk:Disk::default()}});
        let mut retry = start.clone();
        retry["tripStart"]["retry"] = true.into();
        assert_eq!(serde_json::to_vec(&retry).unwrap().len(), 178);
        let offer =
            json!({"origin":Origin::example(),"pack":{"id":"a".repeat(64),"size":1073741824u64},"space":6500000000u64});
        let sizes =
            [start, offer, json!({"tripStarted":id}), json!({"tripClosed":id}), json!({"tripAbort":id}), json!(true)]
                .map(|v| serde_json::to_vec(&v).unwrap().len());
        eprintln!(
            "Start on another computer (2500 files, 1001 commits), offer, admitted, retired, cancelled, ack: {sizes:?}"
        );
        assert!(sizes[0] < 250 && sizes[1] < 520 && sizes[2] < 48 && sizes[3] < 48 && sizes[4] < 48 && sizes[5] == 4);
    }
}
