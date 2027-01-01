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
    /// Re-open the exact final pass after a restart. Advancing sending.json
    /// invalidates the old seal even if the driver stops before it can save
    /// its new stage. A pass is published only after its snapshot is durable.
    pub(super) fn source_matches(&self, trip: &ProjectTrip, sent: Option<&str>) -> io::Result<bool> {
        let at = root(&self.home, &trip.id)?;
        let _guard = try_file_lock(&at.join(".transfer"))?;
        let row = record(&at)?;
        if !row.ready || !row.source || trip.peer != row.peer || trip.folder != row.folder
            || row.identity != home::identity(&row.folder)?
        {
            return Err(io::Error::other("The project folder changed. Check it and try again."));
        }
        let pass: u32 = read(&at.join("sending.json"))?;
        if pass > LAST { return Err(damaged()); }
        let receipt = at.join(format!("pass-{pass}.json"));
        if !receipt.try_exists()? { return Ok(false); }
        let previous: Pass = read(&receipt)?;
        if sent.is_some_and(|s| s != format!("{pass}:{}", previous.pack.id)) {
            return Ok(false);
        }
        let base = at.join("base.json");
        let prior: Snapshot = read(&base)?;
        let visit = self.trip_at(&trip.folder);
        let local = if let Some((id, origin)) = visit {
            let folder = root(&self.home, &id)?;
            let point = home::Point::at(&folder, &origin)?;
            Some((folder.clone(), point.snapshot(&folder, true)?))
        } else {
            if trip.home || trip.folder.starts_with(self.home.join("run/trips")) { return Err(damaged()); }
            None
        };
        let cache = local.as_ref().map_or(&at, |(folder, _)| folder).join("base");
        let mut now = capture_pass(&trip.folder, &cache, &Disk::default(),
            Some((&prior, &revisions_at(&at, pass)?)), &mut Revisions::new())?;
        if let Some((_, arrival)) = local {
            now.carry(&trip.folder, &cache, &arrival, &cache)?;
        }
        if now == prior { return Ok(true); }
        if pass == LAST {
            return Err(io::Error::other("The project is still changing too quickly to take along. Try again in a moment."));
        }
        retain_pass(&at, pass)?;
        write(&at.join("sending.json"), &(pass + 1))?;
        Ok(false)
    }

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
            let (disk, room, seed) = disk(link, key, (pass == 0 && !t.home).then_some(t.folder.as_path())).await?;
            let (places, trip) = (self.clone(), t.clone());
            let sent = blocking(move || places.build_pass(&trip, last, pass, &disk, seed)).await?;
            if sent.space > room {
                return Err(io::Error::other(format!(
                    "The other computer has {} MB free. The project needs {} MB.",
                    room >> 20,
                    sent.space.div_ceil(1 << 20)
                )));
            }
            let mut kept = record(&at)?;
            let offer = Offer {
                basis: sent.basis,
                origin: kept.origin.clone(),
                stays: (last && t.home && sent.left.left_count > 0).then(|| sent.left.clone()),
                seed: sent.seed,
                pass,
                id: t.id.clone(),
                sessions: t.sessions.clone(),
                pack: sent.pack,
                last,
            };
            let mut ask = json!({"tripPack":offer});
            if last && self.trip_at(&t.folder).is_some() && home::commits::capable(link, &t.peer) {
                let (folder, returning) = (t.folder.clone(), t.home);
                ask = blocking(move || {
                    home::notice::describe(&mut ask, &folder, returning)?;
                    Ok(ask)
                }).await?;
            }
            let answer = link.ask(key, ask, Duration::from_secs(600)).await.map_err(refused)?;
            if answer["received"] != offer.pack.id {
                return Err(damaged());
            }
            settings::Choice::check(&at, &t.folder)?;
            if last {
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
    ) -> io::Result<Pass> {
        let at = root(&self.home, &t.id)?;
        files::create_private_dirs(&at)?;
        let _guard = try_file_lock(&at.join(".transfer"))?;
        let choice = settings::Choice::check(&at, &t.folder)?;
        if !Disk::here(&at)?.git {
            return Err(io::Error::other("This computer needs Git to take the project along."));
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
                && pack::verified(&pack::pack_path(&self.home, &pass.pack.id), &pass.pack.id).unwrap_or(false)
            {
                files::write_atomic(&pack::recipient(&self.home, &pass.pack.id, &t.peer), &[])?;
                return Ok(pass);
            }
        }
        // A missing visitor must never become a fresh local departure.
        let visit = self.trip_at(&t.folder);
        if visit.is_none() && (t.home || t.folder.starts_with(self.home.join("run/trips"))) {
            return Err(damaged());
        }
        let mut cache = at.join("base");
        let mut basis = None;
        let mut comparison = None;
        let visiting = visit.is_some();
        let mut revisions = Revisions::new();
        let prior_pass = if pass == 0 { None } else {
            Some((read::<Snapshot>(&at.join(format!("first-{}.json", pass - 1)))?, revisions_at(&at, pass - 1)?))
        };
        let reuse = prior_pass.as_ref().map(|(shot, stamps)| (shot, stamps));
        let shot = if let Some((id, origin)) = visit {
            let local = root(&self.home, &id)?;
            let pinned = at.join("visitor");
            let point: home::Point = if pinned.try_exists()? {
                read(&pinned)?
            } else {
                let point = home::Point::at(&local, &origin)?;
                write(&pinned, &point)?;
                point
            };
            root(&self.home, point.id())?;
            if point.id() != origin.trip {
                basis = Some(point.id().to_owned());
            }
            cache = local.join("base");
            let mut shot = capture_pass(&t.folder, &cache, disk, reuse, &mut revisions)?;
            shot.carry(&t.folder, &cache, &point.snapshot(&local, true)?, &cache)?;
            if (pass == 0 && t.home) || (last && !t.home) {
                comparison = Some(point.snapshot(&local, false)?);
            }
            shot
        } else {
            capture_pass(&t.folder, &cache, disk, reuse, &mut revisions)?
        };
        if pass != 0 {
            seed = None;
        }
        let prior = if let Some((shot, _)) = prior_pass {
            Some(shot)
        } else if t.home {
            comparison.take()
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
        let materialized =
            if t.home { 0 } else { needed(&t.folder, &cache, &shot, if pass == 0 { None } else { prior.as_ref() })? };
        // The transport seed is not evidence that home still has any object.
        // Keep one complete private history, extending it by each pass.
        if !visiting {
            retain_base(&t.folder, &cache, &shot, prior.as_ref().filter(|_| pass > 0))?;
        }
        let built = shot.pack_from(&t.folder, &cache, prior.as_ref(), &making, comparison.as_ref())?;
        let dest = pack::pack_path(&self.home, &built.id);
        files::create_private_dirs(dest.parent().ok_or_else(damaged)?)?;
        files::replace_synced(&making, &dest)?;
        files::write_atomic(&pack::recipient(&self.home, &built.id, &t.peer), &[])?;
        settings::Choice::check(&at, &t.folder)?;
        let left = if last { choice.left(&at, &t.folder, &shot, &cache)? } else { LeftBehind::default() };
        let space = materialized
            .saturating_mul(2)
            .saturating_add(3 * built.size)
            .saturating_add((choice.files.len() as u64) << 20);
        let sent = Pass { basis, seed, pack: built, left, space };
        write(&if last { at.join("base.json") } else { at.join(format!("first-{pass}.json")) }, &shot)?;
        write(&at.join(format!("revisions-{pass}.json")), &revisions)?;
        write(&receipt, &sent)?;
        Ok(sent)
    }
}

pub(super) fn retain_base(
    folder: &Path,
    cache: &Path,
    shot: &Snapshot,
    prior: Option<&Snapshot>,
) -> io::Result<()> {
    let room = kuvo_os::platform::available_space(cache)?.saturating_sub(64 << 20);
    if let Some(trees) = &shot.git {
        let git = Git::scratch(folder, cache)?;
        let path = git.index_path()?.with_file_name("keep-history");
        git.send(trees, prior.and_then(|p| p.git.as_ref()), &path)?;
        let bytes = fs::metadata(&path)?.len();
        if bytes.saturating_mul(2) > room {
            return Err(io::Error::other(
                "Free some space on this computer to keep the project safe while it’s away.",
            ));
        }
        git.import(&path)?;
    } else if room == 0 {
        return Err(io::Error::other(
            "Free some space on this computer before taking the project along.",
        ));
    }
    Ok(())
}
