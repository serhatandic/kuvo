//! A copy made before trips knows its starting commit and digests but
//! has no home journal. Only a project still listed here can receive it.
//! The old format does not establish an original branch or staged tree.
use super::*;
use crate::work::placements::model::{Placement, State};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::work::placements::trip::transfer) struct PlacementBase {
    id: Option<String>,
    head: Option<String>,
}

impl Placements {
    fn old_copy(&self, folder: &Path) -> Option<Placement> {
        let directory = folder.to_str()?;
        self.all().into_iter().find(|p| {
            p.directory.as_deref() == Some(directory)
                && p.state == State::Ready
                && p.placed.is_some()
        })
    }
    pub(in crate::work::placements::trip::transfer) fn origin_at(
        &self,
        folder: &Path,
    ) -> Option<Origin> {
        if let Some((_, origin)) = self.trip_at(folder) {
            return Some(origin);
        }
        let p = self.old_copy(folder)?;
        let view = self.link.get()?.reader().view();
        let peer = decode_exact(&p.from)?;
        let name = view.roster.member(&peer)?.name.clone();
        Some(Origin {
            computer: p.from,
            name,
            trip: p.id,
            directory: p.source,
            project: p.name,
            proof: String::new(),
            placement: Some(PlacementBase {
                id: p.source_id,
                head: p.placed?.head,
            }),
        })
    }
    pub(in crate::work::placements::trip::transfer) fn departure(
        &self,
        t: &ProjectTrip,
    ) -> io::Result<Origin> {
        if self.trip_at(&t.folder).is_some() {
            return self.origin_at(&t.folder).ok_or_else(damaged);
        }
        let mut local = Origin::here(self, t)?;
        if let Some(old) = self.origin_at(&t.folder) {
            local.computer = old.computer;
            local.name = old.name;
            local.project = old.project;
            local.directory = old.directory;
            local.placement = old.placement;
            local.trip = format!("mov_{}", local.proof);
        }
        Ok(local)
    }
    pub(in crate::work::placements::trip::transfer) fn comparison(
        &self,
        folder: &Path,
    ) -> io::Result<Snapshot> {
        if let Some((id, _)) = self.trip_at(folder) {
            let at = root(&self.home, &id)?;
            let original = at.join("original.json");
            return read(&if original.try_exists()? {
                original
            } else {
                at.join("base.json")
            });
        }
        let placed = self
            .old_copy(folder)
            .and_then(|p| p.placed)
            .ok_or_else(damaged)?;
        let mut before = match placed.head.as_deref() {
            Some(head) => committed(folder, head)?,
            None => Snapshot::default(),
        };
        if let Some(trees) = &before.git {
            before.files = Git::at(folder).tree(&trees.work)?
        }
        for (name, digest) in placed.files {
            if !valid(&name) || private(&name) && before.git.is_none() {
                return Err(damaged());
            }
            if digest == pack::DELETED {
                before.files.remove(&name);
            } else {
                if !pack::valid_id(&digest) {
                    return Err(damaged());
                }
                let mut file = File {
                    mode: "100644".into(),
                    digest,
                };
                if before.git.is_some() {
                    // A legacy raw digest is not a Git object ID. A file
                    // still matching that digest is unchanged on this side.
                    file.mode = "raw".into();
                }
                before.files.insert(name, file);
            }
        }
        Ok(before)
    }
}

pub(in crate::work::placements::trip::transfer) fn admit(
    home: &Path,
    offer: &Offer,
    peer: &str,
) -> io::Result<()> {
    let o = offer.origin.as_ref().ok_or_else(damaged)?;
    let Some(placed) = &o.placement else {
        return Ok(());
    };
    let at = root(home, &o.trip)?;
    if at.with_extension("json").try_exists()? {
        return Ok(());
    }
    if offer.last || o.trip == offer.id || o.trip != format!("mov_{}", o.proof) {
        return Err(damaged());
    }
    let (folder, entry) = source::listed(home, &o.directory).ok_or_else(changed_home)?;
    if placed
        .id
        .as_deref()
        .is_some_and(|id| entry.get("id").and_then(Value::as_str) != Some(id))
    {
        return Err(changed_home());
    }
    let initial = match placed.head.as_deref() {
        Some(head) => committed(&folder, head)?,
        None if !folder.join(".git").try_exists()? => Snapshot::default(),
        None => return Err(changed_home()),
    };
    files::create_private_dirs(&at.join("base"))?;
    let _guard = try_file_lock(&at.join(".transfer"))?;
    if at.with_extension("json").try_exists()? {
        return Err(damaged());
    }
    let record = Record {
        version: 1,
        origin: Some(o.clone()),
        identity: identity(&folder)?,
        from: String::new(),
        stays: None,
        peer: peer.into(),
        sessions: offer.sessions.clone(),
        folder,
        source: true,
        created: now(),
        ready: true,
        home: false,
    };
    write(&at.join("base.json"), &initial)?;
    files::write_new(&at.join("digests"), &[])?;
    files::write_new(&at.with_extension("json"), &serde_json::to_vec(&record)?)
}

// The last pack carries the inverse of just the paths changed since
// placement. Resolve raw digests locally, without ever reading a hidden
// file or assuming a missing base means consent to overwrite.
pub(super) fn restore(
    folder: &Path,
    cache: &Path,
    path: &Path,
    incoming: &Snapshot,
    here: &Snapshot,
) -> io::Result<Snapshot> {
    let mut prior: Snapshot = read(path)?;
    if let (Some(a), Some(b)) = (&incoming.git, &here.git) {
        let git = Git::scratch(folder, cache)?;
        let from = git.tree(&a.work)?;
        let local = git.tree(&b.work)?;
        for (name, file) in prior
            .files
            .iter_mut()
            .filter(|(_, file)| file.mode == "raw")
        {
            if !pack::valid_id(&file.digest) {
                return Err(damaged());
            }
            let mut found = None;
            for candidate in [from.get(name), local.get(name)].into_iter().flatten() {
                let bytes = git.run(&["cat-file", "blob", &candidate.digest])?;
                if hex::encode(sha2::Sha256::digest(&bytes)) == file.digest {
                    found = Some(candidate.clone());
                    break;
                }
            }
            *file = found.unwrap_or_else(|| File {
                mode: "100644".into(),
                digest: "0".repeat(a.work.len()),
            });
        }
        write(path, &prior)?;
    }
    Ok(prior)
}
