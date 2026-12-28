//! The sandbox offers settled words to one personal computer. Every other computer
//! learns where to ask from that computer's ordinary directory announcement.

use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use kuvo_engine::{ComputerKey, Engine, SearchFound, search_copy};
use kuvo_os::{
    threads::off_runtime,
    timer_fires::{self, Timer},
};
use kuvo_peers::{
    lists,
    manage::RENTAL_GUEST_FEATURE,
    memory_read::{Answer, Kind, Read, SEARCH_COPY, Standing},
    setup_lists::{ResidentPeers, View},
};
use kuvo_store::files::{FileStamp, file_stamp};
use kuvo_wire::keys::{decode_exact, encode};
use serde_json::Value;
use tokio::{sync::Notify, time::Instant};

use super::{
    SetupSearch,
    copy::{self, Plan, Reply, Send},
};

pub(super) struct Copies {
    folder: PathBuf,
    /// Serialize deletion with the last packet or query that can have the file open.
    disk: Mutex<BTreeMap<ComputerKey, FileStamp>>,
    changed: Notify,
}

impl Copies {
    pub(super) fn new(home: &Path) -> Self {
        Self { folder: home.join("search-index"), disk: Mutex::default(), changed: Notify::new() }
    }

    fn file(&self, key: &ComputerKey) -> PathBuf {
        self.folder.join(format!("sandbox-{}.sqlite", encode(key)))
    }

    fn files(&self) -> io::Result<Vec<ComputerKey>> {
        let files = match std::fs::read_dir(&self.folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            result => result?,
        };
        let mut keys = Vec::new();
        for file in files {
            let name = file?.file_name();
            if let Some(key) = name
                .to_str()
                .and_then(|name| name.strip_prefix("sandbox-")?.strip_suffix(".sqlite"))
                .and_then(decode_exact::<32>)
            {
                keys.push(key);
            }
        }
        Ok(keys)
    }
}

/// A peer can be unreachable for any length of time without losing its place.
/// Only a confirmed handover, removal or end of rental retires the old file.
fn retired(view: &View, key: &ComputerKey, since: i64) -> bool {
    if view.roster.member(key).is_none() || view.rental_ended(key) {
        return true;
    }
    let Some(holder) = view.search_holder().filter(|h| Some(*h) != view.roster.here) else { return false };
    view.announcement(&encode(&holder))
        .filter(|entry| entry.supports(SEARCH_COPY))
        .and_then(|entry| entry.search_copies.get(&encode(key)))
        .is_some_and(|next| *next > since)
}

fn latest(view: &View, owner: &ComputerKey) -> Option<(i64, ComputerKey)> {
    let id = encode(owner);
    let here = view.roster.here?;
    let local = view.search_copies.get(&id).map(|at| (*at, here));
    view.roster
        .members
        .iter()
        .filter_map(|peer| {
            let entry = view.announcement(&encode(&peer.key))?;
            if entry.supports(RENTAL_GUEST_FEATURE) || !entry.supports("account.plans") || !entry.supports(SEARCH_COPY)
            {
                return None;
            }
            Some((*entry.search_copies.get(&id)?, peer.key))
        })
        .chain(local)
        .max()
}

#[derive(Default)]
pub(super) struct Publication {
    holder: Option<ComputerKey>,
    sent: Option<Plan>,
    dirty: bool,
    retry: Option<Instant>,
    delay: Duration,
}

impl Publication {
    pub(super) fn indexed(&mut self) {
        // The next attempt takes a fresh catalog. New rows cannot make it happen sooner.
        self.dirty = true;
    }

    pub(super) fn due(&mut self, holder: Option<ComputerKey>) -> Option<ComputerKey> {
        if self.holder != holder {
            *self = Self { holder, dirty: true, ..Self::default() };
        }
        holder.filter(|_| self.dirty && self.retry.is_none_or(|at| at <= Instant::now()))
    }

    pub(super) fn finished(&mut self, sent: Option<Plan>) {
        self.dirty = sent.is_none();
        self.sent = sent;
        if self.dirty {
            self.delay = (self.delay * 2).clamp(Duration::from_secs(15), Duration::from_secs(3600));
            self.retry = Some(Instant::now() + self.delay);
        } else {
            self.delay = Duration::ZERO;
            self.retry = None;
        }
    }
}

impl SetupSearch {
    pub(crate) async fn follow(self: Arc<Self>, engine: Engine, peers: Arc<ResidentPeers>, rental: bool) {
        if rental {
            self.publish(engine).await;
        } else {
            self.keep(peers).await;
        }
    }

    /// On startup and after a receipt look at the files. At other times changes
    /// of the setup need only a check of the few keys in memory.
    async fn keep(self: Arc<Self>, peers: Arc<ResidentPeers>) {
        let mut watch = self.peers.watch();
        let mut known = BTreeMap::new();
        let mut scan = true;
        loop {
            if scan || known.iter().any(|(key, since)| retired(&watch.view(), key, *since)) {
                let service = self.clone();
                let result = off_runtime(true, move || service.reconcile()).await;
                match result {
                    Ok(Ok(files)) => {
                        known = files;
                        peers
                            .search_copies(
                                known
                                    .iter()
                                    .filter(|(_, since)| **since > 0)
                                    .map(|(key, since)| (encode(key), *since))
                                    .collect(),
                            )
                            .await;
                        scan = false;
                    }
                    _ => {
                        timer_fires::sleep(Timer::SearchWords, Duration::from_secs(30)).await;
                        scan = true;
                        continue;
                    }
                }
            }
            tokio::select! {
                () = self.copies.changed.notified() => scan = true,
                change = watch.changed() => if change.is_err() { return },
            }
        }
    }

    fn reconcile(&self) -> io::Result<BTreeMap<ComputerKey, i64>> {
        let mut verified = self.copies.disk.lock().unwrap();
        let mut files = BTreeMap::new();
        for key in self.copies.files()? {
            let path = self.copies.file(&key);
            let view = self.peers.view();
            let since = if view.roster.member(&key).is_some() && !view.rental_ended(&key) {
                copy::with(&path, |db| copy::receipt(db))?.since
            } else {
                0
            };
            if retired(&view, &key, since) {
                verified.remove(&key);
                kuvo_store::sqlite::remove_derived(&path)?;
                let _ = std::fs::remove_file(path.with_extension("sqlite.lock"));
            } else {
                files.insert(key, since);
            }
        }
        Ok(files)
    }

    fn destination(&self) -> Option<ComputerKey> {
        let view = self.peers.view();
        let holder = view.search_holder()?;
        (view.confirmed_announcement(&encode(&holder)).is_some()
            && self.reads.standing(holder, SEARCH_COPY) == Standing::Ready)
            .then_some(holder)
    }

    /// Compare the local index with the current session list when a holder becomes available.
    /// No timer while current or offline. A failed transfer restarts with a digest.
    async fn publish(&self, engine: Engine) {
        let mut indexed = engine.indexed_rounds();
        let mut watch = self.peers.watch();
        let mut publication = Publication::default();
        loop {
            if let Some(key) = publication.due(self.destination()) {
                let sent = self.sync(&engine, key, publication.sent.take()).await.ok();
                publication.finished(sent);
            }
            tokio::select! {
                changed = indexed.changed() => {
                    if changed.is_err() { return; }
                    publication.indexed();
                }
                changed = watch.changed() => if changed.is_err() { return },
                () = timer_fires::sleep_until(Timer::SearchWords, publication.retry.unwrap_or_else(Instant::now)),
                    if publication.retry.is_some() => {},
            }
        }
    }

    async fn exchange(&self, key: ComputerKey, packet: String) -> io::Result<Reply> {
        if self.destination() != Some(key) {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let read = Read {
            area: Some("search".into()),
            item: "copy".into(),
            kind: Kind::SearchCopy,
            body: Some([("batch".into(), Value::String(packet))].into_iter().collect()),
        };
        let answer = self.reads.request(key, read).await.map_err(io::Error::other)?;
        if answer.status != 200 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        off_runtime(true, move || copy::unpack(&answer.value)).await?
    }

    async fn sync(&self, engine: &Engine, key: ComputerKey, previous: Option<Plan>) -> io::Result<Plan> {
        let catalog = engine.search_catalog().await?;
        let mut plan = if let Some(mut previous) = previous {
            previous.refresh(catalog);
            previous
        } else {
            let mut plan = Plan::new(catalog);
            let reply = self.exchange(key, copy::pack(&plan.check())?).await?;
            if let Some(ask) = plan.resume(reply)? {
                let reply = self.exchange(key, copy::pack(&ask)?).await?;
                if plan.resume(reply)?.is_some() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
            }
            plan
        };
        loop {
            let source = engine.clone();
            let (updated, packet) = off_runtime(true, move || {
                let packet = plan
                    .next(|id, at, base| source.indexed_text(id, at, base))?
                    .as_ref()
                    .map(copy::pack)
                    .transpose()?;
                io::Result::Ok((plan, packet))
            })
            .await??;
            plan = updated;
            let Some(packet) = packet else { return Ok(plan) };
            let answer = self.exchange(key, packet).await?;
            if !plan.accepts(&answer) {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
    }

    /// The authenticated sender is always the source. No path or owner key is accepted
    /// from the packet. Recheck eligibility under the same lock as retirement.
    pub(super) async fn accept(self: Arc<Self>, from: ComputerKey, read: Read) -> Answer {
        let result = off_runtime(true, move || {
            let packet = read.body.and_then(|mut body| body.remove("batch")).ok_or(io::ErrorKind::InvalidInput)?;
            let message: Send = copy::unpack(&packet)?;
            let mut verified = self.copies.disk.lock().unwrap();
            let view = self.peers.view();
            if view.roster.here.is_none()
                || view.search_holder() != view.roster.here
                || view.roster.member(&from).is_none()
                || !view.wakes_by_itself(&from)
                || !view.advertises(&from, SEARCH_COPY)
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let path = self.copies.file(&from);
            let first = !path.is_file();
            let (reply, since) = copy::with(&path, |db| {
                let saved = copy::receipt(db)?.since;
                let since = match latest(&view, &from) {
                    Some((at, key)) if Some(key) != view.roster.here => self.peers.now().max(at.saturating_add(1)),
                    _ if saved > 0 => saved,
                    _ => self.peers.now(),
                };
                Ok((copy::accept(db, message, since)?, since))
            })?;
            verified.remove(&from);
            if first
                || (matches!(reply, Reply::At { complete: true, .. })
                    && view.search_copies.get(&encode(&from)) != Some(&since))
            {
                self.copies.changed.notify_one();
            }
            copy::pack(&reply)
        })
        .await;
        match result {
            Ok(Ok(packet)) => Answer { status: 200, value: Value::String(packet) },
            _ => Answer { status: 409, value: Value::Null },
        }
    }

    pub(super) fn rental(&self, key: &ComputerKey) -> bool {
        let view = self.peers.view();
        view.wakes_by_itself(key)
            && view.advertises(key, SEARCH_COPY)
            && view
                .search_holder()
                .is_none_or(|holder| Some(holder) == view.roster.here || view.advertises(&holder, SEARCH_COPY))
    }

    pub(super) async fn saved(&self, owner: ComputerKey, words: String, limit: usize) -> Option<SearchFound> {
        let copies = self.copies.clone();
        let peers = self.peers.clone();
        off_runtime(false, move || {
            let mut verified = copies.disk.lock().unwrap();
            let view = peers.view();
            let file = copies.file(&owner);
            if !file.is_file() || !view.wakes_by_itself(&owner) || view.roster.member(&owner).is_none() {
                return None;
            }
            let stamp = file_stamp(&file).ok()??;
            let inspect = verified.get(&owner) != Some(&stamp);
            let result = copy::with(&file, |db| {
                if inspect && !copy::damaged(db)?.is_empty() {
                    return Ok(None);
                }
                let headers = search_copy::headers(db)?;
                let mut found = search_copy::find(db, &headers, &words, limit)?;
                let known: BTreeMap<_, _> = headers.iter().map(|h| (h.id.as_str(), h.updated)).collect();
                found.incomplete |= !copy::complete(db)?
                    || view.peer_sessions(&owner).into_iter().flatten().any(|row| {
                        matches!(row.facts.kind, lists::Kind::Chat | lists::Kind::Project | lists::Kind::Bot)
                            && known
                                .get(row.id.as_str())
                                .is_none_or(|updated| row.facts.updated.as_f64().unwrap_or_default() > *updated as f64)
                    });
                Ok(Some(found))
            })
            .ok()??;
            if inspect {
                verified.insert(owner, stamp);
            }
            Some(result)
        })
        .await
        .ok()
        .flatten()
    }

    pub(super) async fn standby(&self, owner: ComputerKey, words: String, limit: usize) -> SearchFound {
        let view = self.peers.view();
        let holder = latest(&view, &owner).map(|(_, key)| key).or_else(|| view.search_holder());
        let mut missing = None;
        let saved = match holder {
            Some(key) if Some(key) == view.roster.here => self.saved(owner, words, limit).await,
            Some(key) => {
                let found = if self.reads.standing(key, SEARCH_COPY) == Standing::Ready {
                    self.remote(key, words, limit, true, Some(owner)).await
                } else {
                    None
                };
                if found.is_none() {
                    missing = view.roster.member(&key).map(|peer| peer.name.clone());
                }
                found
            }
            None => None,
        };
        let mut found = saved.unwrap_or_else(|| SearchFound { incomplete: true, ..Default::default() });
        if found.incomplete {
            found.incomplete = false;
            let name = view.roster.member(&owner).map_or("Sandbox", |peer| &peer.name);
            let asleep = view.rental_asleep(&owner);
            found.note = Some(match (asleep, missing) {
                (true, None) => format!("{name} is asleep. Some conversations may be missing."),
                (true, Some(on)) => format!("{name} is asleep. Search couldn’t check its conversations on {on}."),
                (false, Some(on)) => format!("Search couldn’t check {name}’s conversations on {on}."),
                (false, None) => format!("Search couldn’t check all of {name}’s conversations."),
            });
        }
        found
    }
}
