//! Bulk transfer runs alongside the driver. Immutable numbered passes
//! let a restarted worker re-offer the exact generation last attempted.
use super::*;

pub(super) const LAST: u32 = 5;
const SMALL: u64 = 1 << 20;

pub(super) async fn awake<F: std::future::Future>(work: F) -> F::Output {
    let mut hold = kuvo_os::power::IdleSleepHold::default();
    hold.update(true);
    tokio::pin!(work);
    loop {
        tokio::select! {
            value=&mut work=>return value,
            _=tokio::time::sleep(Duration::from_secs(240))=>{
                hold.update(false);
                hold.update(true);
            }
        }
    }
}

fn needed(
    folder: &Path,
    cache: &Path,
    shot: &Snapshot,
    prior: Option<&Snapshot>,
) -> io::Result<u64> {
    if let Some(trees) = &shot.git {
        let git = Git::scratch(folder, cache)?;
        let old = prior
            .and_then(|s| s.git.as_ref())
            .map(|t| git.tree(&t.work))
            .transpose()?
            .unwrap_or_default();
        let mut total = 0u64;
        for row in utf8(&git.run(&["ls-tree", "-rzl", &trees.work])?)?.split_terminator('\0') {
            let (facts, name) = row.split_once('\t').ok_or_else(damaged)?;
            let mut fields = facts.split_whitespace().rev();
            let bytes = fields
                .next()
                .and_then(|n| n.parse::<u64>().ok())
                .ok_or_else(damaged)?;
            if old.get(name).map(|f| f.digest.as_str()) != fields.next() {
                total = total.saturating_add(bytes);
            }
        }
        Ok(total)
    } else {
        let mut total = 0u64;
        for (name, f) in &shot.files {
            if prior.and_then(|p| p.files.get(name)) != Some(f) {
                total = total.saturating_add(fs::metadata(cache.join(&f.digest))?.len());
            }
        }
        Ok(total)
    }
}

impl Placements {
    pub(super) async fn send_folder(&self, t: &ProjectTrip, last: bool) -> io::Result<LeftBehind> {
        let link = link(self)?;
        let key = decode_exact(&t.peer).ok_or_else(damaged)?;
        let at = root(&self.home, &t.id)?;
        let mut pass = files::read_json::<u32>(&at.join("sending.json"))?.unwrap_or(0);
        if last && pass == 0 || pass > LAST {
            return Err(damaged());
        }
        if !last && pass > 0 {
            let prior: Pass = read(&at.join(format!("pass-{}.json", pass - 1)))?;
            if prior.pack.size <= SMALL {
                return Ok(prior.left);
            }
            if pass == LAST {
                return Err(io::Error::other(
                    "The project is still changing too quickly to take along. Try again in a moment.",
                ));
            }
        }
        loop {
            let original = self.trip_at(&t.folder);
            let (disk, room, seed, digests) = disk(
                link,
                key,
                (pass == 0 && !t.home).then_some(t.folder.as_path()),
                original
                    .as_ref()
                    .filter(|_| pass == 0 && t.home)
                    .map(|(_, o)| o.trip.as_str()),
            )
            .await?;
            let (places, trip) = (self.clone(), t.clone());
            let sent = blocking(move || places.build_pass(&trip, last, pass, &disk, seed, digests))
                .await?;
            if sent.space > room {
                return Err(io::Error::other(format!(
                    "The other computer has {} MB free. The project needs {} MB.",
                    room >> 20,
                    sent.space.div_ceil(1 << 20)
                )));
            }
            let mut kept = record(&at)?;
            let offer = Offer {
                origin: kept.origin.clone(),
                stays: (last && t.home && sent.left.left_count > 0).then(|| sent.left.clone()),
                seed: sent.seed,
                pass,
                id: t.id.clone(),
                sessions: t.sessions.clone(),
                pack: sent.pack,
                last,
            };
            let answer = link
                .ask(key, json!({"tripPack":offer}), Duration::from_secs(600))
                .await
                .map_err(refused)?;
            if answer["received"] != offer.pack.id {
                return Err(damaged());
            }
            settings::Choice::check(&at, &t.folder)?;
            if last {
                if !kept.ready && kept.origin.as_ref().is_some_and(|o| o.trip == t.id) {
                    let (folder, at) = (t.folder.clone(), at.clone());
                    blocking(move || home::lifetime::reduce(&folder, &at, 1 << 30)).await?;
                }
                kept.ready = true;
                write(&at.with_extension("json"), &kept)?;
                return Ok(sent.left);
            }
            pass += 1;
            write(&at.join("sending.json"), &pass)?;
            if offer.pack.size <= SMALL {
                return Ok(sent.left);
            }
            if pass == LAST {
                return Err(io::Error::other(
                    "The project is still changing too quickly to take along. Try again in a moment.",
                ));
            }
        }
    }
    pub(super) fn build_pass(
        &self,
        t: &ProjectTrip,
        last: bool,
        pass: u32,
        disk: &Disk,
        mut seed: Option<Seed>,
        digests: bool,
    ) -> io::Result<Pass> {
        let at = root(&self.home, &t.id)?;
        files::create_private_dirs(&at)?;
        let _guard = try_file_lock(&at.join(".transfer"))?;
        let choice = settings::Choice::check(&at, &t.folder)?;
        if !Disk::here(&at)?.git {
            return Err(io::Error::other(
                "This computer needs Git to take the project along.",
            ));
        }
        disk.check(choice.files.iter().map(String::as_str))?;
        let path = at.with_extension("json");
        if path.try_exists()? {
            let row = record(&at)?;
            if !row.source
                || row.peer != t.peer
                || row.sessions != t.sessions
                || row.folder != t.folder
                || row.identity != choice.identity
            {
                return Err(damaged());
            }
        } else {
            let row = Record {
                version: 1,
                peer: t.peer.clone(),
                origin: Some(self.departure(t)?),
                identity: home::identity(&t.folder)?,
                from: String::new(),
                stays: None,
                sessions: t.sessions.clone(),
                folder: t.folder.clone(),
                created: now(),
                source: true,
                ready: false,
                home: t.home,
            };
            files::write_new(&path, &serde_json::to_vec(&row)?)?;
        }
        let receipt = at.join(format!("pass-{pass}.json"));
        if receipt.try_exists()? {
            let pass: Pass = read(&receipt)?;
            if pack::valid_id(&pass.pack.id)
                && pack::verified(&pack::pack_path(&self.home, &pass.pack.id), &pass.pack.id)
                    .unwrap_or(false)
            {
                files::write_atomic(&pack::recipient(&self.home, &pass.pack.id, &t.peer), &[])?;
                return Ok(pass);
            }
        }
        let cache = at.join("base");
        if pass != 0 {
            seed = None;
        }
        let shot = self.sendable(&t.folder, &cache, disk)?;
        let prior = if pass > 0 {
            Some(read::<Snapshot>(
                &at.join(format!("first-{}.json", pass - 1)),
            )?)
        } else if t.home {
            Some(self.comparison(&t.folder)?)
        } else if let Some(candidate) = &seed
            && shot.git.is_some()
        {
            committed(&t.folder, &candidate.head).ok()
        } else {
            None
        };
        if prior.is_none() {
            seed = None;
        }
        let making = at.join("packing");
        files::remove_file_synced(&making)?;
        let materialized = if t.home {
            0
        } else {
            needed(
                &t.folder,
                &cache,
                &shot,
                if pass == 0 { None } else { prior.as_ref() },
            )?
        };
        let onward = if last
            && self
                .origin_at(&t.folder)
                .is_some_and(|o| !t.home || o.placement.is_some())
        {
            Some(self.comparison(&t.folder)?)
        } else {
            None
        };
        let built = shot.pack_from(
            &t.folder,
            &cache,
            prior.as_ref(),
            &making,
            onward.as_ref(),
            digests,
        )?;
        let dest = pack::pack_path(&self.home, &built.id);
        files::create_private_dirs(dest.parent().ok_or_else(damaged)?)?;
        files::replace_synced(&making, &dest)?;
        files::write_atomic(&pack::recipient(&self.home, &built.id, &t.peer), &[])?;
        settings::Choice::check(&at, &t.folder)?;
        let left = if last {
            choice.left(&at, &t.folder, &shot)?
        } else {
            LeftBehind::default()
        };
        let space = materialized
            .saturating_mul(2)
            .saturating_add(3 * built.size)
            .saturating_add((choice.files.len() as u64) << 20);
        let sent = Pass {
            seed,
            pack: built,
            left,
            space,
        };
        write(
            &if last {
                at.join("base.json")
            } else {
                at.join(format!("first-{pass}.json"))
            },
            &shot,
        )?;
        write(&receipt, &sent)?;
        Ok(sent)
    }
}
