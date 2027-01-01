//! A trip uses the placement link for both passes. The remote end chooses
//! its own directory. Only its final receipt admits a conversation there.
mod home;
mod sending;
mod settings;
mod start;
use super::super::{Placements, Pull};
use super::*;
use home::Origin;
use kuvo_engine::{LeftBehind, ProjectTrip, ProjectTrips, TripPreview};
use kuvo_peers::{
    directory::ComputerKey,
    project_link::{Answering, Link, Unanswered},
};
use kuvo_store::{files, locks::try_file_lock};
use kuvo_wire::keys::{decode_exact, encode};
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Serialize, Deserialize)]
struct Record {
    #[serde(default)]
    origin: Option<Origin>,
    #[serde(default)]
    identity: String,
    #[serde(default)]
    from: String,
    #[serde(default)]
    stays: Option<LeftBehind>,
    version: u8,
    peer: String,
    sessions: Vec<String>,
    folder: PathBuf,
    source: bool,
    created: u64,
    #[serde(default)]
    ready: bool,
    #[serde(default)]
    home: bool,
}
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn root(home: &Path, id: &str) -> io::Result<PathBuf> {
    if !id.starts_with("mov_")
        || !(8..=48).contains(&id.len())
        || !id[4..].bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return Err(damaged());
    }
    Ok(home.join("run/trips").join(id))
}
fn read<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<T> {
    serde_json::from_reader(kuvo_os::files::open_plain(path)?).map_err(io::Error::other)
}
fn write<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    files::write_atomic(path, &serde_json::to_vec(value)?)
}
fn record(at: &Path) -> io::Result<Record> {
    let record: Record = read(&at.with_extension("json"))?;
    if record.version != 1 {
        return Err(damaged());
    }
    Ok(record)
}
fn unavailable() -> io::Error {
    io::Error::other("The other computer isn’t connected. Connect to it and try again.")
}
fn refused(reason: Unanswered) -> io::Error {
    match reason {
        Unanswered::Refused(why) => io::Error::other(why),
        Unanswered::Older => {
            io::Error::other("The other computer needs a newer version of Kuvo. It updates by itself.")
        }
        _ => unavailable(),
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Offer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    basis: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin: Option<Origin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stays: Option<LeftBehind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seed: Option<Seed>,
    pass: u32,
    id: String,
    sessions: Vec<String>,
    pack: pack::Built,
    last: bool,
}
#[derive(Serialize, Deserialize)]
struct Pass {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    basis: Option<String>,
    space: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seed: Option<Seed>,
    pack: pack::Built,
    left: LeftBehind,
}

/// A placement can lend a commit. Its index and working files are never
/// read or changed. Both ends verify they actually have the same object.
#[derive(Clone, Serialize, Deserialize)]
struct Seed {
    placement: String,
    head: String,
}

fn committed(folder: &Path, head: &str) -> io::Result<Snapshot> {
    git::check_oid(head)?;
    let tree = Git::at(folder).text(&["rev-parse", "--verify", &format!("{head}^{{tree}}")])?;
    git::check_oid(&tree)?;
    Ok(Snapshot {
        git: Some(Trees {
            head: Some(head.to_owned()),
            index: tree.clone(),
            work: tree,
            branch: None,
        }),
        ..Default::default()
    })
}

async fn blocking<T: Send + 'static>(
    job: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(job)
        .await
        .map_err(io::Error::other)?
}

fn preview(home: &Path, folder: &Path) -> io::Result<TripPreview> {
    let known = folder.to_str().and_then(|dir| source::listed(home, dir)).map(|(_, v)| v);
    let name = known
        .as_ref()
        .and_then(|row| row.get("name"))
        .and_then(Value::as_str)
        .or_else(|| folder.file_name().and_then(|s| s.to_str()))
        .unwrap_or("project")
        .to_owned();
    let mut result = TripPreview { identity: home::stamp(home, folder)?, name, ..Default::default() };
    let names = settings::list(folder)?;
    match settings::remembered(home, folder, &names)? {
        Some(true) => {
            result.copying_settings = true;
            result.remembered_files = names;
        }
        Some(false) => {}
        None => result.env = names,
    }
    Ok(result)
}
fn link(places: &Placements) -> io::Result<&Link> {
    places.link.get().ok_or_else(unavailable)
}
async fn disk(
    link: &Link,
    key: ComputerKey,
    folder: Option<&Path>,
) -> io::Result<(Disk, u64, Option<Seed>)> {
    let query = json!({"tripDisk":folder});
    let answer = link
        .ask(key, query, Duration::from_secs(5))
        .await
        .map_err(refused)?;
    Ok((
        serde_json::from_value(answer["disk"].clone())?,
        answer["room"].as_u64().ok_or_else(damaged)?,
        serde_json::from_value(answer["seed"].clone())?,
    ))
}

impl ProjectTrips for Placements {
    fn activated(&self, id: &str) {
        self.combine(id)
    }

    fn sent_pass(&self, id: &str) -> io::Result<String> {
        let at = root(&self.home, id)?;
        let pass: u32 = read(&at.join("sending.json"))?;
        let sent: Pass = read(&at.join(format!("pass-{pass}.json")))?;
        Ok(format!("{pass}:{}", sent.pack.id))
    }

    fn check_source<'a>(&'a self, trip: &'a ProjectTrip, sent: Option<&'a str>) -> Answering<'a, io::Result<bool>> {
        let (places, trip, sent) = (self.clone(), trip.clone(), sent.map(str::to_owned));
        Box::pin(blocking(move || places.source_matches(&trip, sent.as_deref())))
    }

    fn check_copy<'a>(&'a self, id: &'a str, sent: Option<&'a str>) -> Answering<'a, io::Result<()>> {
        let (home, id, sent) = (self.home.clone(), id.to_owned(), sent.map(str::to_owned));
        Box::pin(blocking(move || check_received(&home, &id, sent.as_deref())))
    }

    fn freeze(&self, trip: &ProjectTrip, names: Option<&[String]>, identity: Option<&str>) -> io::Result<()> {
        settings::freeze(&self.home, trip, names, identity)
    }
    fn bundle(&self, trip: &ProjectTrip, carry: &Path) -> io::Result<()> {
        settings::bundle(&self.home, trip, carry)
    }
    fn settle(
        &self,
        peer: &str,
        trip: &str,
        admitted: bool,
        carry: Option<&Path>,
    ) -> io::Result<()> {
        settings::settle(&self.home, peer, trip, admitted, carry)
    }

    fn returning(&self, folder: &Path, peer: &str) -> bool {
        self.trip_at(folder).is_some_and(|(_, o)| o.computer == peer)
    }
    fn can_admit(&self, peer: &str, id: &str, carry: &Path) -> io::Result<()> {
        let at = root(&self.home, id)?;
        let row = record(&at)?;
        self.receive(peer, id, row.sessions.first().ok_or_else(damaged)?)?;
        if row.home {
            home::preflight(&self.home, id)?;
        }
        settings::install(&row, carry, &at, false).map(drop)
    }
    fn admit<'a>(
        &'a self,
        peer: &'a str,
        id: &'a str,
        carry: &'a Path,
        family: &'a [String],
    ) -> Answering<'a, io::Result<Option<String>>> {
        Box::pin(async move {
            let at = root(&self.home, id)?;
            let mut row = match record(&at) {
                Ok(row)
                    if !row.source
                        && row.ready
                        && row.peer == peer
                        && row.sessions.iter().all(|s| family.contains(s)) =>
                {
                    Some(row)
                }
                Err(e) if home::transient(&e) => return Err(e),
                _ => None,
            };
            if let Some(row) = row.as_mut() {
                if row.sessions != family {
                    row.sessions = family.to_vec();
                    write(&at.with_extension("json"), row)?;
                }
                self.settle(peer, id, true, Some(carry))?;
            }
            for session in family {
                self.show_trip(id, session)?;
            }
            if let Some(row) = row.filter(|r| r.home) {
                self.home_action(id, "arrive").await.or_else(|e| home::interrupted(&at, e))?;
                if let Some(origin) = row.origin
                    && let Ok(base) = root(&self.home, &origin.trip)
                    && home::returned(&base, id).is_file()
                {
                    return Ok(Some(id.to_owned()));
                }
            }
            Ok(None)
        })
    }
    fn accepted(&self, peer: &str, id: &str) -> io::Result<()> {
        self.accept_return(peer, id, try_file_lock)
    }
    fn quiet(&self, session: &str) {
        self.quiet_landing(session);
    }
    fn home(&self, folder: &Path) -> Option<(String, Value)> {
        let (_, o) = self.trip_at(folder)?;
        Some((o.directory.clone(), o.public()))
    }
    fn deleting<'a>(&'a self, folder: &'a Path) -> Answering<'a, io::Result<Option<String>>> {
        Box::pin(self.leaving_files(folder))
    }
    fn deleted<'a>(&'a self, session: &'a str, folder: &'a Path) -> Answering<'a, io::Result<()>> {
        Box::pin(self.trip_retired(session, Some(folder)))
    }
    fn retired<'a>(&'a self, session: &'a str) -> Answering<'a, io::Result<()>> {
        Box::pin(self.trip_retired(session, None))
    }

    fn inspect<'a>(&'a self, folder: &'a Path, _peers: Vec<String>) -> Answering<'a, io::Result<TripPreview>> {
        Box::pin(async move {
            let (home, folder) = (self.home.clone(), folder.to_owned());
            let origin = self.trip_at(&folder);
            let mut report = blocking(move || preview(&home, &folder)).await?;
            if let Some((_, o)) = origin {
                report.name = o.project;
                report.home = Some(o.computer);
                report.env.clear();
                report.copying_settings = false;
                report.remembered_files.clear();
            }
            Ok(report)
        })
    }
    fn send<'a>(
        &'a self,
        trip: &'a ProjectTrip,
        last: bool,
    ) -> Answering<'a, io::Result<LeftBehind>> {
        Box::pin(sending::awake(self.send_folder(trip, last)))
    }
    fn receive(&self, peer: &str, trip: &str, session: &str) -> io::Result<PathBuf> {
        let at = root(&self.home, trip)?;
        let kept = record(&at)?;
        if !kept.ready
            || kept.source
            || kept.peer != peer
            || !kept.sessions.iter().any(|s| s == session)
            || !kept.home && kept.folder != at.join("work")
            || !fs::symlink_metadata(&kept.folder)?.is_dir()
            || !kept.home && home::identity(&kept.folder)? != kept.identity
        {
            return Err(damaged());
        }
        if kept.home {
            let (_, original) = home::original(&self.home, kept.origin.as_ref().ok_or_else(damaged)?)?;
            if original.folder != kept.folder || home::identity(&kept.folder)? != original.identity {
                return Err(damaged());
            }
        }
        Ok(kept.folder)
    }
}

impl Placements {
    fn accept_return(
        &self,
        peer: &str,
        id: &str,
        lock: fn(&Path) -> io::Result<kuvo_store::locks::FileLock>,
    ) -> io::Result<()> {
        let at = root(&self.home, id)?;
        let row = record(&at)?;
        let dest = row.folder.parent().ok_or_else(damaged)?;
        if !row.source || !row.home || !row.ready || row.peer != peer
            || dest.parent() != at.parent() || row.folder != dest.join("work")
        {
            return Err(damaged());
        }
        // A later session in this copy may have returned while this
        // switch was waiting for its reply. Never rewind that return.
        let _lock = lock(&dest.join(".transfer"))?;
        let pinned: home::Point = read(&at.join("visitor"))?;
        let current: home::Point = read(&dest.join("visitor"))?;
        if current.id() == pinned.id() {
            home::remember(&at, &home::returned(dest, id))?;
            write(&dest.join("visitor"), &home::Point::Returned(id.to_owned()))?;
        }
        Ok(())
    }

    pub(in crate::work::placements) async fn trip_answer(
        &self,
        from: ComputerKey,
        ask: &Value,
    ) -> io::Result<Value> {
        sending::awake(self.answer_pass(from, ask)).await
    }
    async fn answer_pass(&self, from: ComputerKey, ask: &Value) -> io::Result<Value> {
        if let Some(id) = ask["tripAccepted"].as_str() {
            let (places, id) = (self.clone(), id.to_owned());
            return blocking(move || places.late_acceptance(&encode(&from), &id)).await;
        }
        if let Some(value) = ask.get("tripCommits") {
            return self.receive_commits(from, value).await;
        }
        if let Some(value) = ask.get("tripStart") {
            let own = self.clone();
            let value = value.clone();
            return blocking(move || own.initial_offer(from, value)).await;
        }
        if let Some(id) = ask["tripStarted"].as_str() {
            return self.admit_start(&encode(&from), id);
        }
        if let Some(id) = ask["tripAbort"].as_str() {
            return self.abort_start(&encode(&from), id);
        }
        if let Some(id) = ask["tripClosed"].as_str() {
            return self.close_child(&encode(&from), id);
        }
        if ask.get("tripDisk").is_some() {
            let run = self.home.join("run/trips");
            files::create_private_dirs(&run)?;
            let mut disk = Disk::here(&run)?;
            if let Some(n) = &mut disk.path_limit {
                *n = n.saturating_sub(55);
            }
            let room = kuvo_os::platform::available_space(&run)?.saturating_sub(64 << 20);
            let seed = ask["tripDisk"].as_str().and_then(|dir| {
                let p = self
                    .all()
                    .into_iter()
                    .find(|p| p.from == encode(&from) && p.source == dir && self.live_visit(p))?;
                Some(Seed { head: p.placed?.head?, placement: p.id })
            });
            let answer = json!({"disk":disk,"room":room,"seed":seed});
            return Ok(answer);
        }
        let offer: Offer = serde_json::from_value(ask["tripPack"].clone())?;
        let at = root(&self.home, &offer.id)?;
        let peer = encode(&from);
        let origin = offer.origin.clone().ok_or_else(damaged)?;
        let view = link(self)?.reader().view();
        let returning = view.roster.here.map(|k| encode(&k)).as_ref() == Some(&origin.computer);
        let name = view.roster.member(&from).map(|p| p.name.clone()).ok_or_else(damaged)?;
        drop(view);
        let original = if returning {
            if offer.seed.is_some() {
                return Err(damaged());
            }
            let (_, local) = home::original(&self.home, &origin)?;
            Some(local)
        } else {
            None
        };
        if offer.pass > sending::LAST
            || offer.pass == 0 && offer.last
            || offer.pass != 0 && offer.seed.is_some()
            || offer.sessions.is_empty()
            || offer.sessions.len() > 21
            || offer.sessions.iter().any(|id| !id.starts_with("ses_") || id.len() > 128)
        {
            return Err(damaged());
        }
        files::create_private_dirs(&at)?;
        let lock = at.join(".transfer");
        let _guard = blocking(move || kuvo_store::locks::file_lock(&lock)).await?;
        if at.join("aborted").try_exists()? {
            return Err(damaged());
        }
        let path = at.with_extension("json");
        let mut row = if path.try_exists()? {
            record(&at)?
        } else {
            if offer.last {
                return Err(damaged());
            }
            let row = Record {
                version: 1,
                peer: peer.clone(),
                sessions: offer.sessions.clone(),
                folder: original.as_ref().map_or_else(|| at.join("work"), |r| r.folder.clone()),
                origin: Some(origin.clone()),
                identity: String::new(),
                from: name,
                stays: None,
                created: now(),
                source: false,
                ready: false,
                home: returning,
            };
            files::write_new(&path, &serde_json::to_vec(&row)?)?;
            row
        };
        if row.source
            || row.peer != peer
            || row.sessions != offer.sessions
            || row.home != returning
            || row.origin.as_ref() != Some(&origin)
        {
            return Err(damaged());
        }
        let built = &offer.pack;
        let receipt = at.join(format!("pass-{}.json", offer.pass));
        if receipt.try_exists()? {
            let previous: pack::Built = read(&receipt)?;
            if previous != *built {
                return Err(damaged());
            }
        } else {
            if offer.pass > 0 && !at.join(format!("pass-{}.json", offer.pass - 1)).try_exists()? {
                return Err(damaged());
            }
            if row.ready {
                // A late save extends the sealed copy by one numbered delta.
                // Never reopen an admitted folder or an earlier generation.
                if !offer.last || offer.pass == 0 || at.join("admitted").try_exists()? {
                    return Err(damaged());
                }
                retain_pass(&at, offer.pass - 1)?;
                row.ready = false;
                write(&path, &row)?;
            }
            let _awake = kuvo_os::rental::enter().map_err(|_| unavailable())?;
            pack::check_room(&at, built.size)?;
            built.check()?;
            if !pack::valid_id(&built.id) {
                return Err(damaged());
            }
            let staging = self.home.join("run/trips/parts").join(&built.id);
            files::create_private_dirs(&staging)?;
            let lock = staging.join(".pull");
            let _pull = blocking(move || kuvo_store::locks::file_lock(&lock)).await?;
            let mut progress = tokio::time::Instant::now();
            let mut done = 0;
            let mut damaged_once = false;
            let archive = loop {
                let offset = std::sync::atomic::AtomicU64::new(done);
                let result = self
                    .pull_into(link(self)?, from, &staging, built, |n, _| {
                        offset.fetch_max(n, std::sync::atomic::Ordering::Relaxed);
                    })
                    .await;
                if offset.into_inner() > done {
                    progress = tokio::time::Instant::now();
                    done = fs::metadata(staging.join(format!("{}.part", built.id))).map_or(0, |m| m.len());
                }
                match result {
                    Ok(path) => break path,
                    Err(Pull::Failed(s)) => return Err(io::Error::other(s)),
                    Err(Pull::Gone) if !damaged_once => damaged_once = true,
                    Err(Pull::Away) if progress.elapsed() < Duration::from_secs(600) => {
                        tokio::time::sleep(Duration::from_secs(2)).await
                    }
                    Err(_) => return Err(unavailable()),
                }
            };
            if returning {
                let engine = self.engine.get().ok_or_else(unavailable)?;
                let _folder = engine.folders().enter(&row.folder).await?;
                let (home, send, peer) = (self.home.clone(), offer.clone(), row.from.clone());
                blocking(move || home::receive_return(&home, &send, &peer, &archive)).await?;
            } else {
                let folder = at.clone();
                let reuse = offer
                    .seed
                    .as_ref()
                    .map(|seed| {
                        let old = self
                            .get(&seed.placement)
                            .filter(|p| p.from == peer && !offer.last && self.live_visit(p))
                            .ok_or_else(damaged)?;
                        Ok::<_, io::Error>((PathBuf::from(old.directory.ok_or_else(damaged)?), seed.head.clone()))
                    })
                    .transpose()?;
                let send = offer.clone();
                let (identity, revisions) = blocking(move || {
                    let mut revisions = Revisions::new();
                    let identity = install_copy(&folder, &send, &archive, reuse, &mut revisions)?;
                    Ok((identity, revisions))
                }).await?;
                row.identity = identity;
                write(&path, &row)?;
                write(&at.join(format!("revisions-{}.json", offer.pass)), &revisions)?;
            }
            if offer.last {
                home::notice::record_offer(&at, &row, ask)?;
            }
            write(&receipt, built)?;
        }
        if offer.last && !row.ready && !at.join(format!("first-{}.json", offer.pass)).try_exists()? {
            row.stays = offer.stays;
            row.ready = true;
            write(&path, &row)?;
        }
        Ok(json!({"received":built.id}))
    }
}

// The prior snapshot must survive a crash during a replacement of base.json.
fn retain_pass(at: &Path, pass: u32) -> io::Result<()> {
    let saved = at.join(format!("first-{pass}.json"));
    if !saved.try_exists()? {
        let base = at.join("base.json");
        files::write_new(&saved, &fs::read(base)?)?;
    }
    Ok(())
}

fn revisions_at(at: &Path, pass: u32) -> io::Result<Revisions> {
    Ok(files::read_json(&at.join(format!("revisions-{pass}.json")))?.unwrap_or_default())
}

fn latest_pass(at: &Path) -> Option<u32> {
    (0..=sending::LAST).rev().find(|n| at.join(format!("pass-{n}.json")).is_file())
}

fn check_received(home: &Path, id: &str, sent: Option<&str>) -> io::Result<()> {
    let at = root(home, id)?;
    let _guard = try_file_lock(&at.join(".transfer"))?;
    let row = record(&at)?;
    if row.source || !row.ready { return Err(damaged()); }
    let pass = latest_pass(&at).ok_or_else(damaged)?;
    let received: pack::Built = read(&at.join(format!("pass-{pass}.json")))?;
    if sent.is_some_and(|s| s != format!("{pass}:{}", received.id)) {
        return Err(damaged());
    }
    if row.home {
        return home::verify_return(home, id);
    }
    let expected = read(&at.join("base.json"))?;
    verify_work(&at, pass, &expected, &expected, &revisions_at(&at, pass)?, &mut Revisions::new())
}

fn verify_work(
    at: &Path, pass: u32, expected: &Snapshot, previous: &Snapshot,
    old: &Revisions, revisions: &mut Revisions,
) -> io::Result<()> {
    let work = at.join("work");
    let cache = at.join("base");
    let intact = if let Some(trees) = &expected.git {
        // A retry can replace the final pass. Check removals from every
        // earlier copy, even at activation when the stamps are current.
        let mut earlier = BTreeSet::new();
        for n in 0..pass {
            let prior: Snapshot = read(&at.join(format!("first-{n}.json")))?;
            earlier.insert(prior.git.ok_or_else(damaged)?.work);
        }
        git::received(&work, &cache, trees, &earlier, previous.git.as_ref(), old, revisions)?
    } else {
        let actual = capture_pass(&work, &cache, &Disk::default(), Some((previous, old)), revisions)?;
        actual.git.is_none() && actual.files.len() == expected.files.len()
            && actual.files.iter().all(|(name, f)| expected.files.get(name)
                .is_some_and(|e| e.digest == f.digest && (cfg!(windows) || f.mode == e.mode)))
    };
    if !intact {
        return Err(io::Error::other("The project files didn’t arrive intact."));
    }
    Ok(())
}

fn receive_copy(at: &Path, offer: &Offer, archive: &Path, reuse: Option<(PathBuf, String)>) -> io::Result<String> {
    install_copy(at, offer, archive, reuse, &mut Revisions::new())
}

fn install_copy(at: &Path, offer: &Offer, archive: &Path, reuse: Option<(PathBuf, String)>, revisions: &mut Revisions) -> io::Result<String> {
    let work = at.join("work");
    let cache = at.join("base");
    let record = record(at)?;
    let original = at.join("original.json");
    let path = if offer.last { at.join("base.json") } else { at.join(format!("first-{}.json", offer.pass)) };
    if offer.pass == 0 {
        let pending = at.join("pending.json");
        if work.try_exists()?
            && !(offer.sessions.is_empty() && fs::symlink_metadata(&work)?.is_dir() && Placements::empty(&work))
        {
            let (previous, stamp): (pack::Built, String) = read(&pending)?;
            if previous != offer.pack || home::identity(&work)? != stamp {
                return Err(damaged());
            }
            return Ok(stamp);
        }
        let prior = reuse.as_ref().map(|(folder, head)| committed(folder, head)).transpose()?;
        let staging = tempfile::Builder::new().prefix("trip-").tempdir_in(at)?;
        let new = staging.path().join("project");
        let first = super::receive_with_base(
            archive,
            &new,
            reuse.as_ref().zip(prior.as_ref()).map(|((path, _), p)| (path.as_path(), p)),
            Some(&original),
        )?;
        if let Some(trees) = &first.git {
            Git::scratch(&new, &cache)?.retain(trees)?;
        } else {
            let copy = capture_pass(&new, &cache, &Disk::default(), None, revisions)?;
            if !copy.files.iter().all(|(n, f)| first.files.get(n).is_some_and(|e| e.digest == f.digest))
                || first.files.len() != copy.files.len()
            {
                return Err(damaged());
            }
        }
        write(&path, &first)?;
        if let Some(origin) = &offer.origin {
            write(&at.join("visitor"), &home::Point::Departure(origin.trip.clone()))?;
        }
        let stamp = home::identity(&new)?;
        write(&pending, &(&offer.pack, &stamp))?;
        if offer.sessions.is_empty() && work.try_exists()? {
            fs::remove_dir(&work)?;
        }
        files::replace_synced(&new, &work)?;
        return Ok(stamp);
    }
    if record.identity != home::identity(&work)? {
        return Err(damaged());
    }
    let prior = read(&at.join(format!("first-{}.json", offer.pass - 1)))?;
    let onward = offer.origin.as_ref().is_some_and(|o| o.trip != offer.id);
    let next =
        landing::import_from(&work, &cache, &prior, archive, (onward && offer.last).then_some(original.as_path()))?;
    landing::Landing::new(&work, &cache, &at.join("landing")).update_copy(&prior, &next)?;
    if record.identity != home::identity(&work)? {
        return Err(damaged());
    }
    if onward && offer.last {
        let origin = offer.origin.as_ref().ok_or_else(damaged)?;
        let id = offer.basis.as_ref().unwrap_or(&origin.trip);
        root(at, id)?;
        write(&at.join("visitor"), &home::Point::Inherited(id.clone()))?;
    }
    let old = revisions_at(at, offer.pass - 1)?;
    verify_work(at, offer.pass, &next, &prior, &old, revisions)?;
    write(&path, &next)?;
    Ok(record.identity)
}
/// Sweep only data we can prove was not made live. A final copy can be
/// the sole working folder after the switch, including after a downgrade.
impl Placements {
    pub(in crate::work::placements) fn sweep_trips(&self) {
        let Ok(entries) = fs::read_dir(self.home.join("run/trips")) else {
            return;
        };
        let now = now();
        for p in self
            .all()
            .iter()
            .filter(|p| p.state == crate::work::placements::model::State::Cancelled && self.visiting(p))
        {
            let _ = self.cancel_visit(p);
        }
        for entry in entries.flatten() {
            let path = entry.path();
            if path.ends_with("parts") {
                if let Ok(parts) = fs::read_dir(&path) {
                    for entry in parts.flatten() {
                        let id = entry.file_name();
                        let Some(id) = id.to_str().filter(|id| pack::valid_id(id)) else {
                            continue;
                        };
                        let dir = entry.path();
                        let part = dir.join(format!("{id}.part"));
                        if let Ok(_lock) = try_file_lock(&dir.join(".pull"))
                            && (old(&part) || !part.exists() && old(&dir))
                        {
                            let _ = files::remove_file_synced(&part);
                            drop(_lock);
                            let _ = files::remove_tree_synced(&dir);
                        }
                    }
                }
                continue;
            }
            if entry.file_type().is_ok_and(|k| k.is_dir())
                && path.file_name().and_then(|s| s.to_str()).is_some_and(|s| root(&self.home, s).is_ok())
            {
                // A first copy starts while this sweep is running on reconnect.
                // Leave its lock alone unless there is something to discard.
                // Recheck ownership under the lock before removing anything.
                if path.join("listed.json").exists()
                    || !["choice.json", "settings", "aborted"].iter().any(|name| path.join(name).exists())
                {
                    continue;
                }
                let journal = self.home.join("run/moves").join(entry.file_name()).with_extension("json");
                if let Ok(lock) = try_file_lock(&path.join(".transfer"))
                    && path.with_extension("json").try_exists().is_ok_and(|found| !found)
                    && journal.try_exists().is_ok_and(|found| !found)
                    && !path.join("admitted").exists()
                    && !path.join("listed.json").exists()
                {
                    let _ = files::remove_tree_synced(&path.join("settings"));
                    let _ = files::remove_file_synced(&path.join("choice.json"));
                    if old(&path.join("aborted")) && !path.join("work").exists() && !path.join("closed").exists() {
                        drop(lock);
                        let _ = files::remove_tree_synced(&path);
                    }
                }
                continue;
            }
            if path.extension().is_none_or(|s| s != "json") {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let Ok(at) = root(&self.home, id) else {
                continue;
            };
            let Ok(kept) = record(&at) else { continue };
            if now.saturating_sub(kept.created) < 86400
                || self.home.join("run/moves").join(format!("{id}.json")).exists()
            {
                continue;
            }
            let Ok(_transfer) = try_file_lock(&at.join(".transfer")) else {
                continue;
            };
            let Ok(kept) = record(&at) else { continue };
            if !at.join("admitted").is_file() {
                continue;
            }
            match self.expire_trip(id, &kept, now) {
                Ok(true) => {
                    drop(_transfer);
                    if files::remove_tree_synced(&at).is_ok() {
                        let _ = files::remove_file_synced(&path);
                    }
                    continue;
                }
                Err(_) => continue,
                Ok(false) => {}
            }
            for pass in 0..=sending::LAST {
                for prefix in ["first", "pass", "revisions"] {
                    let _ = files::remove_file_synced(&at.join(format!("{prefix}-{pass}.json")));
                }
            }
            for name in ["sending.json", "pending.json"] {
                let _ = files::remove_file_synced(&at.join(name));
            }
        }
    }
}

fn old(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .and_then(|m| m.modified())
        .is_ok_and(|time| time.elapsed().is_ok_and(|age| age >= Duration::from_secs(86400)))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{git, repo};
    use super::*;

    #[test]
    fn an_older_copy_lends_only_its_commit_and_keeps_its_edits() {
        let temp = tempfile::tempdir().unwrap();
        let folder = repo(temp.path());
        let other = temp.path().join("existing");
        git(temp.path(), &["clone", "-q", "website", "existing"]);
        fs::write(other.join("page"), "earlier work").unwrap();
        fs::write(folder.join("page"), "new edit").unwrap();
        let cache = temp.path().join("cache");
        let base = committed(&other, &git(&other, &["rev-parse", "HEAD"])).unwrap();
        let snapshot = capture(&folder, &cache, &Disk::default()).unwrap();
        let archive = temp.path().join("pack");
        snapshot
            .pack(&folder, &cache, Some(&base), &archive)
            .unwrap();
        let dest = temp.path().join("dest");
        receive(&archive, &dest, Some((&other, &base))).unwrap();
        assert_eq!(fs::read_to_string(dest.join("page")).unwrap(), "new edit");
        assert_eq!(
            fs::read_to_string(other.join("page")).unwrap(),
            "earlier work"
        );
        assert_eq!(git(&dest, &["branch", "--show-current"]), "main");
    }

    #[test]
    fn what_stayed_includes_deep_and_uppercase_private_files() {
        for tracked in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let project = if tracked {
                repo(tmp.path())
            } else {
                let p = tmp.path().join("plain");
                fs::create_dir(&p).unwrap();
                p
            };
            fs::create_dir_all(project.join("services/api")).unwrap();
            if tracked {
                fs::write(project.join(".gitignore"), "services/\n").unwrap();
            }
            for name in [".ENV", "services/api/.env.local"] {
                fs::write(project.join(name), "local only").unwrap();
            }
            let cache = tmp.path().join("cache");
            let shot = capture(&project, &cache, &Disk::default()).unwrap();
            assert_eq!(
                shot.left_behind(&project, &cache).unwrap(),
                (vec![".ENV".into(), "services/api/.env.local".into()], 2)
            );
        }
    }

    #[test]
    fn chooser_does_not_capture_or_probe() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let project = repo(tmp.path());
        fs::write(project.join(".git/MERGE_HEAD"), "in progress").unwrap();
        fs::write(project.join(".env"), "local only").unwrap();
        let choice = preview(&home, &project).unwrap();
        assert_eq!(choice.env, [".env"]);
        assert!(!home.join("run/trips").exists());
    }

    #[test]
    fn one_hash_can_serve_two_destinations_without_sharing_with_a_third() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let path = home.join("pack");
        fs::write(&path, "test").unwrap();
        let id = pack::digest_of(&path).unwrap();
        let targets = [encode(&[11; 32]), encode(&[12; 32])];
        files::create_private_dirs(pack::pack_path(home, &id).parent().unwrap()).unwrap();
        files::replace_synced(&path, &pack::pack_path(home, &id)).unwrap();
        for peer in &targets {
            files::write_atomic(&pack::recipient(home, &id, peer), peer.as_bytes()).unwrap();
        }
        for peer in &targets {
            assert_eq!(pack::chunk(home, peer, &id, 0, 4).unwrap(), b"test");
        }
        assert!(pack::chunk(home, &encode(&[13; 32]), &id, 0, 4).is_err());
    }

    fn owner(h: &Path) -> Placements {
        Placements::new(h, crate::work::placements::WorkSettings::new(h, &h.join("account"), false))
    }
    #[test]
    fn replaced_visitor_never_supplies_files() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let h = tmp.path();
        let at = root(h, "mov_visit")?;
        let folder = at.join("work");
        fs::create_dir_all(&folder)?;
        let mut t = sample_trip(&folder);
        t.env = None;
        let row = sample_record(&t, &folder, false);
        write(&at.with_extension("json"), &row)?;
        fs::rename(&folder, at.join("original"))?;
        fs::create_dir(&folder)?;
        fs::write(folder.join(".env"), "other")?;
        assert!(owner(h).trip_at(&folder).is_none());
        assert!(preview(h, &folder).is_err());
        assert!(owner(h).freeze(&t, None, None).is_err());
        Ok(())
    }
    #[test]
    fn sweeping_abandoned_choices_leaves_a_start_its_transfer_lock() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let h = tmp.path();
        let source = root(h, "mov_source")?;
        let visitor = root(h, "mov_visitor")?;
        files::create_private_dirs(&source)?;
        files::write_new(&source.join("listed.json"), b"null")?;
        files::create_private_dirs(&visitor.join("work"))?;
        owner(h).sweep_trips();
        // The kernel drops the lock when the sweep ends, but claiming it
        // leaves the lock file behind. A concurrent first copy would fail.
        for at in [source, visitor] {
            assert!(!at.join(".transfer").exists(), "sweep claimed {at:?}");
        }
        Ok(())
    }

    #[test]
    fn an_abandoned_confirmation_cannot_keep_private_bytes() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let h = tmp.path();
        let folder = h.join("site");
        fs::create_dir(&folder)?;
        fs::write(folder.join(".env"), "approved")?;
        let t = sample_trip(&folder);
        let at = root(h, &t.id)?;
        let old = preview(h, &folder)?;
        fs::rename(&folder, h.join("moved"))?;
        fs::create_dir(&folder)?;
        fs::write(folder.join(".env"), "replacement")?;
        assert_eq!(
            owner(h).freeze(&t, Some(&old.env), Some(&old.identity)).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert!(!at.join("settings/.env").exists());
        owner(h).freeze(&t, Some(&[".env".to_owned()]), Some(&home::identity(&folder)?))?;
        assert!(at.join("settings/.env").is_file());
        owner(h).sweep_trips();
        assert!(!at.join("settings/.env").exists());
        Ok(())
    }
    #[cfg(unix)]
    #[test]
    fn a_late_link_keeps_settings_outside_the_project_and_finishes_admission() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let h = tmp.path();
        let at = root(h, "mov_example")?;
        let folder = at.join("work");
        fs::create_dir_all(&folder)?;
        let t = sample_trip(&folder);
        write(&at.with_extension("json"), &sample_record(&t, &folder, false))?;
        write(&at.join("base.json"), &Snapshot::default())?;
        let carry = h.join("carry");
        fs::create_dir_all(carry.join("trip-settings/api"))?;
        fs::write(carry.join("trip-settings/api/.env"), "approved")?;
        owner(h).can_admit(&t.peer, &t.id, &carry)?;
        assert!(!folder.join("api").exists());
        std::os::unix::fs::symlink(h, folder.join("api"))?;
        assert!(owner(h).can_admit(&t.peer, &t.id, &carry).is_err());
        for _ in 0..2 {
            settings::settle(h, &t.peer, &t.id, true, Some(&carry))?;
        }
        assert!(!h.join(".env").exists());
        assert!(at.join("admitted").exists());
        assert_eq!(fs::read(at.join("settings/api/.env"))?, b"approved");
        Ok(())
    }

    fn sample_trip(folder: &Path) -> ProjectTrip {
        ProjectTrip {
            id: "mov_example".into(),
            folder: folder.to_owned(),
            peer: encode(&[3; 32]),
            sessions: vec!["ses_copy".into()],
            env: Some(true),
            home: false,
        }
    }
    fn sample_record(t: &ProjectTrip, folder: &Path, source: bool) -> Record {
        Record {
            version: 1,
            peer: t.peer.clone(),
            created: now(),
            sessions: t.sessions.clone(),
            folder: folder.to_owned(),
            source,
            identity: if folder.exists() {
                home::identity(folder).unwrap()
            } else {
                String::new()
            },
            origin: Some(Origin::example()),
            home: false,
            from: "Studio".into(),
            stays: None,
            ready: true,
        }
    }

    #[test]
    fn a_yes_is_for_these_names_and_these_bytes_and_admission_happens_once() {
        for tracked in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let home = tmp.path().join("home");
            let folder = if tracked {
                repo(tmp.path())
            } else {
                let p = tmp.path().join("plain");
                fs::create_dir(&p).unwrap();
                p
            };
            if tracked {
                fs::write(folder.join(".env"), "template").unwrap();
                git(&folder, &["add", ".env"]);
                git(&folder, &["commit", "-qm", "template"]);
                git(&folder, &["update-index", "--skip-worktree", ".env"]);
            }
            fs::write(folder.join(".env"), "approved").unwrap();
            let trip = sample_trip(&folder);
            let at = root(&home, &trip.id).unwrap();
            let names = vec![".env".to_owned()];
            let yes = || settings::freeze(&home, &trip, Some(&names), Some(&home::identity(&folder).unwrap()));
            assert!(settings::freeze(&home, &trip, None, None).is_err());
            fs::write(folder.join(".env.new"), "local only").unwrap();
            assert!(yes().is_err());
            fs::remove_file(folder.join(".env.new")).unwrap();
            fs::write(folder.join(".env"), vec![0; 1_048_577]).unwrap();
            assert!(yes().is_err());
            fs::write(folder.join(".env"), "approved").unwrap();
            yes().unwrap();
            write(&at.with_extension("json"), &sample_record(&trip, &folder, true)).unwrap();
            fs::write(folder.join(".env"), "edited later").unwrap();
            fs::write(folder.join(".env.new"), "new").unwrap();
            let base = at.join("base");
            let shot = capture(&folder, &base, &Disk::default()).unwrap();
            let choice = settings::Choice::check(&at, &folder).unwrap();
            let stays = choice.left(&at, &folder, &shot, &base).unwrap();
            assert_eq!(stays.left_count, 2);
            let archive = at.join("out");
            shot.pack(&folder, &base, None, &archive).unwrap();
            let dest = tmp.path().join("dest");
            let other = root(&dest, &trip.id).unwrap();
            files::create_private_dirs(&other).unwrap();
            let work = other.join("work");
            let first = receive(&archive, &work, None).unwrap();
            write(&other.join("base.json"), &first).unwrap();
            write(&other.with_extension("json"), &sample_record(&trip, &work, false)).unwrap();
            let carry = at.join("carry");
            settings::bundle(&home, &trip, &carry).unwrap();
            assert!(!carry.join("trip-settings/.env.new").exists());
            let settle = || settings::settle(&dest, &trip.peer, &trip.id, true, Some(&carry));
            settle().unwrap();
            assert!(fs::read(work.join(".env")).unwrap() == b"approved");
            fs::write(work.join(".env"), "edited away").unwrap();
            settle().unwrap();
            assert!(fs::read(work.join(".env")).unwrap() == b"edited away");
            assert!(settings::settle(&dest, &trip.peer, &trip.id, false, None).is_err());
            assert!(work.exists());
            if tracked {
                assert!(git(&work, &["ls-files", "-v", ".env"]).starts_with("S "));
            }
            fs::rename(&folder, tmp.path().join("old")).unwrap();
            fs::create_dir(&folder).unwrap();
            assert!(settings::bundle(&home, &trip, &carry).is_err());
            settings::settle(&home, &trip.peer, &trip.id, true, None).unwrap();
            assert!(!at.join("settings").exists());
        }
    }

    #[test]
    fn a_reserved_first_folder_retries_after_staging() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let h = tmp.path();
        let at = root(h, "mov_example")?;
        let folder = at.join("work");
        fs::create_dir_all(&folder)?;
        let mut t = sample_trip(&folder);
        t.sessions.clear();
        write(&at.with_extension("json"), &sample_record(&t, &folder, false))?;
        let source = h.join("project");
        fs::create_dir(&source)?;
        fs::write(source.join("page"), "start")?;
        let cache = h.join("cache");
        let archive = h.join("pack");
        let pack = capture(&source, &cache, &Disk::default())?.pack(&source, &cache, None, &archive)?;
        let offer = Offer {
            basis: None,
            pass: 0,
            origin: None,
            seed: None,
            stays: None,
            id: t.id.clone(),
            pack,
            last: true,
            sessions: vec![],
        };
        write(&at.join("pending.json"), &(&offer.pack, "staged"))?;
        fs::write(folder.join("other"), "mine")?;
        assert!(receive_copy(&at, &offer, &archive, None).is_err());
        assert_eq!(fs::read(folder.join("other"))?, b"mine");
        fs::remove_file(folder.join("other"))?;
        receive_copy(&at, &offer, &archive, None)?;
        assert_eq!(fs::read(folder.join("page"))?, b"start");
        let stamp = home::identity(&folder)?;
        fs::write(folder.join("local"), "mine")?;
        // Stop between installing the folder and hearing back from tripStarted.
        owner(h).settle(&t.peer, &t.id, false, None)?;
        assert!(!at.join("aborted").exists());
        assert!(record(&at)?.ready);
        assert_eq!(receive_copy(&at, &offer, &archive, None)?, stamp);
        assert_eq!(fs::read(folder.join("local"))?, b"mine");
        assert!(at.join("base.json").exists());
        Ok(())
    }

    #[test]
    fn a_received_git_deletion_must_stay_deleted_through_activation() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let local = repo(tmp.path());
        let t = sample_trip(&local);
        let at = root(tmp.path(), &t.id)?;
        let work = at.join("work");
        let cache = tmp.path().join("cache");
        files::create_private_dirs(&at)?;
        let mut row = sample_record(&t, &work, false);
        let mut previous = None;
        for pass in 0..=1 {
            if pass == 1 { fs::remove_file(local.join("delete"))?; }
            let shot = capture(&local, &cache, &Disk::default())?;
            let archive = tmp.path().join(format!("out{pass}"));
            let pack = shot.pack_from(&local, &cache, previous.as_ref(), &archive, None)?;
            let offer = Offer {
                basis: None, pass, origin: None, seed: None, stays: None, id: t.id.clone(),
                pack, last: pass == 1, sessions: t.sessions.clone(),
            };
            write(&at.with_extension("json"), &row)?;
            row.identity = receive_copy(&at, &offer, &archive, None)?;
            write(&at.join(format!("pass-{pass}.json")), &offer.pack)?;
            previous = Some(shot);
        }
        write(&at.with_extension("json"), &row)?;
        assert!(!work.join("delete").exists());
        check_received(tmp.path(), &t.id, None)?;
        // A stale leaf from the first copy must fail both the final
        // pass and a later activation, even if Git would ignore it.
        fs::write(work.join("delete"), "bye")?;
        let prior = read(&at.join("first-0.json"))?;
        let final_copy = previous.unwrap();
        let copied = verify_work(&at, 1, &final_copy, &prior, &Revisions::new(), &mut Revisions::new());
        let activated = check_received(tmp.path(), &t.id, None);
        assert!(copied.is_err() && activated.is_err(), "copy {copied:?}, activation {activated:?}");
        Ok(())
    }

    #[test]
    fn interrupted_final_copy_updates_in_place_then_checks_identity() {
        for tracked in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let local = if tracked {
                repo(tmp.path())
            } else {
                let p = tmp.path().join("plain");
                fs::create_dir(&p).unwrap();
                p
            };
            let t = sample_trip(&local);
            let at = root(tmp.path(), &t.id).unwrap();
            let work = at.join("work");
            files::create_private_dirs(&at).unwrap();
            let mut row = sample_record(&t, &work, false);
            row.ready = false;
            let mut prior = None;
            let cache = tmp.path().join("cache");
            fs::write(local.join("unchanged"), "original").unwrap();
            let mut stamp = None;
            for pass in 0..3 {
                fs::write(local.join("new"), format!("edit-{pass}")).unwrap();
                if tracked {
                    git(&local, &["add", "new"]);
                    git(&local, &["commit", "-qm", "update"]);
                }
                fs::write(local.join("new"), format!("draft-{pass}")).unwrap();
                let shot = capture(&local, &cache, &Disk::default()).unwrap();
                let archive = tmp.path().join(format!("out{pass}"));
                let pack = shot.pack_from(&local, &cache, prior.as_ref(), &archive, None).unwrap();
                let offer = Offer {
                    basis: None,
                    pass,
                    origin: None,
                    seed: None,
                    stays: None,
                    id: t.id.clone(),
                    pack,
                    last: pass == 2,
                    sessions: t.sessions.clone(),
                };
                write(&at.with_extension("json"), &row).unwrap();
                let receive = || receive_copy(&at, &offer, &archive, None);
                row.identity = receive().unwrap();
                assert_eq!(receive().unwrap(), row.identity);
                let file = kuvo_os::files::file_stamp(&work.join("unchanged")).unwrap().file;
                assert_eq!(*stamp.get_or_insert(file), file);
                assert_eq!(fs::read_to_string(work.join("new")).unwrap(), format!("draft-{pass}"));
                if tracked {
                    assert_eq!(git(&work, &["show", ":new"]), format!("edit-{pass}"));
                }
                prior = Some(shot);
                if pass == 2 {
                    fs::rename(&work, at.join("old")).unwrap();
                    fs::create_dir(&work).unwrap();
                    assert!(receive().is_err());
                    assert!(settings::settle(tmp.path(), &t.peer, &t.id, false, None).is_err());
                    assert!(work.exists());
                }
            }
        }
    }
    #[test]
    fn trip_questions_only_name_the_pack_and_the_sessions() {
        let offer = Offer {
            basis: None,
            id: format!("mov_{}", "x".repeat(22)),
            seed: None,
            sessions: vec![format!("ses_{}", "x".repeat(32))],
            pass: 1,
            origin: Some(Origin::example()),
            stays: None,
            pack: pack::Built { id: "f".repeat(64), size: 4_000_000_000 },
            last: true,
        };
        let size = |value: Value| serde_json::to_vec(&value).unwrap().len();
        let query = size(json!({"tripDisk":null}));
        let selected = size(json!({"tripDisk":"/work/website"}));
        let seeded = size(json!({"disk":Disk::default(),"room":1234567890123u64,
            "seed":Seed { placement: format!("plc_{}", "x".repeat(22)), head: "a".repeat(40) }}));
        eprintln!("selected probe {selected}, seeded reply {seeded}");
        assert!(selected + seeded < 280);
        let probe = size(json!({"disk":Disk::default(),"room":1234567890123u64,"seed":null}));
        let request = size(json!({"tripPack":offer}));
        let home = size(offer.origin.as_ref().unwrap().public());
        let back = size(json!({"tripDisk":null}));
        let mut with_files = offer.clone();
        with_files.basis = Some(offer.id.clone());
        with_files.stays = Some(LeftBehind {
            left: (0..20).map(|n| format!("website/links/symlink-{n:04}")).collect(),
            left_count: 2500,
        });
        let with_files = size(json!({"tripPack":with_files}));
        eprintln!("Home row {home}, return probe {back}, offer with 2500 skipped {with_files}");
        assert!(home < 180 && back < 100 && with_files < 1150);
        let ack = size(json!({"received":offer.pack.id}));
        eprintln!("trip bytes: disk {query}/{probe}, offer {request}/{ack}");
        assert!(query + probe < 256 && request + ack < 600);
    }
}

#[cfg(test)]
mod onward_tests;
