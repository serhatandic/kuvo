//! Wire Library and Artifacts into the resident (`serve.rs`), including peer snapshots,
//! memory-read answering, bot folder watches, and passive engine event recording.

use kuvo_os::timer_fires::{self, Timer};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use kuvo_os::watch::{WatchHub, FileSet};
use sha2::{Digest, Sha256};
use kuvo_peers::{
    memory_read::{Answer, Handle as MemoryReads, Kind as ReadKind, Read},
    relay::{RelayEvent, RelayHandle},
    setup_lists::Reader,
};
use kuvo_server::Registry;
use kuvo_services::{
    artifacts::{
        ArtifactHandle, ArtifactStore, OutputPeerCopy, OutputsFuture, OutputsPeers,
        OutputsSnapshot, PeerOutputRow, PendingComputer, StoreOptions,
        folders::{BotFolders, wire_record},
        local_output_copy,
        recorder::{Recorder, RecorderOptions, SessionDetails, SessionFuture, SessionSource},
    },
    library::{
        Asked, Filter, LibraryHandle, LibraryOptions, LibraryPeers, LibraryService, PartState,
        PeerComputer, ThumbnailPlatform, filter_peer_copy, is_part, keep_part, kept_part,
        library_for_peer,
        peers::{away_hidden_message, last_seen_message, older_message, valid_peer_key},
    },
};
use kuvo_wire::{
    keys::{Host, decode_exact, encode},
    mail::Envelope,
};
use serde_json::{Map, Value, json};
use tokio::{
    sync::watch,
    task::JoinHandle,
};

const LIBRARY_FEATURE: &str = "library";
const MERGED_LIBRARY_FEATURE: &str = "line.merged-library";
const MERGED_OUTPUTS_FEATURE: &str = "line.merged-outputs";
const CHANGES_FEATURE: &str = "data.library-change-copy";
const LIBRARY_FILE: &str = "library-v1.json";
const OUTPUTS_FILE: &str = "outputs-v1.json";

pub(super) struct ResidentLibraryArtifacts {
    library: LibraryHandle,
    folders: Option<BotFolders>,
    tasks: Vec<JoinHandle<()>>,
    recorder: Recorder,
    agents: Arc<AgentsSource>,
}

impl ResidentLibraryArtifacts {
    pub(super) async fn start(
        home: &Path,
        computer_name: String,
        peers: Reader,
        relay: Option<RelayHandle>,
        reads: MemoryReads,
        engine: kuvo_engine::Engine,
        routes: &mut Registry,
    ) -> Self {
        let (artifacts_root, library_root, bots_dir, sessions_dir, run_dir) = (
            home.join("artifacts"),
            home.join("library"),
            home.join("bots"),
            home.join("agents/sessions"),
            home.join("run"),
        );
        let store = ArtifactStore::deferred(
            &artifacts_root,
            StoreOptions { bots: Some(bots_dir.clone()), ..Default::default() },
            Some(sessions_dir.clone()),
        );
        let mut tasks = Vec::new();
        let lib_res = LibraryService::open(
            &library_root,
            LibraryOptions {
                bots: bots_dir.clone(), sessions: sessions_dir,
                artifacts: Some(store.clone()), computer: Arc::new(move || computer_name.clone()),
                platform: ThumbnailPlatform::current(), clock: None,
            },
        );
        let (library_handle, handed) = match lib_res {
            Ok(service) => {
                service.backfill();
                let svc = service.clone();
                (LibraryHandle::Ready(service), Some(Arc::new(move |h| svc.handed(h)) as _))
            }
            Err(kuvo_services::library::LibraryStoreError::UnsupportedFormat(msg)) => {
                (LibraryHandle::UnsupportedFormat(msg), None)
            }
            Err(err) => {
                eprintln!("library: could not start: {err}");
                (LibraryHandle::Unavailable, None)
            }
        };
        let (recorder, folders) = wire_record(
            store.clone(), Some(bots_dir), Duration::from_secs(1),
            RecorderOptions { handed, ..Default::default() },
        );
        if let Some(folders) = &folders {
            let hub = WatchHub::default();
            folders.start(Some(&hub)).await;
        }
        let artifact_handle = ArtifactHandle::Ready(store);

        let (peer_tx, peer_rx) = watch::channel(0u64);
        if let Some(relay) = relay {
            tasks.push(tokio::spawn(sync_peer_snapshots(
                run_dir.clone(), peers.clone(), relay, artifact_handle.clone(), library_handle.clone(), peer_tx,
            )));
        }
        let adapter = Arc::new(PeerAdapter { run: run_dir.clone(), peers, reads, changes: peer_rx });
        kuvo_services::artifacts::register(routes, artifact_handle, Some(adapter.clone()));
        kuvo_services::library::register(routes, library_handle.clone(), Some(adapter));
        let agents = Arc::new(AgentsSource::new(engine));
        tasks.push(tokio::spawn(follow_agents(recorder.clone(), agents.clone())));
        Self { library: library_handle, folders, tasks, recorder, agents }
    }

    pub(super) async fn note_download(&self, session: &str, path: &str) {
        let source: Arc<dyn SessionSource> = self.agents.clone();
        self.recorder.noted(&[source], session, path, "download").await;
    }

    pub(super) async fn answer_library_read(&self, read: Read) -> Answer {
        let LibraryHandle::Ready(service) = &self.library else {
            return Answer {
                status: 503,
                value: json!({ "message": "This computer’s Library can’t be read right now. Try again in a moment." }),
            };
        };
        if !service.artifacts_ready() { return Answer { status: 503, value: json!({ "message": "This computer’s Library can’t be read right now. Try again in a moment." }) }; }
        let (status, value) = library_for_peer(service, "GET", &read.item, read.body.as_ref()).await;
        Answer { status, value }
    }

    pub(super) async fn stop(self) {
        if let Some(folders) = self.folders { folders.stop(); }
        for task in self.tasks { task.abort(); let _ = task.await; }
    }
}

struct PeerAdapter {
    run: PathBuf,
    peers: Reader,
    reads: MemoryReads,
    changes: watch::Receiver<u64>,
}

impl PeerAdapter {
    fn peer_copy_path(&self, key: &str, file: &str) -> PathBuf {
        self.run.join("peers").join(key).join(file)
    }

    fn read_peer_snapshot(&self, key: &str, file: &str) -> Option<(i64, Value)> {
        if !valid_peer_key(key) { return None; }
        let val: Value = serde_json::from_str(&fs::read_to_string(self.peer_copy_path(key, file)).ok()?).ok()?;
        Some((val.get("seen")?.as_i64()?, val))
    }

    fn next_copy_change(&self, query: Option<&str>) -> Option<Duration> {
        let view = self.peers.view();
        let now = self.peers.now();
        let mut next = view.next_standing_change(now);
        if let Some(query) = query {
            for member in view.roster.members.iter().filter(|peer| !view.advertises(&peer.key, CHANGES_FEATURE)) {
                let key = encode(&member.key);
                let seen = self.read_peer_snapshot(&key, LIBRARY_FILE).map(|(seen, _)| seen)
                    .or_else(|| kept_part(&self.run.join("library/peers"), &key, query).map(|kept| kept.seen));
                if let Some(due) = seen.map(|at| at.saturating_add(180_001)).filter(|at| *at > now) {
                    next = Some(next.map_or(due, |old| old.min(due)));
                }
            }
        }
        next.map(|at| Duration::from_millis(at.saturating_sub(now).max(1) as u64))
    }

    fn legacy_recipients(&self) -> std::collections::BTreeSet<String> {
        let view = self.peers.view();
        if !view.relay_connected { return Default::default(); }
        view.roster.members.iter().filter(|peer| view.advertises(&peer.key, LIBRARY_FEATURE)
            && !view.advertises(&peer.key, MERGED_LIBRARY_FEATURE)
            && !view.standing(peer.key, self.peers.now()).away()).map(|peer| encode(&peer.key)).collect()
    }

    fn peer_sessions_children(&self) -> HashMap<String, Vec<String>> {
        let mut parents: HashMap<String, HashSet<String>> = HashMap::new();
        let mut link = |id: &str, parent: Option<&str>, line: Option<&[String]>| {
            if let Some(p) = parent { parents.entry(p.to_owned()).or_default().insert(id.to_owned()); }
            for p in line.into_iter().flatten() { parents.entry(p.clone()).or_default().insert(id.to_owned()); }
        };
        let view = self.peers.view();
        if let Some(local) = &view.local.list {
            for (id, row) in &local.sessions {
                link(id, row.facts.parent.as_deref(), row.facts.line.as_deref());
            }
        }
        for member in &view.roster.members {
            let Ok(raw) = fs::read_to_string(self.peer_copy_path(&encode(&member.key), "lists-v1.json")) else { continue };
            let Ok(val) = serde_json::from_str::<Value>(&raw) else { continue };
            for entry in val.get("sessions").and_then(Value::as_array).into_iter().flatten() {
                let (Some(id), Some(facts)) = (entry.get("id").and_then(Value::as_str), entry.get("facts")) else { continue };
                let line: Option<Vec<String>> = facts.get("line").and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect());
                link(id, facts.get("parent").and_then(Value::as_str), line.as_deref());
            }
        }
        parents.into_iter().map(|(k, s)| (k, s.into_iter().collect())).collect()
    }
    async fn ask_selected(&self, query: &str, selected: Option<&std::collections::BTreeSet<String>>) -> Vec<Asked> {
            let (view, now, dir) = (self.peers.view(), self.peers.now(), self.peers_dir());
            let mut out = Vec::new();
            for member in &view.roster.members {
                if selected.is_some_and(|keys| !keys.contains(&encode(&member.key))) { continue; }
                let key_str = encode(&member.key);
                let computer = PeerComputer { key: key_str.clone(), name: member.name.clone(), here: false };
                if !view.advertises(&member.key, LIBRARY_FEATURE) {
                    out.push(Asked { state: PartState::Older(older_message(&member.name)), computer, part: None, seen: None });
                    continue;
                }
                if !view.relay_connected || view.standing(member.key, now).away() {
                    out.push(asked_with_kept(computer, kept_part(&dir, &key_str, query), true, away_hidden_message(&member.name)));
                    continue;
                }
                let read = Read {
                    area: Some("library".into()),
                    item: "list".into(),
                    kind: ReadKind::Record,
                    body: Some([("query".into(), Value::String(query.into()))].into_iter().collect()),
                };
                match self.reads.request(member.key, read).await {
                    Ok(ans) if ans.status == 200 && is_part(&ans.value) => {
                        keep_part(&dir, &key_str, query, ans.value.clone(), now);
                        out.push(Asked { computer, state: PartState::There, part: Some(ans.value), seen: None });
                    }
                    Ok(ans) if ans.status == 409 => {
                        let msg = ans.value.get("message").and_then(Value::as_str)
                            .map_or_else(|| older_message(&member.name), str::to_owned);
                        out.push(Asked { computer, state: PartState::Older(msg), part: None, seen: None });
                    }
                    Ok(_) => out.push(asked_with_kept(
                        computer,
                        kept_part(&dir, &key_str, query),
                        false,
                        format!("{}’s Library couldn’t be read. Try again in a moment.", member.name),
                    )),
                    Err(err) => out.push(asked_with_kept(computer, kept_part(&dir, &key_str, query), true, err.to_string())),
                }
            }
            out
    }

}

fn asked_with_kept(computer: PeerComputer, kept: Option<kuvo_services::library::peers::KeptEntry>, away: bool, fallback: String) -> Asked {
    match kept {
        Some(k) => Asked {
            state: if away { PartState::Away(last_seen_message(&computer.name)) } else { PartState::Failed(last_seen_message(&computer.name)) },
            computer,
            part: Some(k.part),
            seen: Some(k.seen),
        },
        None => Asked {
            state: if away { PartState::Away(fallback) } else { PartState::Failed(fallback) },
            computer,
            part: None,
            seen: None,
        },
    }
}

impl OutputsPeers for PeerAdapter {
    fn snapshot(&self) -> OutputsFuture<'_> {
        Box::pin(async move {
            let (view, now) = (self.peers.view(), self.peers.now());
            let local = view.roster.local();
            let children = self.peer_sessions_children();
            let (mut copies, mut have_copy) = (Vec::new(), HashSet::new());
            for member in &view.roster.members {
                let key_str = encode(&member.key);
                let Some((seen, val)) = self.read_peer_snapshot(&key_str, OUTPUTS_FILE) else { continue };
                let Ok(artifacts) = serde_json::from_value::<Vec<PeerOutputRow>>(val.get("artifacts").cloned().unwrap_or(json!([]))) else { continue };
                have_copy.insert(member.key);
                let standing = view.standing(member.key, now);
                copies.push(OutputPeerCopy {
                    computer_id: key_str,
                    computer_name: member.name.clone(),
                    away: standing.away(),
                    last_seen: standing.last_seen().or(Some(seen)),
                    artifacts,
                });
            }
            let pending = view.pending(MERGED_OUTPUTS_FEATURE, |k| have_copy.contains(k))
                .into_iter().map(|c| PendingComputer { id: c.id, name: c.name }).collect();
            Some(OutputsSnapshot { local_id: local.id, local_name: local.name, children, peers: copies, pending })
        })
    }

    fn next_change(&self) -> Option<Duration> { self.next_copy_change(None) }
    fn changes(&self) -> watch::Receiver<u64> { self.changes.clone() }
}

impl LibraryPeers for PeerAdapter {
    fn local(&self) -> PeerComputer {
        let local = self.peers.view().roster.local();
        PeerComputer { key: local.id, name: local.name, here: true }
    }

    fn peers_dir(&self) -> PathBuf { self.run.join("library/peers") }
    fn changes(&self) -> watch::Receiver<u64> { self.changes.clone() }

    fn kept_peers(&self, query: &str) -> Vec<Asked> {
        let (view, now, dir) = (self.peers.view(), self.peers.now(), self.peers_dir());
        view.roster.members.iter().filter_map(|member| {
            let key_str = encode(&member.key);
            let computer = PeerComputer { key: key_str.clone(), name: member.name.clone(), here: false };
            if !view.advertises(&member.key, LIBRARY_FEATURE) {
                return Some(Asked { state: PartState::Older(older_message(&member.name)), computer, part: None, seen: None });
            }
            let kept = kept_part(&dir, &key_str, query);
            if !view.relay_connected || view.standing(member.key, now).away() {
                return Some(asked_with_kept(computer, kept, true, away_hidden_message(&member.name)));
            }
            kept.map(|k| Asked { computer, state: PartState::There, part: Some(k.part), seen: Some(k.seen) })
        }).collect()
    }

    fn ask_peers<'a>(&'a self, query: &'a str) -> kuvo_services::library::peers::PeerFuture<'a, Vec<Asked>> {
        Box::pin(self.ask_selected(query, None))
    }
    fn next_change(&self, query: &str) -> Option<Duration> { self.next_copy_change(Some(query)) }
    fn legacy_keys(&self) -> std::collections::BTreeSet<String> { self.legacy_recipients() }
    fn ask_legacy<'a>(&'a self, query: &'a str) -> kuvo_services::library::peers::PeerFuture<'a, Vec<Asked>> {
        Box::pin(async move { self.ask_selected(query, Some(&self.legacy_recipients())).await })
    }

    fn ask_item<'a>(
        &'a self,
        computer_key: &'a str,
        method: &'a str,
        item: &'a str,
        body: Option<Map<String, Value>>,
    ) -> kuvo_services::library::peers::PeerFuture<'a, Result<(u16, Value), (u16, String)>> {
        Box::pin(async move {
            let gone = || (404, "That computer isn’t one of yours any more.".to_owned());
            let key = decode_exact::<32>(computer_key).ok_or_else(gone)?;
            let view = self.peers.view();
            let member = view.roster.member(&key).ok_or_else(gone)?;
            if !view.advertises(&key, LIBRARY_FEATURE) { return Err((409, older_message(&member.name))); }
            if method != "GET" {
                return Err((503, format!("{} isn’t answering now. Try again in a moment.", member.name)));
            }
            let read = Read { area: Some("library".into()), item: item.into(), kind: ReadKind::Record, body };
            self.reads.request(key, read).await
                .map(|a| (a.status, a.value))
                .map_err(|e| (503, e.to_string()))
        })
    }

    fn merged_snapshot<'a>(
        &'a self,
        filter: &'a Filter,
        query: &'a str,
    ) -> kuvo_services::library::peers::PeerFuture<'a, (Vec<Asked>, Vec<PendingComputer>)> {
        Box::pin(async move {
            let (view, now, dir) = (self.peers.view(), self.peers.now(), self.peers_dir());
            let (mut known, mut known_keys) = (Vec::new(), HashSet::new());
            for member in &view.roster.members {
                let key_str = encode(&member.key);
                let computer = PeerComputer { key: key_str.clone(), name: member.name.clone(), here: false };
                let copy = self.read_peer_snapshot(&key_str, LIBRARY_FILE);
                let legacy = copy.is_none().then(|| kept_part(&dir, &key_str, query)).flatten();
                let seen = copy.as_ref().map(|(s, _)| *s).or_else(|| legacy.as_ref().map(|k| k.seen));
                let aged = !view.advertises(&member.key, CHANGES_FEATURE) && seen.is_some_and(|s| now - s > 180_000);
                let away = view.standing(member.key, now).away() || (seen.is_some() && (!view.relay_connected || aged));
                if copy.is_none() && legacy.is_none() {
                    if away {
                        known_keys.insert(member.key);
                        known.push(Asked { state: PartState::Away(away_hidden_message(&member.name)), computer, part: None, seen: None });
                    } else if !view.advertises(&member.key, MERGED_LIBRARY_FEATURE) && view.advertises(&member.key, "info") {
                        known_keys.insert(member.key);
                        known.push(Asked { state: PartState::Older(older_message(&member.name)), computer, part: None, seen: None });
                    }
                    continue;
                }
                let part = match (&copy, &legacy) {
                    (Some((_, val)), _) => filter_peer_copy(val, filter, &member.name, away),
                    (None, Some(leg)) => Some(leg.part.clone()),
                    (None, None) => None,
                };
                let Some(part) = part else { continue };
                known_keys.insert(member.key);
                let (state, out_seen) = if away { (PartState::Away(last_seen_message(&member.name)), seen) } else { (PartState::There, None) };
                known.push(Asked { computer, state, part: Some(part), seen: out_seen });
            }
            let pending = view.pending(MERGED_LIBRARY_FEATURE, |k| known_keys.contains(k))
                .into_iter().map(|c| PendingComputer { id: c.id, name: c.name }).collect();
            (known, pending)
        })
    }
}

async fn sync_peer_snapshots(
    run: PathBuf,
    mut peers: Reader,
    relay: RelayHandle,
    artifacts: ArtifactHandle,
    library: LibraryHandle,
    notify: watch::Sender<u64>,
) {
    let Some(mut events) = relay.subscribe() else { return };
    let mut seq = 0u64;
    let mut art_rx = match &artifacts { ArtifactHandle::Ready(s) => Some(s.subscribe()), _ => None };
    let mut lib_rx = match &library { LibraryHandle::Ready(s) => Some(s.store().subscribe()), _ => None };
    let mut copies = Copies::new();
    // Copies on their way in parts, by computer and stream.
    let mut arriving = HashMap::<([u8; 32], &'static str), kuvo_peers::parts::Parts>::new();
    loop {
        let next = push_snapshot(&peers, &relay, &artifacts, &library, &mut copies).await;

        tokio::select! {
            res = events.recv() => match res {
                Ok(event) => match event.as_ref() {
                    RelayEvent::Mail { key, envelope, .. } => {
                        let key_str = encode(key);
                        if envelope.0.get("ask").and_then(Value::as_str) == Some("library-copy") {
                            copies.ready.insert(*key);
                            copies.sent.retain(|(recipient, _), _| recipient != key);
                        }
                        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
                        let mut updated = false;
                        for (field, file) in [("libraryCopy", LIBRARY_FILE), ("outputCopy", OUTPUTS_FILE)] {
                            if let Some(copy) = envelope.0.get(field).and_then(Value::as_object) {
                                // (A copy too large for one mail comes in parts: kept until it's whole.)
                                let whole = match copy.get("part") {
                                    Some(part) => serde_json::from_value(part.clone()).ok()
                                        .and_then(|part| arriving.entry((*key, field)).or_default().add(part))
                                        .and_then(|bytes| serde_json::from_slice::<Map<String, Value>>(&bytes).ok()),
                                    None => Some(copy.clone()),
                                };
                                let Some(mut doc) = whole else { continue };
                                doc.insert("at".into(), Value::from(now));
                                doc.insert("seen".into(), Value::from(now));
                                if let Ok(bytes) = serde_json::to_vec(&Value::Object(doc)) {
                                    let _ = kuvo_store::files::write_secret(&run.join("peers").join(&key_str).join(file), &bytes);
                                    updated = true;
                                }
                            }
                        }
                        if updated {
                            copies.ready.insert(*key);
                            seq = seq.wrapping_add(1); let _ = notify.send(seq);
                        }
                    }
                    RelayEvent::Connected(_) | RelayEvent::Disconnected(_) => {
                        copies.sent.clear(); copies.requested.clear(); copies.ready.clear();
                    },
                    RelayEvent::Gone { address, replaced: true } => {
                        if let Some(member) = peers.view().roster.at_address(*address) {
                            copies.sent.retain(|(key, _), _| *key != member.key);
                            copies.requested.remove(&member.key); copies.ready.remove(&member.key);
                        }
                    }
                    RelayEvent::Unreachable(address) | RelayEvent::Gone { address, replaced: false } => {
                        if let Some(member) = peers.view().roster.at_address(*address) {
                            copies.sent.retain(|(key, _), _| *key != member.key);
                            copies.ready.remove(&member.key);
                            // The peer view will clear the request when it learns the peer is away.
                        }
                    }
                    _ => {}
                },
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => { copies.sent.clear(); copies.requested.clear(); copies.ready.clear(); copies.stale = true; }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            },
            _ = recv_broadcast(&mut art_rx) => copies.stale = true,
            _ = recv_broadcast(&mut lib_rx) => copies.stale = true,
            _ = copies.source_watches.changed() => {
                if let LibraryHandle::Ready(service) = &library { service.clear_bot_descriptions(); }
                copies.stale = true;
                seq = seq.wrapping_add(1); let _ = notify.send(seq);
            },
            result = peers.changed() => {
                if result.is_err() { break; }
                seq = seq.wrapping_add(1); let _ = notify.send(seq);
            },
            _ = due(next) => {},
        }
    }
}

async fn recv_broadcast<T: Clone>(rx: &mut Option<tokio::sync::broadcast::Receiver<T>>) {
    match rx {
        Some(r) => if matches!(r.recv().await, Err(tokio::sync::broadcast::error::RecvError::Closed)) { *rx = None; },
        None => std::future::pending().await,
    }
}

struct SentCopy {
    digest: [u8; 32],
    at: tokio::time::Instant,
}

/// How soon after the copies were built a change builds them again: ten times as long as building
/// them took, and at least a second. A small Library goes again almost at once; tens of thousands
/// of outputs, changing all the time while agents work, are built a tenth of the time at most.
fn rebuild_spacing(took: Duration) -> Duration {
    (took * 10).max(Duration::from_secs(1))
}

/// One stream of what this computer shares (its Library, its outputs), as built after a change:
/// serialised and measured once. One too large for a mail goes in parts, as the TypeScript box
/// sends it; one too large for that isn't shared.
struct Stream {
    field: &'static str,
    /// The copy as written out: an object, without its clock. (Kept as text, not a tree of
    /// values: tens of thousands of outputs made one of hundreds of megabytes, again for each
    /// change, #5234. A stopgap: other computers are to ask for the outputs they show, #5206.)
    bytes: Vec<u8>,
    digest: [u8; 32],
    in_parts: bool,
}

impl Stream {
    /// The stream, or how large it is when it can't be shared.
    fn prepare(field: &'static str, value: &impl serde::Serialize) -> Result<Self, usize> {
        let bytes = serde_json::to_vec(value).map_err(|_| 0usize)?;
        if bytes.first() != Some(&b'{') || bytes.last() != Some(&b'}') {
            return Err(bytes.len());
        }
        let digest = Sha256::digest(&bytes).into();
        // (Measured with the widest clock a mail could carry.)
        let room = bytes.len() + ",\"at\":".len() + i64::MAX.to_string().len();
        let mut stream = Self { field, bytes, digest, in_parts: false };
        if stream.bytes.len() <= kuvo_wire::mail::MAX_PLAINTEXT
            && stream.mails(i64::MAX).is_some_and(|mails| mails[0].encode().len() <= kuvo_wire::mail::MAX_PLAINTEXT)
        {
            return Ok(stream);
        }
        stream.in_parts = true;
        if kuvo_peers::parts::fits(room) { Ok(stream) } else { Err(stream.bytes.len()) }
    }

    /// The copy with its clock `at` last, as setting it on the object would write it.
    fn stamped(&self, at: i64) -> Vec<u8> {
        let mut doc = self.bytes[..self.bytes.len() - 1].to_vec();
        if doc.len() > 1 {
            doc.push(b',');
        }
        doc.extend_from_slice(format!("\"at\":{at}}}").as_bytes());
        doc
    }

    /// Its mails, its clock `at`: the copy itself, or each of its parts.
    fn mails(&self, at: i64) -> Option<Vec<Envelope>> {
        if !self.in_parts {
            let doc = serde_json::from_slice::<Value>(&self.stamped(at)).ok()?;
            return Some(vec![Envelope(Map::from_iter([(self.field.into(), doc)]))]);
        }
        let parts = kuvo_peers::parts::split(&self.stamped(at))?;
        parts.iter().map(|part| {
            let part = json!({ "part": part });
            Some(Envelope(Map::from_iter([(self.field.into(), part), ("at".into(), json!(at))])))
        }).collect()
    }
}

struct Copies {
    sent: HashMap<([u8; 32], &'static str), SentCopy>,
    // A peer can announce agents before its Library receiver is installed. Modern
    // recipients explicitly say they are ready, so an initial copy cannot be lost.
    requested: HashSet<[u8; 32]>,
    ready: HashSet<[u8; 32]>,
    /// The streams as last built, each that can be shared, when, and how long that took; `None`
    /// until needed.
    built: Option<(Vec<Stream>, tokio::time::Instant, Duration)>,
    /// What they're built from changed since.
    stale: bool,
    /// The streams too large to share, said once each time one becomes so.
    too_large: HashSet<&'static str>,
    source_watches: FileSet,
}

impl Copies {
    fn new() -> Self {
        Self {
            sent: HashMap::new(), requested: HashSet::new(), ready: HashSet::new(),
            built: None, stale: false, too_large: HashSet::new(),
            source_watches: FileSet::new(WatchHub::default()),
        }
    }

    /// The streams built again if they're due: only after a change, and then no sooner than
    /// `rebuild_spacing` allows. When they're due again while a change waits.
    fn refresh(&mut self, artifacts: &ArtifactHandle, library: &LibraryHandle) -> Option<tokio::time::Instant> {
        let now = tokio::time::Instant::now();
        let due = self.built.as_ref().map(|(_, at, took)| *at + rebuild_spacing(*took));
        if due.is_none_or(|at| self.stale && at <= now) {
            let streams = self.build(artifacts, library);
            self.built = Some((streams, now, now.elapsed()));
            self.stale = false;
        }
        self.stale.then_some(due).flatten()
    }

    fn build(&mut self, artifacts: &ArtifactHandle, library: &LibraryHandle) -> Vec<Stream> {
        let mut prepared = Vec::new();
        if let LibraryHandle::Ready(service) = library && service.artifacts_ready() {
            let copy = service.peer_copy_json();
            let paths = copy["items"].as_array().into_iter().flatten().flat_map(|item| {
                let file = item["path"].as_str().map(PathBuf::from);
                let bot = item["bot"].as_str().map(|bot| service.bots_folder().join(bot).join("bot.json"));
                file.into_iter().chain(bot)
            }).collect();
            let roots = if cfg!(windows) { vec![service.bots_folder().to_owned()] } else { Vec::new() };
            self.source_watches.set_files_at_roots(paths, roots);
            prepared.push(("libraryCopy", Stream::prepare("libraryCopy", &copy)));
        }
        if let ArtifactHandle::Ready(store) = artifacts && store.ensure_history().is_ok() {
            #[derive(serde::Serialize)]
            struct Outputs {
                artifacts: Vec<kuvo_services::artifacts::routes::PeerOutputRow>,
            }
            let outputs = Outputs { artifacts: local_output_copy(store, None) };
            prepared.push(("outputCopy", Stream::prepare("outputCopy", &outputs)));
        }
        prepared.into_iter().filter_map(|(field, prepared)| match prepared {
            Ok(stream) => { self.too_large.remove(field); Some(stream) }
            Err(size) => {
                if self.too_large.insert(field) { eprintln!("{field} is too large to share with peers ({size} bytes)."); }
                None
            }
        }).collect()
    }
}

async fn due(at: Option<tokio::time::Instant>) {
    match at {
        Some(at) => timer_fires::sleep_until(Timer::LibraryPeerCopy, at).await,
        None => std::future::pending().await,
    }
}

/// Build a snapshot only after a real store/source change. Each stream has its own digest and
/// recipient ledger: an unrelated artifact change doesn't send Library data again. A stream too
/// large for one mail isn't shared, and isn't built again for every mail that arrives. A legacy
/// recipient expects a periodic copy for its standing; only while such a peer is connected, or
/// a change waits to be built, is there a timer at all.
async fn push_snapshot(
    peers: &Reader, relay: &RelayHandle, artifacts: &ArtifactHandle, library: &LibraryHandle,
    copies: &mut Copies,
) -> Option<tokio::time::Instant> {
    let view = peers.view();
    let recipients = view.roster.members.iter().filter(|member| member.address.is_some() && !view.away(&member.key)).collect::<Vec<_>>();
    copies.sent.retain(|(key, _), _| recipients.iter().any(|member| member.key == *key));
    copies.requested.retain(|key| recipients.iter().any(|member| member.key == *key));
    // Relay mail and the peer projection are independently scheduled. A ready
    // request may precede the new roster or Connected view; keep it until a
    // real disconnect/unreachable rather than dropping it on a stale view.
    if !view.relay_connected || recipients.is_empty() {
        copies.built = None;
        copies.stale = false;
        copies.source_watches.clear();
        return None;
    }
    for member in &recipients {
        if view.advertises(&member.key, CHANGES_FEATURE) && !copies.requested.contains(&member.key) {
            let payload = Map::from_iter([("ask".into(), json!("library-copy"))]);
            if relay.sender.mail(Host { address: member.address.expect("filtered"), key: member.key }, Envelope(payload)).await.is_ok() {
                copies.requested.insert(member.key);
            }
        }
    }
    let recipients = recipients.into_iter().filter(|member| {
        if view.advertises(&member.key, CHANGES_FEATURE) {
            copies.ready.contains(&member.key)
        } else {
            // An unknown peer may be modern; wait for its first announcement
            // instead of treating startup as an old client and mailing too early.
            view.has_announcement(&member.key) || copies.ready.contains(&member.key)
        }
    }).collect::<Vec<_>>();
    if recipients.is_empty() { return None; }
    let mut next = copies.refresh(artifacts, library);
    let Copies { built, sent, .. } = copies;
    let streams = built.as_ref().map_or(&[][..], |(streams, _, _)| streams.as_slice());
    let now = tokio::time::Instant::now();
    for member in recipients {
        let legacy = !view.advertises(&member.key, CHANGES_FEATURE);
        for stream in streams {
            let key = (member.key, stream.field);
            let previous = sent.get(&key);
            let due = previous.map(|copy| copy.at + Duration::from_secs(60));
            if previous.is_none_or(|copy| copy.digest != stream.digest) || legacy && due.is_some_and(|at| at <= now) {
                let host = Host { address: member.address.expect("filtered"), key: member.key };
                let mut told = false;
                for mail in stream.mails(peers.now()).unwrap_or_default() {
                    told = relay.sender.mail(host.clone(), mail).await.is_ok();
                    if !told { break; }
                }
                if told {
                    sent.insert(key, SentCopy { digest: stream.digest, at: now });
                }
            }
            if legacy {
                let at = sent.get(&key).map_or(now, |copy| copy.at) + Duration::from_secs(60);
                next = Some(next.map_or(at, |prior| prior.min(at)));
            }
        }
    }
    next
}

/// The coding agents' conversations (OpenCode's too), as their records keep them: the folder each
/// works in, the conversation that started it, Kuvo's metadata, and the agent it runs on.
struct AgentsSource {
    engine: kuvo_engine::Engine,
    /// Each conversation's agent, as its record last said (`agent` is asked after `session`).
    agents: std::sync::Mutex<HashMap<String, String>>,
}

impl AgentsSource {
    fn new(engine: kuvo_engine::Engine) -> Self {
        Self { engine, agents: std::sync::Mutex::default() }
    }
}

impl SessionSource for AgentsSource {
    fn name(&self) -> &'static str { "agents" }
    fn agent(&self, id: &str) -> Option<String> { self.agents.lock().unwrap().get(id).cloned() }

    fn session<'a>(&'a self, id: &'a str) -> SessionFuture<'a> {
        Box::pin(async move {
            let record = self.engine.agent_source()?.session(id).await.ok()??;
            let agent = record.get("model").and_then(|model| model.get("providerID")).and_then(Value::as_str)
                .and_then(kuvo_agents::accounts::Provider::of_model)
                .map(|provider| provider.kind.name().to_owned());
            if let Some(agent) = agent {
                self.agents.lock().unwrap().insert(id.to_owned(), agent);
            }
            Some(SessionDetails {
                parent_id: record.get("parentID").and_then(Value::as_str).map(str::to_owned),
                directory: record.get("location").and_then(|location| location.get("directory")).or_else(|| record.get("directory")).and_then(Value::as_str).map(str::to_owned),
                metadata: record.get("metadata").cloned(),
            })
        })
    }
}

/// Hears the coding agents' conversations as they go (their finished tool calls and turns), so
/// what each makes is kept with its outputs.
async fn follow_agents(recorder: Recorder, source: Arc<AgentsSource>) {
    let Some(mut events) = source.engine.agent_events() else { return };
    loop {
        match events.recv().await {
            Ok(event) => {
                let event = kuvo_services::artifacts::recorder::Event { event_type: event.kind.to_owned(), data: event.data, directory: None };
                recorder.heard(source.as_ref(), event).await;
            }
            // (A turn whose events went unheard keeps only what was heard of it.)
            Err(kuvo_engine::NotHeard::Missed) => {}
            Err(kuvo_engine::NotHeard::Closed) => break,
        }
    }
}
