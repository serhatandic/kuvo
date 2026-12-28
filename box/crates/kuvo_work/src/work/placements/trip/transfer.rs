//! A trip uses the placement link for both passes. The remote end chooses
//! its own directory. Only its final receipt admits a conversation there.
mod home;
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
        Unanswered::Older => io::Error::other(
            "The other computer needs a newer version of Kuvo. It updates by itself.",
        ),
        _ => unavailable(),
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Offer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin: Option<Origin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stays: Option<LeftBehind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seed: Option<Seed>,
    private: bool,
    id: String,
    sessions: Vec<String>,
    pack: pack::Built,
    last: bool,
}
#[derive(Serialize, Deserialize)]
struct Pass {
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

fn settings(folder: &Path) -> io::Result<Vec<String>> {
    if !folder.join(".git").try_exists()? {
        return Ok(source::plain_env(folder));
    }
    let git = Git::at(folder);
    let mut paths = git.protected()?;
    for args in [
        &["ls-files", "--others", "--exclude-standard", "-z"][..],
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "--no-empty-directory",
            "-z",
        ][..],
    ] {
        let list = git.run(args)?;
        paths.extend(
            utf8(&list)?
                .split_terminator('\0')
                .filter(|p| private(p))
                .map(str::to_owned),
        );
    }
    Ok(paths
        .into_iter()
        .filter(|name| {
            valid(name)
                && source::env_like(&name.to_ascii_lowercase())
                && !super::super::live::behind_link(folder, name)
                && fs::symlink_metadata(folder.join(name)).is_ok_and(|m| m.is_file())
        })
        .collect())
}

fn preview(home: &Path, folder: &Path, disks: Vec<(String, Disk, u64)>) -> io::Result<TripPreview> {
    let known = folder
        .to_str()
        .and_then(|dir| source::listed(home, dir))
        .map(|(_, v)| v);
    let name = known
        .as_ref()
        .and_then(|row| row.get("name"))
        .and_then(Value::as_str)
        .or_else(|| folder.file_name().and_then(|s| s.to_str()))
        .unwrap_or("project")
        .to_owned();
    let mut result = TripPreview {
        name,
        ..Default::default()
    };
    if known
        .as_ref()
        .and_then(|row| row.get("copyEnv"))
        .and_then(Value::as_bool)
        .is_none()
    {
        let names = settings(folder)?;
        if names.len() <= 20 && serde_json::to_vec(&names)?.len() <= 512 {
            result.env = names;
        }
    }
    let run = home.join("run/trips");
    files::create_private_dirs(&run)?;
    let temp = tempfile::Builder::new().prefix("trip-").tempdir_in(&run)?;
    if !Disk::here(temp.path())?.git {
        return Err(io::Error::other(
            "This computer needs Git to take the project along.",
        ));
    }
    let shot = capture(folder, temp.path(), &Disk::default())?;
    let mut names = BTreeSet::new();
    let mut bytes = 0u64;
    if let Some(trees) = &shot.git {
        let git = Git::scratch(folder, temp.path())?;
        for id in trees.ids() {
            names.extend(git.tree(id)?.into_keys());
        }
    } else {
        names.extend(shot.files.into_keys());
    }
    for name in &names {
        if !super::super::live::behind_link(folder, name)
            && let Ok(info) = fs::symlink_metadata(folder.join(name))
        {
            bytes = bytes.saturating_add(info.len());
        }
    }
    for (peer, disk, room) in disks {
        let why = if !disk.git {
            Some("The other computer doesn’t have Git yet. Install it there, then take the session along.".to_owned())
        } else if bytes > room {
            Some(format!(
                "The other computer has {} MB free. {} needs {} MB.",
                room >> 20,
                result.name,
                bytes.div_ceil(1 << 20)
            ))
        } else {
            disk.check(names.iter().map(String::as_str))
                .err()
                .map(|e| e.to_string())
        };
        if let Some(why) = why {
            result.refusals.insert(peer, why);
        }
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
    origin: Option<&str>,
) -> io::Result<(Disk, u64, Option<Seed>, bool)> {
    let mut query = json!({"tripDisk":folder});
    if let Some(trip) = origin {
        query["returnTo"] = trip.into();
    }
    let answer = link
        .ask(key, query, Duration::from_secs(5))
        .await
        .map_err(refused)?;
    Ok((
        serde_json::from_value(answer["disk"].clone())?,
        answer["room"].as_u64().ok_or_else(damaged)?,
        serde_json::from_value(answer["seed"].clone())?,
        answer["digests"] == true,
    ))
}

impl ProjectTrips for Placements {
    fn returning(&self, folder: &Path, peer: &str) -> bool {
        self.origin_at(folder).is_some_and(|o| o.computer == peer)
    }
    fn arrived<'a>(&'a self, id: &'a str, session: &'a str) -> Answering<'a, io::Result<()>> {
        Box::pin(async move {
            let row = record(&root(&self.home, id)?)?;
            if row.home {
                self.home_action(id, "arrive").await?;
            }
            self.show_trip(id, session, &row)?;
            Ok(())
        })
    }
    fn quiet(&self, session: &str) {
        self.quiet_landing(session);
    }
    fn home(&self, folder: &Path) -> Option<(String, Value)> {
        let o = self.origin_at(folder)?;
        Some((o.directory.clone(), o.public()))
    }
    fn deleting<'a>(&'a self, folder: &'a Path) -> Answering<'a, io::Result<Option<String>>> {
        Box::pin(self.leaving_files(folder))
    }
    fn retired<'a>(&'a self, session: &'a str) -> Answering<'a, io::Result<()>> {
        Box::pin(self.trip_retired(session))
    }

    fn inspect<'a>(
        &'a self,
        folder: &'a Path,
        peers: Vec<String>,
    ) -> Answering<'a, io::Result<TripPreview>> {
        Box::pin(async move {
            let link = link(self)?;
            let probes = peers.into_iter().map(|peer| async move {
                let key = decode_exact(&peer)?;
                if !link.reachable(&key) {
                    return None;
                }
                let (disk, room, _, _) = disk(link, key, None, None).await.ok()?;
                Some((peer, disk, room))
            });
            let disks = futures_util::future::join_all(probes)
                .await
                .into_iter()
                .flatten()
                .collect();
            let (home, folder) = (self.home.clone(), folder.to_owned());
            let origin = self.origin_at(&folder);
            let mut report = blocking(move || preview(&home, &folder, disks)).await?;
            if let Some(o) = origin {
                report.name = o.project;
                report.home = Some(o.computer);
                report.env.clear();
            }
            Ok(report)
        })
    }
    fn send<'a>(
        &'a self,
        trip: &'a ProjectTrip,
        last: bool,
    ) -> Answering<'a, io::Result<LeftBehind>> {
        Box::pin(async move {
            let link = link(self)?;
            let key = decode_exact(&trip.peer).ok_or_else(damaged)?;
            let original = self.trip_at(&trip.folder);
            let (disk, room, seed, digests) = disk(
                link,
                key,
                (!last && !trip.home).then_some(trip.folder.as_path()),
                original
                    .as_ref()
                    .filter(|_| !last && trip.home)
                    .map(|(_, o)| o.trip.as_str()),
            )
            .await?;
            let (places, t) = (self.clone(), trip.clone());
            let pass = blocking(move || places.build_pass(&t, last, &disk, seed, digests)).await?;
            if pass.pack.size > room {
                return Err(io::Error::other(
                    "There isn’t enough room on the other computer.",
                ));
            }
            let permit = self.permit(trip, key, last)?;
            let kept = record(&root(&self.home, &trip.id)?)?;
            let offer = Offer {
                origin: kept.origin,
                stays: (trip.home && last && pass.left.left_count > 0).then(|| pass.left.clone()),
                private: permit.is_some(),
                seed: pass.seed,
                id: trip.id.clone(),
                sessions: trip.sessions.clone(),
                pack: pass.pack,
                last,
            };
            let answer = link
                .ask(key, json!({"tripPack":offer}), Duration::from_secs(10 * 60))
                .await
                .map_err(refused)?;
            if answer["received"] != offer.pack.id {
                return Err(damaged());
            }
            if last {
                let at = root(&self.home, &trip.id)?;
                if let Some(answer) = trip.env
                    && !trip.home
                    && let Some(dir) = trip.folder.to_str()
                {
                    self.set_copy_env(dir, answer, false);
                }
                let mut kept = record(&at)?;
                if !kept.ready && kept.origin.as_ref().is_some_and(|o| o.trip == trip.id) {
                    let (folder, at) = (trip.folder.clone(), at.clone());
                    blocking(move || home::lifetime::reduce(&folder, &at, 1 << 30)).await?;
                }
                kept.ready = true;
                write(&at.with_extension("json"), &kept)?;
            }
            let mut left = pass.left;
            if last {
                let mut shot: Snapshot = read(&root(&self.home, &trip.id)?.join("base.json"))?;
                let names = settings(&trip.folder)?;
                if permit.is_some() {
                    for name in names {
                        shot.left.remove(&name);
                    }
                } else {
                    shot.left.extend(names);
                }
                let (names, count) =
                    shot.left_behind(&trip.folder, &root(&self.home, &trip.id)?.join("base"))?;
                left = LeftBehind {
                    left: names,
                    left_count: count,
                };
            }
            Ok(left)
        })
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
        {
            return Err(damaged());
        }
        if kept.home {
            let (_, original) = home::original(
                &self.home,
                kept.origin.as_ref().ok_or_else(damaged)?,
                &kept.sessions,
            )?;
            if original.folder != kept.folder || home::identity(&kept.folder)? != original.identity
            {
                return Err(damaged());
            }
        }
        Ok(kept.folder)
    }
}

impl Placements {
    /// Every pass uses the same arrival, independent of the bandwidth
    /// seed or a previous pass. Never treat a damaged visitor as a local
    /// project. Its omissions would become deletions at the next hop.
    fn sendable(&self, folder: &Path, cache: &Path, disk: &Disk) -> io::Result<Snapshot> {
        let mut shot = capture(folder, cache, disk)?;
        if folder.starts_with(self.home.join("run/trips")) {
            let (id, _) = self.trip_at(folder).ok_or_else(damaged)?;
            let at = root(&self.home, &id)?;
            let arrival = read(&at.join("base.json"))?;
            shot.carry(folder, cache, &arrival, &at.join("base"))?;
        }
        Ok(shot)
    }

    fn build_pass(
        &self,
        t: &ProjectTrip,
        last: bool,
        disk: &Disk,
        mut seed: Option<Seed>,
        digests: bool,
    ) -> io::Result<Pass> {
        let at = root(&self.home, &t.id)?;
        files::create_private_dirs(&at)?;
        let _guard = try_file_lock(&at.join(".transfer"))?;
        let path = at.with_extension("json");
        if path.try_exists()? {
            let row = record(&at)?;
            if !row.source
                || row.peer != t.peer
                || row.sessions != t.sessions
                || row.folder != t.folder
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
        let receipt = at.join(if last { "sent.json" } else { "sending.json" });
        if receipt.try_exists()? {
            let pass: Pass = read(&receipt)?;
            if pack::valid_id(&pass.pack.id)
                && pack::verified(&pack::pack_path(&self.home, &pass.pack.id), &pass.pack.id)
                    .unwrap_or(false)
            {
                return Ok(pass);
            }
        }
        let cache = at.join("base");
        let shot = self.sendable(&t.folder, &cache, disk)?;
        let prior = if last {
            Some(read::<Snapshot>(&at.join("first.json"))?)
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
        files::write_atomic(&pack::owner_path(&self.home, &built.id), t.peer.as_bytes())?;
        let (left, left_count) = shot.left_behind(&t.folder, &cache)?;
        let pass = Pass {
            seed,
            pack: built,
            left: LeftBehind { left, left_count },
        };
        write(
            &at.join(if last { "base.json" } else { "first.json" }),
            &shot,
        )?;
        write(&receipt, &pass)?;
        Ok(pass)
    }

    pub(in crate::work::placements) async fn trip_answer(
        &self,
        from: ComputerKey,
        ask: &Value,
    ) -> io::Result<Value> {
        if !kuvo_peers::moves::project_moves() {
            return Err(damaged());
        }
        if let Some(env) = ask.get("tripEnv") {
            return self.private_chunk(from, env);
        }
        if ask.get("tripDisk").is_some() {
            let run = self.home.join("run/trips");
            files::create_private_dirs(&run)?;
            let disk = Disk::here(&run)?;
            let room = kuvo_os::platform::available_space(&run)?.saturating_sub(64 << 20);
            let seed = ask["tripDisk"].as_str().and_then(|dir| {
                let p = self.all().into_iter().find(|p| {
                    p.from == encode(&from) && p.source == dir && p.directory.is_some()
                })?;
                Some(Seed {
                    head: p.placed?.head?,
                    placement: p.id,
                })
            });
            let mut answer = json!({"disk":disk,"room":room,"seed":seed});
            if let Some(id) = ask["returnTo"].as_str()
                && root(&self.home, id)?.join("digests").try_exists()?
            {
                answer["digests"] = true.into();
            }
            return Ok(answer);
        }
        let offer: Offer = serde_json::from_value(ask["tripPack"].clone())?;
        let at = root(&self.home, &offer.id)?;
        let peer = encode(&from);
        let origin = offer.origin.clone().ok_or_else(damaged)?;
        let view = link(self)?.reader().view();
        let returning = view.roster.here.map(|k| encode(&k)).as_ref() == Some(&origin.computer);
        let name = view
            .roster
            .member(&from)
            .map(|p| p.name.clone())
            .ok_or_else(damaged)?;
        drop(view);
        let original = if returning {
            if offer.private || offer.seed.is_some() {
                return Err(damaged());
            }
            home::placement::admit(&self.home, &offer, &peer)?;
            let (_, local) = home::original(&self.home, &origin, &offer.sessions)?;
            Some(local)
        } else {
            None
        };
        if offer.sessions.is_empty()
            || offer.sessions.len() > 21
            || offer
                .sessions
                .iter()
                .any(|id| !id.starts_with("ses_") || id.len() > 128)
        {
            return Err(damaged());
        }
        files::create_private_dirs(&at)?;
        let _guard = try_file_lock(&at.join(".transfer"))?;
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
                folder: original
                    .as_ref()
                    .map_or_else(|| at.join("work"), |r| r.folder.clone()),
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
        let receipt = at.join(if offer.last {
            "sent.json"
        } else {
            "sending.json"
        });
        if receipt.try_exists()? {
            let previous: pack::Built = read(&receipt)?;
            if previous != *built {
                return Err(damaged());
            }
        } else {
            if row.ready {
                return Err(damaged());
            }
            let mut sleep = kuvo_os::power::IdleSleepHold::default();
            sleep.update(true);
            let _awake = kuvo_os::rental::enter().map_err(|_| unavailable())?;
            pack::Budget::returning(&at)?.check(built.size)?;
            let archive = self
                .pull_into(link(self)?, from, &at, built, pack::Budget::Copy, |_, _| {})
                .await
                .map_err(|why| match why {
                    Pull::Failed(s) => io::Error::other(s),
                    _ => unavailable(),
                })?;
            if returning {
                let engine = self.engine.get().ok_or_else(unavailable)?;
                let _folder = engine.folders().enter(&row.folder).await?;
                let (home, send, peer) = (self.home.clone(), offer.clone(), row.from.clone());
                blocking(move || home::receive_return(&home, &send, &peer, &archive)).await?;
            } else {
                let (folder, last) = (at.clone(), offer.last);
                let reuse = offer
                    .seed
                    .as_ref()
                    .map(|seed| {
                        let old = self
                            .get(&seed.placement)
                            .filter(|p| p.from == peer && !offer.last)
                            .ok_or_else(damaged)?;
                        Ok::<_, io::Error>((
                            PathBuf::from(old.directory.ok_or_else(damaged)?),
                            seed.head.clone(),
                        ))
                    })
                    .transpose()?;
                let (staging, work) = blocking(move || {
                    let first = reuse
                        .as_ref()
                        .map(|(path, _)| path.clone())
                        .unwrap_or_else(|| folder.join("first"));
                    let work = folder.join(if last { "work" } else { "first" });
                    let prior = if last {
                        Some(read::<Snapshot>(&folder.join("first.json"))?)
                    } else if let Some((path, head)) = reuse {
                        Some(committed(&path, &head)?)
                    } else {
                        None
                    };
                    let staging = tempfile::Builder::new()
                        .prefix("trip-")
                        .tempdir_in(&folder)?;
                    let new = staging.path().join("project");
                    let snapshot = super::receive_with_base(
                        &archive,
                        &new,
                        prior.as_ref().map(|p| (first.as_path(), p)),
                        Some(&folder.join("original.json")),
                    )?;
                    if last {
                        let saved = folder.join("base");
                        if let Some(trees) = &snapshot.git {
                            Git::scratch(&new, &saved)?.retain(trees)?;
                        } else {
                            let copy = capture(&new, &saved, &Disk::default())?;
                            if copy.files.len() != snapshot.files.len()
                                || copy.files.iter().any(|(n, f)| {
                                    snapshot.files.get(n).is_none_or(|s| s.digest != f.digest)
                                })
                            {
                                return Err(damaged());
                            }
                        }
                    }
                    write(
                        &folder.join(if last { "base.json" } else { "first.json" }),
                        &snapshot,
                    )?;
                    Ok((staging, work))
                })
                .await?;
                let new = staging.path().join("project");
                if offer.private && offer.last {
                    self.put_private(from, &offer.id, &new).await?;
                }
                // The staged directory is never used by an agent before the
                // ready receipt. Recover a rename interrupted before that save.
                let pending = at.join("pending.json");
                if work.try_exists()? {
                    let previous: pack::Built = read(&pending)?;
                    if previous != *built {
                        return Err(damaged());
                    }
                } else {
                    write(&pending, built)?;
                    files::replace_synced(&new, &work)?;
                }
            }
            write(&receipt, built)?;
        }
        if offer.last && !row.ready {
            row.stays = offer.stays;
            row.ready = true;
            write(&path, &row)?;
        }
        Ok(json!({"received":built.id}))
    }
}
/// An overlay is served only during the final, locally authorised call.
/// The peer can select neither another directory nor an additional name.
#[derive(Clone, Default)]
pub(in crate::work::placements) struct Overlays(
    std::sync::Arc<std::sync::Mutex<BTreeMap<String, Grant>>>,
);
#[derive(Clone)]
struct Grant {
    folder: PathBuf,
    peer: ComputerKey,
    names: Vec<String>,
}
struct Permit(Overlays, String);
impl Drop for Permit {
    fn drop(&mut self) {
        if let Ok(mut available) = self.0.0.lock() {
            available.remove(&self.1);
        }
    }
}
const ENV_CHUNK: usize = 24 * 1024;
impl Placements {
    fn permit(
        &self,
        trip: &ProjectTrip,
        peer: ComputerKey,
        last: bool,
    ) -> io::Result<Option<Permit>> {
        if !last || trip.home || trip.env == Some(false) {
            return Ok(None);
        }
        let directory = trip.folder.to_str().ok_or_else(damaged)?;
        let approved = trip.env.or_else(|| {
            source::listed(&self.home, directory)
                .and_then(|(_, row)| row.get("copyEnv").and_then(Value::as_bool))
        });
        if approved != Some(true) {
            return Ok(None);
        }
        let names = settings(&trip.folder)?;
        if names.len() > 20 || serde_json::to_vec(&names)?.len() > 512 {
            return Err(io::Error::other(
                "The list of local settings files is too long. Leave them here to continue.",
            ));
        }
        self.overlays.0.lock().map_err(|_| damaged())?.insert(
            trip.id.clone(),
            Grant {
                folder: trip.folder.clone(),
                peer,
                names,
            },
        );
        Ok(Some(Permit(self.overlays.clone(), trip.id.clone())))
    }
    fn private_chunk(&self, from: ComputerKey, ask: &Value) -> io::Result<Value> {
        let id = ask["id"].as_str().ok_or_else(damaged)?;
        let grant = self
            .overlays
            .0
            .lock()
            .map_err(|_| damaged())?
            .get(id)
            .cloned()
            .filter(|g| g.peer == from)
            .ok_or_else(damaged)?;
        let Some(name) = ask["name"].as_str() else {
            return Ok(json!({"names":grant.names}));
        };
        if !grant.names.iter().any(|n| n == name) {
            return Err(damaged());
        }
        let offset = ask["at"].as_u64().ok_or_else(damaged)?;
        use base64::Engine as _;
        use io::{Read, Seek};
        let mut file = overlay(&grant.folder, name, true)?.ok_or_else(damaged)?;
        let len = file.metadata()?.len();
        if len > 1 << 20 || offset > len {
            return Err(io::Error::other(
                "A local settings file is too large to take along.",
            ));
        }
        file.seek(io::SeekFrom::Start(offset))?;
        let mut buffer = vec![0; ENV_CHUNK.min((len - offset) as usize)];
        file.read_exact(&mut buffer)?;
        Ok(json!({"chunk":base64::engine::general_purpose::STANDARD.encode(buffer),"length":len}))
    }
    async fn put_private(&self, peer: ComputerKey, id: &str, folder: &Path) -> io::Result<()> {
        use base64::Engine as _;
        let link = link(self)?;
        let answer = link
            .ask(peer, json!({"tripEnv":{"id":id}}), Duration::from_secs(30))
            .await
            .map_err(refused)?;
        let names: Vec<String> = serde_json::from_value(answer["names"].clone())?;
        if names.len() > 20 {
            return Err(damaged());
        }
        for name in names {
            if !valid(&name)
                || !source::env_like(&name.to_ascii_lowercase())
                || super::super::live::behind_link(folder, &name)
            {
                return Err(damaged());
            }
            let mut bytes = Vec::new();
            loop {
                let reply = link
                    .ask(
                        peer,
                        json!({"tripEnv":{"id":id,"name":name,"at":bytes.len()}}),
                        Duration::from_secs(30),
                    )
                    .await
                    .map_err(refused)?;
                let len = reply["length"]
                    .as_u64()
                    .filter(|n| *n <= 1 << 20)
                    .ok_or_else(damaged)?;
                let chunk = base64::engine::general_purpose::STANDARD
                    .decode(reply["chunk"].as_str().ok_or_else(damaged)?)
                    .map_err(|_| damaged())?;
                if chunk.len() > ENV_CHUNK {
                    return Err(damaged());
                }
                bytes.extend_from_slice(&chunk);
                if bytes.len() as u64 == len {
                    break;
                }
                if chunk.is_empty() || bytes.len() as u64 > len {
                    return Err(damaged());
                }
            }
            let path = folder.join(&name);
            if path.try_exists()? {
                if !fs::symlink_metadata(&path)?.is_file() || !folder.join(".git").try_exists()? {
                    return Err(damaged());
                }
                Git::at(folder).run(&["update-index", "--skip-worktree", "--", &name])?;
            }
            files::write_secret(&path, &bytes)?;
        }
        Ok(())
    }
}

/// Sweep only data we can prove was not made live. A final copy can be
/// the sole working folder after the switch, including after a downgrade.
impl Placements {
    pub(in crate::work::placements) fn sweep_trips(&self) {
        let Ok(entries) = fs::read_dir(self.home.join("run/trips")) else {
            return;
        };
        let now = now();
        for entry in entries.flatten() {
            let path = entry.path();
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
                || self
                    .home
                    .join("run/moves")
                    .join(format!("{id}.json"))
                    .exists()
            {
                continue;
            }
            let Ok(_transfer) = try_file_lock(&at.join(".transfer")) else {
                continue;
            };
            let Ok(kept) = record(&at) else { continue };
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
            if !at.join("first.json").exists() && !at.join("sending.json").exists() {
                continue;
            }
            for name in [
                "first.json",
                "first",
                "sending.json",
                "sent.json",
                "pending.json",
            ] {
                let p = at.join(name);
                if name == "first" {
                    let _ = files::remove_tree_synced(&p);
                } else {
                    let _ = files::remove_file_synced(&p);
                }
            }
            if let Ok(parts) = fs::read_dir(&at) {
                for part in parts.flatten() {
                    let path = part.path();
                    if path.extension().is_some_and(|ext| ext == "part")
                        && path
                            .file_stem()
                            .and_then(|n| n.to_str())
                            .is_some_and(pack::valid_id)
                    {
                        let _ = files::remove_file_synced(&path);
                    }
                }
            }
        }
    }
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
    fn trip_questions_only_name_the_pack_and_the_sessions() {
        let offer = Offer {
            id: format!("mov_{}", "x".repeat(22)),
            seed: None,
            sessions: vec![format!("ses_{}", "x".repeat(32))],
            private: false,
            origin: Some(Origin::example()),
            stays: None,
            pack: pack::Built {
                id: "f".repeat(64),
                size: 4_000_000_000,
            },
            last: true,
        };
        let size = |value: Value| serde_json::to_vec(&value).unwrap().len();
        let query = size(json!({"tripDisk":null}));
        let probe = size(json!({"disk":Disk::default(),"room":1234567890123u64,"seed":null}));
        let request = size(json!({"tripPack":offer}));
        let home = size(offer.origin.as_ref().unwrap().public());
        let back = size(json!({"tripDisk":null,"returnTo":offer.id}));
        let mut with_files = offer.clone();
        with_files.stays = Some(LeftBehind {
            left: (0..20)
                .map(|n| format!("website/links/symlink-{n:04}"))
                .collect(),
            left_count: 2500,
        });
        let with_files = size(json!({"tripPack":with_files}));
        eprintln!("Home row {home}, return probe {back}, offer with 2500 skipped {with_files}");
        assert!(home < 180 && back < 100 && with_files < 1150);
        let ack = size(json!({"received":offer.pack.id}));
        let private = size(json!({"tripEnv":{"id":offer.id,"name":"web/.env.local","at":1048576}}));
        let chunk = size(json!({"chunk":"x".repeat(ENV_CHUNK*4/3),"length":1048576}));
        eprintln!(
            "trip bytes: disk {query}/{probe}, offer {request}/{ack}, settings {private}/{chunk}"
        );
        assert!(query + probe < 256 && request + ack < 600 && private < 128 && chunk < 33000);
    }
}

#[cfg(test)]
mod onward_tests;
