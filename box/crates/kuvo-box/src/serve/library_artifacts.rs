//! Wire Library and Artifacts into the resident (`serve.rs`), including peer snapshots,
//! memory-read answering, bot folder watches, and passive engine event recording.

use kuvo_os::timer_fires::{self, Timer};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use kuvo_os::watch::{WatchHub, FileSet};
use sha2::{Digest, Sha256};
use kuvo_store::peer_copies::{self, LIBRARY, PeerCopies};
use kuvo_peers::{
    copy_delta,
    memory_read::{Answer, Handle as MemoryReads, Kind as ReadKind, Read},
    relay::{RelayEvent, RelayHandle},
    setup_lists::Reader,
};
use kuvo_server::Registry;
use kuvo_services::{
    artifacts::{
        ArtifactHandle, ArtifactStore, AskedFuture, AskedOutputs, OUTPUTS_PAGE,
        OUTPUTS_PAGES_FEATURE, OutputsAsk, OutputsPage, OutputsPeers, PeerOutputRow, PeerOutputs,
        PendingComputer, StoreOptions,
        folders::{BotFolders, wire_record},
        outputs_page, page_of_rows,
        recorder::{Recorder, RecorderOptions, SessionDetails, SessionFuture, SessionSource},
    },
    library::{
        Asked, Filter, LibraryHandle, LibraryOptions, LibraryPeers, LibraryService, PartState,
        PeerComputer, ThumbnailPlatform, filter_peer_copy, is_part, keep_part, kept_part,
        library_for_peer,
        peers::{away_hidden_message, last_seen_message, older_message, receiving_message, valid_peer_key},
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
const CHANGES_FEATURE: &str = "data.library-change-copy";
/// Where an older computer's whole copy of its outputs is kept: computers now ask each other for
/// the page they show (#5206), and one that does has its old copy removed. (Until every computer
/// answers for its own outputs.)
const OLD_OUTPUTS_FILE: &str = "outputs-v1.json";
/// How long a copy partway in is said to be still coming after its last part came.
const RECEIVING_FOR_MS: i64 = 30_000;
/// How long another computer's first Library copy is said to be coming after it was asked for.
const FIRST_COPY_FOR_MS: i64 = 120_000;
/// How long after another computer didn't answer for its outputs it's asked again.
const ASK_AGAIN_AFTER: Duration = Duration::from_secs(30);
/// How often an open view of the outputs asks again, so the computers it asked keep telling it
/// of changes (within `TOLD_FOR`).
const RENEW_EVERY: Duration = Duration::from_secs(240);
/// How long another computer's page of outputs is used again, if it said nothing changed.
const PAGE_KEPT_FOR: Duration = Duration::from_secs(60);
/// How long a computer that asked for this one's outputs is told when they change.
const TOLD_FOR: Duration = Duration::from_secs(600);
/// How often at most it's told.
const TELL_EVERY: Duration = Duration::from_secs(2);

/// What a computer knows of the others' outputs and Library copies as they come, shared by the
/// routes that show them and the task that hears the other computers.
#[derive(Default)]
struct PeerNews {
    /// Each other computer's pages as it last answered them (by what was asked): the count of
    /// its changes then, and when.
    pages: Mutex<HashMap<([u8; 32], String), (u64, tokio::time::Instant, OutputsPage)>>,
    /// How many times each other computer said its outputs changed (or was reached again).
    changed: Mutex<HashMap<[u8; 32], u64>>,
    /// The conversations each other computer answered outputs for.
    had: Mutex<HashSet<([u8; 32], String)>>,
    /// The computers that asked for this one's outputs, and when last.
    askers: Mutex<HashMap<[u8; 32], tokio::time::Instant>>,
    /// The computers whose Library copy is partway in, and when its last part came (ms).
    receiving: Mutex<HashMap<[u8; 32], i64>>,
    /// The computers asked for their first Library copy, and when (ms).
    copy_asked: Mutex<HashMap<[u8; 32], i64>>,
    /// The computers that didn't answer for their outputs, and when.
    unanswered: Mutex<HashMap<[u8; 32], tokio::time::Instant>>,
    /// The older computers whose old copy of outputs was let go here.
    cleared: Mutex<HashSet<[u8; 32]>>,
    /// How many times any computer's Library came or its reach changed: a search asks again then.
    library: std::sync::atomic::AtomicU64,
}

impl PeerNews {
    fn changed(&self, key: [u8; 32]) -> u64 { self.changed.lock().unwrap().get(&key).copied().unwrap_or(0) }

    /// `key`'s outputs changed (every computer's, without one).
    fn bump(&self, key: Option<[u8; 32]>) {
        let mut changed = self.changed.lock().unwrap();
        match key {
            Some(key) => *changed.entry(key).or_default() += 1,
            None => changed.values_mut().for_each(|count| *count += 1),
        }
        drop(changed);
        if key.is_none() { self.pages.lock().unwrap().clear(); }
        let mut unanswered = self.unanswered.lock().unwrap();
        match key {
            Some(key) => { unanswered.remove(&key); }
            None => unanswered.clear(),
        }
    }

    fn library_came(&self) { self.library.fetch_add(1, std::sync::atomic::Ordering::Relaxed); }

    /// Whether `key` didn't answer lately: it isn't asked again (each view waiting on it) until
    /// `ASK_AGAIN_AFTER`.
    fn unanswered_lately(&self, key: [u8; 32]) -> bool {
        self.unanswered.lock().unwrap().get(&key).is_some_and(|at| at.elapsed() < ASK_AGAIN_AFTER)
    }

    /// When the next computer that didn't answer is to be asked again.
    fn next_ask_again(&self) -> Option<Duration> {
        self.unanswered.lock().unwrap().values()
            .map(|at| ASK_AGAIN_AFTER.saturating_sub(at.elapsed()))
            .filter(|left| !left.is_zero())
            .min()
    }

    fn kept(&self, key: [u8; 32], asked: &str) -> Option<OutputsPage> {
        let changed = self.changed(key);
        self.pages.lock().unwrap().get(&(key, asked.to_owned()))
            .filter(|(at_change, at, _)| *at_change == changed && at.elapsed() < PAGE_KEPT_FOR)
            .map(|(_, _, page)| page.clone())
    }

    fn keep(&self, key: [u8; 32], asked: String, changed: u64, page: &OutputsPage, sessions: Option<&[String]>) {
        let mut pages = self.pages.lock().unwrap();
        if pages.len() >= 256 { pages.clear(); }
        pages.insert((key, asked), (changed, tokio::time::Instant::now(), page.clone()));
        drop(pages);
        let mut had = self.had.lock().unwrap();
        if had.len() >= 10_000 { had.clear(); }
        for session in page.artifacts.iter().flat_map(|row| &row.sessions) {
            if sessions.is_some_and(|asked| asked.contains(session)) { had.insert((key, session.clone())); }
        }
    }

    fn had(&self, key: [u8; 32], sessions: &HashSet<&str>) -> bool {
        let had = self.had.lock().unwrap();
        sessions.iter().any(|session| had.contains(&(key, (*session).to_owned())))
    }

    fn asked_by(&self, key: [u8; 32]) { self.askers.lock().unwrap().insert(key, tokio::time::Instant::now()); }

    /// Who's to be told this computer's outputs changed: those that asked lately.
    fn askers(&self) -> Vec<[u8; 32]> {
        let mut askers = self.askers.lock().unwrap();
        askers.retain(|_, at| at.elapsed() < TOLD_FOR);
        askers.keys().copied().collect()
    }

    fn receiving(&self, key: [u8; 32], now: i64) -> bool {
        self.receiving.lock().unwrap().get(&key).is_some_and(|at| now - at < RECEIVING_FOR_MS)
    }

    /// Whether `key`'s first Library copy was asked for lately (and so is still coming).
    fn first_copy_coming(&self, key: [u8; 32], now: i64) -> bool {
        self.copy_asked.lock().unwrap().get(&key).is_some_and(|at| now - at < FIRST_COPY_FOR_MS)
    }
}

fn unanswered_message(name: &str) -> String { format!("{name} didn’t answer, so its outputs aren’t included.") }
fn older_outputs_message(name: &str) -> String { format!("{name} needs a newer version of Kuvo to show its outputs here. It updates by itself, then shows them.") }
fn unreadable_outputs_message(name: &str) -> String { format!("{name}’s outputs couldn’t be read. Try again in a moment.") }

pub(super) struct ResidentLibraryArtifacts {
    library: LibraryHandle,
    folders: Option<BotFolders>,
    tasks: Vec<JoinHandle<()>>,
    recorder: Recorder,
    agents: Arc<AgentsSource>,
    pub(super) artifacts: ArtifactStore,
    news: Arc<PeerNews>,
}

impl ResidentLibraryArtifacts {
    pub(super) async fn start(
        home: &Path,
        computer_name: String,
        peers: Reader,
        relay: Option<RelayHandle>,
        reads: MemoryReads,
        forward: kuvo_work::queue::LibraryForward,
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
        let mut tasks = vec![tokio::spawn(kuvo_services::artifacts::beta_log::settle(store.clone(), home.to_owned()))];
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
                let backfill = service.clone();
                tasks.push(tokio::spawn(async move {
                    let _ = tokio::task::spawn_blocking(move || {
                        backfill.store().backfill_images();
                        backfill.backfill();
                    }).await;
                }));
                tasks.push(tokio::spawn(kuvo_services::artifacts::gone::follow(
                    store.clone(), service.store().clone(), home.to_owned(), engine.clone(),
                )));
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
            // (Off the start: each bot file not kept yet is copied and written through first, a few
            // synced writes each, and a bot's memory can be hundreds of files, all of them new
            // the first start after an update. The routes after this one waited for every one.)
            let folders = folders.clone();
            tasks.push(tokio::spawn(async move { folders.start(Some(&WatchHub::default())).await }));
        }
        let artifact_handle = ArtifactHandle::Ready(store.clone());

        let news = Arc::new(PeerNews::default());
        let (peer_tx, peer_rx) = watch::channel(0u64);
        if let Some(relay) = relay {
            tasks.push(tokio::spawn(sync_peer_snapshots(
                run_dir.clone(), peers.clone(), relay, artifact_handle.clone(), library_handle.clone(), peer_tx, news.clone(),
            )));
        }
        let adapter = Arc::new(PeerAdapter {
            run: run_dir.clone(), peers, reads, forward, changes: peer_rx, news: news.clone(), searched: Mutex::default(),
        });
        kuvo_services::artifacts::register(routes, artifact_handle.clone(), Some(adapter.clone()));
        kuvo_services::library::register(routes, library_handle.clone(), Some(adapter));
        let agents = Arc::new(AgentsSource::new(engine));
        tasks.push(tokio::spawn(follow_agents(recorder.clone(), agents.clone())));
        Self { library: library_handle, folders, tasks, recorder, agents, artifacts: store, news }
    }

    pub(super) fn library(&self) -> LibraryHandle { self.library.clone() }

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

    /// Another computer asks for a page of this computer's outputs (`outputs`/`list`): filtered
    /// and ordered here, as it shows them. It's told when they change, for a while.
    pub(super) async fn answer_outputs_read(&self, from: [u8; 32], read: Read) -> Answer {
        if read.item != "list" || read.kind != ReadKind::Record {
            return Answer { status: 404, value: json!({ "message": "No such route." }) };
        }
        let ask = read.body.map(Value::Object).and_then(|body| serde_json::from_value::<OutputsAsk>(body).ok())
            .filter(|ask| (1..=100).contains(&ask.computer.len())
                && ask.sessions.as_ref().is_none_or(|sessions| (1..=1000).contains(&sessions.len()))
                && ask.words.as_ref().is_none_or(|words| words.chars().count() <= 200)
                && (ask.sessions.is_some() || ask.words.is_some()));
        let Some(ask) = ask else {
            return Answer { status: 400, value: json!({ "message": "Say whose outputs, or what to look for." }) };
        };
        let unreadable = || Answer { status: 503, value: json!({ "message": "This computer’s outputs can’t be read right now. Try again in a moment." }) };
        let store = &self.artifacts;
        if store.ensure_history().is_err() { return unreadable(); }
        self.news.asked_by(from);
        let store = store.clone();
        if store.find_output_pictures(ask.sessions.as_deref()).await.is_err() { return unreadable() }
        match tokio::task::spawn_blocking(move || outputs_page(&store, &ask, OUTPUTS_PAGE)).await {
            Ok(Ok(page)) => Answer { status: 200, value: json!(page) },
            _ => unreadable(),
        }
    }

    pub(super) async fn stop(self) {
        if let Some(folders) = self.folders { folders.stop(); }
        for task in self.tasks { task.abort(); let _ = task.await; }
        // (Pictures not recorded yet stay where they are, and are found again by the next start.)
        self.artifacts.stop_recording_pictures().await;
    }
}

struct PeerAdapter {
    run: PathBuf,
    peers: Reader,
    reads: MemoryReads,
    forward: kuvo_work::queue::LibraryForward,
    changes: watch::Receiver<u64>,
    news: Arc<PeerNews>,
    /// The other computers' answers to the last Library search, and the count of their news then.
    searched: Mutex<Option<(u64, String, Vec<Asked>)>>,
}

impl PeerAdapter {
    fn library_copy(&self, key: &str) -> Option<(i64, Value)> {
        if !valid_peer_key(key) { return None; }
        let val = kept_library(&self.run.join("peers").join(key))?;
        Some((val.get("seen")?.as_i64()?, val))
    }

    fn old_outputs(&self, key: &str) -> Option<(i64, Value)> {
        if !valid_peer_key(key) { return None; }
        let val: Value = serde_json::from_slice(&fs::read(self.run.join("peers").join(key).join(OLD_OUTPUTS_FILE)).ok()?).ok()?;
        Some((val.get("seen")?.as_i64()?, val))
    }

    fn next_copy_change(&self, query: Option<&str>) -> Option<Duration> {
        let view = self.peers.view();
        let now = self.peers.now();
        let mut next = view.next_standing_change(now);
        // (A copy partway in that stopped coming is no longer said to be coming.)
        let receiving = self.news.receiving.lock().unwrap().values().map(|at| at.saturating_add(RECEIVING_FOR_MS)).collect::<Vec<_>>();
        let first = self.news.copy_asked.lock().unwrap().values().map(|at| at.saturating_add(FIRST_COPY_FOR_MS)).collect::<Vec<_>>();
        for due in receiving.into_iter().chain(first) {
            if due > now { next = Some(next.map_or(due, |old| old.min(due))); }
        }
        if let Some(query) = query {
            for member in view.roster.members.iter().filter(|peer| !view.advertises(&peer.key, CHANGES_FEATURE)) {
                let key = encode(&member.key);
                let seen = self.library_copy(&key).map(|(seen, _)| seen)
                    .or_else(|| kept_part(&self.run.join("library/peers"), &key, query).map(|kept| kept.seen));
                if let Some(due) = seen.map(|at| at.saturating_add(180_001)).filter(|at| *at > now) {
                    next = Some(next.map_or(due, |old| old.min(due)));
                }
            }
        }
        next.map(|at| Duration::from_millis(at.saturating_sub(now).max(1) as u64))
    }

    // COMPAT(2027-03-11): Query peers that have no replicated Library inventory. Goes when no supported peer, client or rollback release uses the earlier protocol.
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
            for row in view.peer_sessions(&member.key).into_iter().flatten() {
                link(&row.id, row.facts.parent.as_deref(), row.facts.line.as_deref());
            }
        }
        parents.into_iter().map(|(k, s)| (k, s.into_iter().collect())).collect()
    }
    /// Each selected computer's part for `query`, asked of all of them at once.
    async fn ask_selected(&self, query: &str, selected: Option<&std::collections::BTreeSet<String>>) -> Vec<Asked> {
        let (view, now, dir) = (self.peers.view(), self.peers.now(), self.peers_dir());
        let asks = view.roster.members.iter()
            .filter(|member| selected.is_none_or(|keys| keys.contains(&encode(&member.key))))
            .map(|member| {
                let key_str = encode(&member.key);
                let computer = PeerComputer { key: key_str.clone(), name: member.name.clone(), here: false };
                let ready = if !view.advertises(&member.key, LIBRARY_FEATURE) {
                    Err(Asked { state: PartState::Older(older_message(&member.name)), computer: computer.clone(), part: None, seen: None })
                } else if view.on_standby(&member.key, now) {
                    Err(on_standby(computer.clone(), kept_part(&dir, &key_str, query)))
                } else if !view.relay_connected || view.standing(member.key, now).away() {
                    Err(asked_with_kept(computer.clone(), kept_part(&dir, &key_str, query), true, away_hidden_message(&member.name)))
                } else {
                    Ok(())
                };
                let (key, name, dir) = (member.key, member.name.clone(), &dir);
                async move {
                    if let Err(asked) = ready { return asked; }
                    let read = Read {
                        area: Some("library".into()),
                        item: "list".into(),
                        kind: ReadKind::Record,
                        body: Some([("query".into(), Value::String(query.into()))].into_iter().collect()),
                    };
                    match self.reads.request(key, read).await {
                        Ok(ans) if ans.status == 200 && is_part(&ans.value) => {
                            keep_part(dir, &key_str, query, ans.value.clone(), now);
                            Asked { computer, state: PartState::There, part: Some(ans.value), seen: None }
                        }
                        Ok(ans) if ans.status == 409 => {
                            let msg = ans.value.get("message").and_then(Value::as_str)
                                .map_or_else(|| older_message(&name), str::to_owned);
                            Asked { computer, state: PartState::Older(msg), part: None, seen: None }
                        }
                        Ok(_) => asked_with_kept(
                            computer,
                            kept_part(dir, &key_str, query),
                            false,
                            format!("{name}’s Library couldn’t be read. Try again in a moment."),
                        ),
                        Err(err) => asked_with_kept(computer, kept_part(dir, &key_str, query), true, err.to_string()),
                    }
                }
            })
            .collect::<Vec<_>>();
        futures_util::future::join_all(asks).await
    }

}

fn on_standby(computer: PeerComputer, kept: Option<kuvo_services::library::peers::KeptEntry>) -> Asked {
    let name = &computer.name;
    match kept {
        Some(k) => Asked { state: PartState::Away(format!("{name} is on standby. Showing its last Library here.")),
            computer, part: Some(k.part), seen: Some(k.seen) },
        None => Asked { state: PartState::Away(format!("{name} is on standby. Its Library hasn’t arrived here.")),
            computer, part: None, seen: None },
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

impl PeerAdapter {
    /// `key`'s page for `ask`, as it answers now (or answered lately, if it said nothing changed).
    async fn ask_outputs(&self, key: [u8; 32], name: &str, ask: OutputsAsk) -> PeerOutputs {
        let asked = serde_json::to_string(&ask).unwrap_or_default();
        if let Some(page) = self.news.kept(key, &asked) { return PeerOutputs::There(page); }
        if self.news.unanswered_lately(key) { return PeerOutputs::Away(unanswered_message(name)); }
        let Ok(Value::Object(body)) = serde_json::to_value(&ask) else {
            return PeerOutputs::Failed(unreadable_outputs_message(name));
        };
        let changed = self.news.changed(key);
        let read = Read { area: Some("outputs".into()), item: "list".into(), kind: ReadKind::Record, body: Some(body) };
        match self.reads.request(key, read).await {
            Ok(answer) if answer.status == 200 => match serde_json::from_value::<OutputsPage>(answer.value) {
                Ok(page) => {
                    self.news.unanswered.lock().unwrap().remove(&key);
                    self.news.keep(key, asked, changed, &page, ask.sessions.as_deref());
                    PeerOutputs::There(page)
                }
                Err(_) => PeerOutputs::Failed(unreadable_outputs_message(name)),
            },
            Ok(answer) if answer.status == 409 => PeerOutputs::Older(
                answer.value.get("message").and_then(Value::as_str).map_or_else(|| older_outputs_message(name), str::to_owned),
            ),
            Ok(_) => PeerOutputs::Failed(unreadable_outputs_message(name)),
            Err(_) => {
                self.news.unanswered.lock().unwrap().insert(key, tokio::time::Instant::now());
                PeerOutputs::Away(unanswered_message(name))
            }
        }
    }
}

impl OutputsPeers for PeerAdapter {
    fn local(&self) -> (String, String) {
        let local = self.peers.view().roster.local();
        (local.id, local.name)
    }

    fn children(&self) -> HashMap<String, Vec<String>> { self.peer_sessions_children() }

    fn ask<'a>(&'a self, ask: &'a OutputsAsk) -> AskedFuture<'a> {
        Box::pin(async move {
            let (view, now) = (self.peers.view(), self.peers.now());
            let shown: HashSet<&str> = ask.sessions.iter().flatten().map(String::as_str).collect();
            let asks = view.roster.members.iter().map(|member| {
                let (key, id, name) = (member.key, encode(&member.key), member.name.clone());
                // (A search is every computer's to answer; a conversation's outputs, those it is
                // or was on.)
                let named = ask.sessions.is_none()
                    || view.peer_sessions(&key).into_iter().flatten().any(|row| shown.contains(row.id.as_str()))
                    || self.news.had(key, &shown);
                let asked = OutputsAsk { computer: id.clone(), ..ask.clone() };
                let outputs = if view.on_standby(&key, now) {
                    Err(PeerOutputs::Away(format!("{name} is on standby.")))
                } else if !view.relay_connected || view.standing(key, now).away() || !view.advertises(&key, "info") {
                    Err(PeerOutputs::Away(unanswered_message(&name)))
                } else if !view.advertises(&key, OUTPUTS_PAGES_FEATURE) {
                    // (An older computer still sends its whole copy: its page is made from it.)
                    Err(match self.old_outputs(&id)
                        .and_then(|(_, copy)| serde_json::from_value::<Vec<PeerOutputRow>>(copy.get("artifacts")?.clone()).ok())
                    {
                        Some(rows) => PeerOutputs::There(page_of_rows(rows, &asked, OUTPUTS_PAGE)),
                        None => PeerOutputs::Older(older_outputs_message(&name)),
                    })
                } else {
                    if self.news.cleared.lock().unwrap().insert(key) {
                        let _ = fs::remove_file(self.run.join("peers").join(&id).join(OLD_OUTPUTS_FILE));
                    }
                    Ok(asked)
                };
                async move {
                    let outputs = match outputs {
                        Ok(ask) => self.ask_outputs(key, &name, ask).await,
                        Err(outputs) => outputs,
                    };
                    (named || matches!(outputs, PeerOutputs::There(_))).then_some(AskedOutputs { id, name, outputs })
                }
            }).collect::<Vec<_>>();
            futures_util::future::join_all(asks).await.into_iter().flatten().collect()
        })
    }

    fn next_change(&self) -> Option<Duration> {
        // (An open view asks again before the computers it asked stop telling it of changes, and
        // once one that didn't answer may be asked again.)
        [self.next_copy_change(None), self.news.next_ask_again(), Some(RENEW_EVERY)].into_iter().flatten().min()
    }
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
            if view.on_standby(&member.key, now) { return Some(on_standby(computer, kept)); }
            if !view.relay_connected || view.standing(member.key, now).away() {
                return Some(asked_with_kept(computer, kept, true, away_hidden_message(&member.name)));
            }
            kept.map(|k| Asked { computer, state: PartState::There, part: Some(k.part), seen: Some(k.seen) })
        }).collect()
    }

    fn ask_peers<'a>(&'a self, query: &'a str) -> kuvo_services::library::peers::PeerFuture<'a, Vec<Asked>> {
        Box::pin(self.ask_selected(query, None))
    }
    fn search_peers<'a>(
        &'a self,
        filter: &'a Filter,
        query: &'a str,
    ) -> kuvo_services::library::peers::PeerFuture<'a, (Vec<Asked>, Vec<PendingComputer>)> {
        Box::pin(async move {
            let (known, pending) = self.merged_snapshot(filter, query).await;
            // (Those that answer are asked for their matches now; one away stays as it last told.)
            let live: std::collections::BTreeSet<String> = known.iter()
                .filter(|part| matches!(part.state, PartState::There | PartState::Receiving(_)))
                .map(|part| part.computer.key.clone()).collect();
            if live.is_empty() { return (known, pending); }
            // (Asked again only once a computer's Library or reach changed, or others are asked,
            // not for each change here or in the lists of conversations.)
            let news = self.news.library.load(std::sync::atomic::Ordering::Relaxed);
            let asking = format!("{query}\n{}", live.iter().cloned().collect::<Vec<_>>().join(","));
            let kept = self.searched.lock().unwrap().as_ref()
                .filter(|(at, asked, _)| *at == news && *asked == asking)
                .map(|(_, _, parts)| parts.clone());
            let asked = match kept {
                Some(parts) => parts,
                None => {
                    let parts = self.ask_selected(query, Some(&live)).await;
                    *self.searched.lock().unwrap() = Some((news, asking, parts.clone()));
                    parts
                }
            };
            let mut parts: Vec<Asked> = known.into_iter().filter(|part| !live.contains(&part.computer.key)).collect();
            parts.extend(asked.into_iter().filter(|part| live.contains(&part.computer.key)));
            (parts, pending)
        })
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
            if method == "POST" && item.ends_with("/hide") {
                return self.forward.hide(key, json!({"key":computer_key,"name":member.name,"kind":member.kind}), item.into(), body.map(Value::Object)).await;
            }
            if method != "GET" {
                return Err((405, "Read it with GET.".into()));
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
                let copy = self.library_copy(&key_str);
                let legacy = copy.is_none().then(|| kept_part(&dir, &key_str, query)).flatten();
                let seen = copy.as_ref().map(|(s, _)| *s).or_else(|| legacy.as_ref().map(|k| k.seen));
                let aged = !view.advertises(&member.key, CHANGES_FEATURE) && seen.is_some_and(|s| now - s > 180_000);
                let away = view.standing(member.key, now).away() || (seen.is_some() && (!view.relay_connected || aged));
                let receiving = !away && self.news.receiving(member.key, now);
                if copy.is_none() && legacy.is_none() {
                    if view.on_standby(&member.key, now) {
                        known_keys.insert(member.key);
                        known.push(on_standby(computer, None));
                    } else if away {
                        known_keys.insert(member.key);
                        known.push(Asked { state: PartState::Away(away_hidden_message(&member.name)), computer, part: None, seen: None });
                    } else if receiving || view.advertises(&member.key, MERGED_LIBRARY_FEATURE) && self.news.first_copy_coming(member.key, now) {
                        // (Its first copy isn't here yet: nothing of it is listed, and that's said.)
                        known.push(Asked { state: PartState::Receiving(receiving_message(&member.name)), computer, part: None, seen: None });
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
                let (state, out_seen) = if view.on_standby(&member.key, now) {
                    (PartState::Away(format!("{} is on standby. Showing its last Library here.", member.name)), seen)
                } else if away {
                    (PartState::Away(last_seen_message(&member.name)), seen)
                } else if receiving {
                    (PartState::Receiving(receiving_message(&member.name)), None)
                } else {
                    (PartState::There, None)
                };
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
    news: Arc<PeerNews>,
) {
    let Some(mut events) = relay.subscribe() else { return };
    let mut seq = 0u64;
    let mut art_rx = match &artifacts { ArtifactHandle::Ready(s) => Some(s.subscribe()), _ => None };
    let mut lib_rx = match &library { LibraryHandle::Ready(s) => Some(s.store().subscribe()), _ => None };
    let mut copies = Copies::new(&run);
    // Copies on their way in parts, by computer and stream.
    let mut arriving = HashMap::<([u8; 32], &'static str), kuvo_peers::parts::Parts>::new();
    let mut telling = Telling::default();
    loop {
        let next = push_snapshot(&peers, &relay, &library, &mut copies, &news).await;
        let next = [next, telling.tell(&peers, &relay, &news).await].into_iter().flatten().min();

        tokio::select! {
            res = events.recv() => match res {
                Ok(event) => match event.as_ref() {
                    RelayEvent::Mail { key, envelope, .. } => {
                        let key_str = encode(key);
                        let request = envelope.0.get("ask").and_then(Value::as_str) == Some("library-copy");
                        if request || envelope.0.get("libraryReady") == Some(&Value::Bool(true)) {
                            copies.ready.insert(*key);
                            let stream = (*key, "libraryCopy");
                            let deltas = envelope.0.get("libraryDeltas") == Some(&Value::Bool(true));
                            if deltas { copies.deltas.insert(*key); } else { copies.deltas.remove(key); }
                            if request { copies.sent.remove(&stream); }
                            let digest = envelope.0.get("libraryDigest").and_then(Value::as_str).and_then(decode_exact);
                            if let Some(digest) = digest {
                                // A simultaneous readiness reply can describe the
                                // same old base after we already sent its delta.
                                copies.sent.entry(stream).or_insert_with(|| SentCopy { digest, at: tokio::time::Instant::now() });
                            }
                            // Our first request also tells a delta peer we're ready.
                            // If we already asked, it may have missed that mail during
                            // startup. Answer again without asking for a second copy.
                            // Older peers infer readiness from the copy unless they sent a digest.
                            let reply = if deltas { copies.requested.contains(key) } else { digest.is_some() };
                            if request && reply
                                && let Some(host) = peers.view().roster.member(key).and_then(|m| m.host())
                            {
                                let _ = relay.sender.mail(host, copies.ready_mail(key, false)).await;
                            }
                        }
                        let now = kuvo_store::now_ms();
                        let mut updated = false;
                        // (Another computer's outputs aren't copied here: it's asked for the page
                        // shown, and says when they change. Only an older one still sends its
                        // whole copy, kept as before until every computer answers for its own.)
                        if envelope.0.contains_key("outputsChanged") {
                            news.bump(Some(*key));
                            updated = true;
                        }
                        let older = !peers.view().advertises(key, OUTPUTS_PAGES_FEATURE);
                        let streams = ["libraryCopy", "outputCopy"];
                        for field in streams.into_iter().filter(|field| *field == "libraryCopy" || older) {
                            let Some(copy) = envelope.0.get(field).and_then(Value::as_object) else { continue };
                            let library = field == "libraryCopy";
                            // (A copy too large for one mail comes in parts: kept until it's whole,
                            // and meanwhile a Library is said to be coming.)
                            let whole = match copy.get("part") {
                                Some(part) => {
                                    let part = serde_json::from_value(part.clone()).ok();
                                    let whole = part.and_then(|part| arriving.entry((*key, field)).or_default().add(part));
                                    if whole.is_none() && library {
                                        let before = news.receiving.lock().unwrap().insert(*key, now);
                                        // (Said anew when an earlier copy stopped coming.)
                                        if before.is_none_or(|at| now - at >= RECEIVING_FOR_MS) { updated = true; }
                                    }
                                    whole.and_then(|bytes| serde_json::from_slice::<Map<String, Value>>(&bytes).ok())
                                }
                                None => Some(copy.clone()),
                            };
                            if let Some(mut doc) = whole {
                                let folder = run.join("peers").join(&key_str);
                                if library && let Some(delta) = doc.shift_remove("delta") {
                                    let Some(at) = doc.get("at").and_then(Value::as_i64) else { continue };
                                    let base = saved_library(&folder);
                                    if base.as_ref().is_some_and(|copy| copy["at"].as_i64() >= Some(at)) {
                                        continue;
                                    }
                                    let base = base.map(library_bytes);
                                    let held = base.as_deref().map(copy_delta::digest);
                                    // Crossing requests can send the same change with a later
                                    // clock. The result is already here. Never request a full
                                    // replacement just because the original base is gone.
                                    if held.as_ref().is_some_and(|digest| delta["result"] == *digest) {
                                        continue;
                                    }
                                    let different = held.as_ref().is_some_and(|digest| delta["base"] != *digest);
                                    let updated = base.and_then(|base| copy_delta::apply(&base, delta))
                                        .and_then(|bytes| serde_json::from_slice::<Map<String, Value>>(&bytes).ok());
                                    let Some(mut updated) = updated else {
                                        // Name the exact saved copy after a gap. If even a
                                        // matching base failed, ask for a full replacement.
                                        copies.kept.remove(key);
                                        if let Some(host) = peers.view().roster.member(key).and_then(|m| m.host()) {
                                            let mut ask = copies.ready_mail(key, true);
                                            if !different { ask.0.remove("libraryDigest"); }
                                            let _ = relay.sender.mail(host, ask).await;
                                        }
                                        continue;
                                    };
                                    updated.insert("at".into(), json!(at));
                                    doc = updated;
                                }
                                if !(if library { keep_library(&folder, &mut doc, now) } else { keep_outputs(&folder.join(OLD_OUTPUTS_FILE), &mut doc, now) }) {
                                    if library {
                                        updated |= news.receiving.lock().unwrap().remove(key).is_some();
                                    }
                                    continue;
                                }
                                if library {
                                    copies.remember(*key, folder, doc);
                                    news.receiving.lock().unwrap().remove(key);
                                    news.library_came();
                                } else {
                                    news.bump(Some(*key));
                                }
                                updated = true;
                            }
                        }
                        if updated {
                            // Modern senders announce readiness explicitly.
                            // A copy arriving first says nothing about our own stream.
                            if !peers.view().advertises(key, copy_delta::FEATURE) {
                                copies.ready.insert(*key);
                            }
                            seq = seq.wrapping_add(1); let _ = notify.send(seq);
                        }
                    }
                    RelayEvent::Connected(_) | RelayEvent::Disconnected(_) => {
                        copies.sent.clear(); copies.requested.clear(); copies.ready.clear();
                        news.bump(None);
                        news.library_came();
                    },
                    RelayEvent::Gone { address, replaced: true, .. } => {
                        if let Some(member) = peers.view().roster.at_address(*address) {
                            news.bump(Some(member.key));
                            news.library_came();
                            copies.sent.retain(|(key, _), _| *key != member.key);
                            copies.requested.remove(&member.key); copies.ready.remove(&member.key);
                        }
                    }
                    RelayEvent::Unreachable { address, .. } | RelayEvent::Gone { address, replaced: false, .. } => {
                        if let Some(member) = peers.view().roster.at_address(*address) {
                            news.bump(Some(member.key));
                            news.library_came();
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
            _ = recv_broadcast(&mut art_rx) => { copies.stale = true; telling.changed = true; },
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

/// One stream of what this computer shares (its Library), as built after a change: serialised
/// and measured once. One too large for a mail goes in parts, as the TypeScript box sends it;
/// one too large for that isn't shared. (Its outputs aren't copied: other computers ask for the
/// page they show, #5206.)
struct Stream {
    field: &'static str,
    /// The copy as written out: an object, without its clock. (Kept as text, not a tree of values,
    /// #5234.)
    bytes: Arc<[u8]>,
    digest: [u8; 32],
    in_parts: bool,
}

impl Stream {
    /// The stream, or how large it is when it can't be shared.
    fn prepare(field: &'static str, value: &Value) -> Result<Self, usize> {
        // Hash and delta the same JSON peer mail delivers. In particular,
        // whole-second item times travel as integers, without a trailing .0.
        let bytes = kuvo_wire::json::ordinary(value).into_bytes();
        if bytes.first() != Some(&b'{') || bytes.last() != Some(&b'}') {
            return Err(bytes.len());
        }
        let digest = Sha256::digest(&bytes).into();
        // (Measured with the widest clock a mail could carry.)
        let room = bytes.len() + ",\"at\":".len() + i64::MAX.to_string().len();
        let mut stream = Self { field, bytes: bytes.into(), digest, in_parts: false };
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

fn kept_library(folder: &Path) -> Option<Value> {
    peer_copies::read(folder, LIBRARY)
}

fn saved_library(folder: &Path) -> Option<Map<String, Value>> {
    let Some(Value::Object(doc)) = kept_library(folder) else { return None };
    doc.get("items")?.as_array()?;
    doc.get("at")?.as_i64()?;
    Some(doc)
}

fn library_bytes(mut doc: Map<String, Value>) -> Vec<u8> {
    doc.shift_remove("at");
    doc.shift_remove("seen");
    kuvo_wire::json::ordinary(&Value::Object(doc)).into_bytes()
}

// Enqueuing a change doesn't mean it reached the other computer. Keep
// its latest base even through a long absence, plus a short shared history
// for connections cut while changes were in flight.
type Base = ([u8; 32], Arc<[u8]>);

#[derive(Default)]
struct Bases {
    latest: HashMap<[u8; 32], Base>,
    recent: VecDeque<Base>,
}

impl Bases {
    fn find(&self, peer: &[u8; 32], digest: [u8; 32]) -> Option<&[u8]> {
        self.latest.get(peer).into_iter().chain(&self.recent)
            .find(|(hash, _)| *hash == digest).map(|(_, bytes)| bytes.as_ref())
    }

    fn remember(&mut self, peer: [u8; 32], stream: &Stream) {
        if self.latest.get(&peer).is_some_and(|(hash, _)| *hash == stream.digest) { return; }
        if let Some(old) = self.latest.insert(peer, (stream.digest, stream.bytes.clone())) {
            self.recent.retain(|(hash, _)| *hash != old.0);
            self.recent.push_front(old);
            while self.recent.len() > 4 || self.recent.iter().map(|(_, b)| b.len()).sum::<usize>() > kuvo_peers::parts::SHORT_BYTES {
                self.recent.pop_back();
            }
        }
    }
}

struct Copies {
    run: PathBuf,
    deltas: HashSet<[u8; 32]>,
    bases: Bases,
    sent: HashMap<([u8; 32], &'static str), SentCopy>,
    /// Digests of complete saved publications.
    kept: HashMap<[u8; 32], (PathBuf, String)>,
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
    fn remember(&mut self, key: [u8; 32], folder: PathBuf, doc: Map<String, Value>) {
        let digest = Sha256::digest(library_bytes(doc));
        self.kept.insert(key, (folder, encode(&digest)));
    }

    fn ready_mail(&mut self, key: &[u8; 32], request: bool) -> Envelope {
        let mut payload = if request {
            Map::from_iter([("ask".into(), json!("library-copy"))])
        } else {
            Map::from_iter([("libraryReady".into(), json!(true))])
        };
        payload.insert("libraryDeltas".into(), json!(true));
        if !self.kept.contains_key(key) {
            let folder = self.run.join("peers").join(encode(key));
            if let Some(doc) = saved_library(&folder) { self.remember(*key, folder, doc); }
        }
        // A remove and rejoin may occur between snapshots of the roster.
        // Never acknowledge the old copy after it was removed.
        if let Some((folder, digest)) = self.kept.get(key)
            && PeerCopies::kept(folder).is_some_and(|copies| matches!(copies.field(LIBRARY, "at"), Ok(Some(_))))
        {
            payload.insert("libraryDigest".into(), json!(digest));
        }
        Envelope(payload)
    }

    fn new(run: &Path) -> Self {
        Self {
            run: run.to_owned(), deltas: HashSet::new(), bases: Bases::default(),
            sent: HashMap::new(), kept: HashMap::new(), requested: HashSet::new(), ready: HashSet::new(),
            built: None, stale: false, too_large: HashSet::new(),
            source_watches: FileSet::new(WatchHub::default()),
        }
    }

    /// The streams built again if they're due: only after a change, and then no sooner than
    /// `rebuild_spacing` allows. When they're due again while a change waits.
    fn refresh(&mut self, library: &LibraryHandle) -> Option<tokio::time::Instant> {
        let now = tokio::time::Instant::now();
        let due = self.built.as_ref().map(|(_, at, took)| *at + rebuild_spacing(*took));
        if due.is_none_or(|at| self.stale && at <= now) {
            let streams = self.build(library);
            self.built = Some((streams, now, now.elapsed()));
            self.stale = false;
        }
        self.stale.then_some(due).flatten()
    }

    fn build(&mut self, library: &LibraryHandle) -> Vec<Stream> {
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
        prepared.into_iter().filter_map(|(field, prepared)| match prepared {
            Ok(stream) => { self.too_large.remove(field); Some(stream) }
            Err(size) => {
                if self.too_large.insert(field) { eprintln!("{field} is too large to share with peers ({size} bytes)."); }
                None
            }
        }).collect()
    }
}

/// Telling the computers that asked for this computer's outputs lately that they changed (the
/// mail says only that; each asks again for what it shows), at most every `TELL_EVERY`.
#[derive(Default)]
struct Telling {
    changed: bool,
    last: Option<tokio::time::Instant>,
}

impl Telling {
    /// Told if it's due; else when it will be.
    async fn tell(&mut self, peers: &Reader, relay: &RelayHandle, news: &PeerNews) -> Option<tokio::time::Instant> {
        if !self.changed { return None; }
        let now = tokio::time::Instant::now();
        if let Some(due) = self.last.map(|at| at + TELL_EVERY).filter(|due| *due > now) { return Some(due); }
        self.changed = false;
        let askers = news.askers();
        if askers.is_empty() { return None; }
        self.last = Some(now);
        let view = peers.view();
        for key in askers {
            let Some(address) = view.roster.member(&key).and_then(|member| member.address) else { continue };
            let mail = Envelope(Map::from_iter([("outputsChanged".into(), json!(true))]));
            let _ = relay.sender.mail(Host { address, key }, mail).await;
        }
        None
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
    peers: &Reader, relay: &RelayHandle, library: &LibraryHandle, copies: &mut Copies, news: &PeerNews,
) -> Option<tokio::time::Instant> {
    let view = peers.view();
    let recipients = view.roster.members.iter().filter(|member| member.address.is_some() && !view.away(&member.key)).collect::<Vec<_>>();
    copies.kept.retain(|key, _| view.roster.member(key).is_some());
    copies.deltas.retain(|key| view.roster.member(key).is_some());
    copies.bases.latest.retain(|key, _| copies.deltas.contains(key));
    if copies.deltas.is_empty() { copies.bases.recent.clear(); }
    // The relay events invalidate sent and ready together. An older
    // projection of reach must not discard just the digest.
    copies.sent.retain(|(key, _), _| view.roster.member(key).is_some());
    // The view can still say away after the peer's request arrived.
    // Only forget a live exchange once the relay also cleared readiness.
    copies.requested.retain(|key| view.roster.member(key).is_some_and(|member| {
        member.address.is_some() && (copies.ready.contains(key) || !view.away(key))
    }));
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
        // A Library request can precede the computer's feature announcement.
        // Start the exchange once, whichever arrives first.
        let delta_peer = copies.ready.contains(&member.key) && copies.deltas.contains(&member.key);
        if !copies.requested.contains(&member.key) && (delta_peer || view.advertises(&member.key, CHANGES_FEATURE)) {
            let host = Host {
                address: member.address.expect("filtered"),
                key: member.key,
            };
            if relay
                .sender
                .mail(host, copies.ready_mail(&member.key, true))
                .await
                .is_ok()
            {
                copies.requested.insert(member.key);
                // (Until it comes, its first copy is said to be coming, for a while.)
                news.copy_asked.lock().unwrap().insert(member.key, peers.now());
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
    let mut next = copies.refresh(library);
    let Copies { built, sent, bases, deltas, .. } = copies;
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
                let at = peers.now();
                let patch = previous.filter(|_| deltas.contains(&member.key))
                    .and_then(|copy| bases.find(&member.key, copy.digest))
                    .and_then(|bytes| copy_delta::between(bytes, &stream.bytes));
                let mails = match patch {
                    Some(delta) => vec![Envelope(Map::from_iter([(stream.field.into(), json!({"at":at,"delta":delta}))]))],
                    None => stream.mails(at).unwrap_or_default(),
                };
                for mail in mails {
                    told = relay.sender.mail(host.clone(), mail).await.is_ok();
                    if !told { break; }
                }
                if told {
                    sent.insert(key, SentCopy { digest: stream.digest, at: now });
                }
            }
            if deltas.contains(&member.key) && sent.get(&key).is_some_and(|copy| copy.digest == stream.digest) {
                bases.remember(member.key, stream);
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

fn keep_library(folder: &Path, doc: &mut Map<String, Value>, now: i64) -> bool {
    let kept = PeerCopies::open(folder).and_then(|mut copies| {
        let before = |field| copies.field(LIBRARY, field).ok().flatten().and_then(|at| at.as_i64());
        let newer = received(before("at"), before("seen"), doc, now);
        if newer { copies.keep(LIBRARY, &Value::Object(doc.clone()), None)?; }
        Ok(newer)
    });
    kept.unwrap_or_else(|error| { eprintln!("Keeping another computer's Library: {error}"); false })
}

fn keep_outputs(path: &Path, doc: &mut Map<String, Value>, now: i64) -> bool {
    let prior = fs::read(path).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()).unwrap_or_default();
    received(prior["at"].as_i64(), prior["seen"].as_i64(), doc, now)
        && serde_json::to_vec(doc).ok().is_some_and(|bytes| kuvo_store::files::write_secret(path, &bytes).is_ok())
}

/// Whether `doc` is newer than the copy kept. Keep the sender's clock separate from our receipt
/// time, including across restarts.
fn received(before: Option<i64>, seen: Option<i64>, doc: &mut Map<String, Value>, now: i64) -> bool {
    let Some(at) = doc.get("at").and_then(Value::as_i64) else { return false };
    // Old Rust copies stamped both clocks with receipt time; that clock
    // cannot establish the ordering of another computer's mail.
    if before != seen && before.is_some_and(|before| at <= before) { return false; }
    // Keep a distinguishable receipt stamp even when both clocks agree to
    // the millisecond (the previous format used identical stamps).
    doc.insert("seen".into(), Value::from(if now == at { now.saturating_add(1) } else { now }));
    true
}

#[cfg(test)]
mod copy_tests {
    use super::*;

    #[test]
    fn recent_library_bases_are_shared_bounded_and_leave_offline_readers_alone() {
        let mut bases = Bases::default();
        let stream = |n| Stream::prepare("libraryCopy", &json!({"items":[n]})).unwrap();
        let (lab, spare) = ([1; 32], [2; 32]);
        bases.remember(lab, &stream(0));
        for n in 0..7 { bases.remember(spare, &stream(n)); }
        assert!(bases.find(&lab, stream(0).digest).is_some());
        assert!(bases.find(&spare, stream(1).digest).is_none());
        assert_eq!(bases.find(&spare, stream(3).digest).unwrap(), stream(3).bytes.as_ref());
        assert_eq!(bases.recent.len(), 4);
    }

    #[tokio::test]
    async fn a_rejoined_peer_is_asked_for_its_removed_library() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("peer");
        let mut copies = Copies::new(home.path());
        let key = [1; 32];
        let mut doc = Map::from_iter([("at".into(), json!(10)), ("items".into(), json!([]))]);
        assert!(keep_library(&path, &mut doc, 20));
        copies.remember(key, path.clone(), doc);
        assert!(copies.ready_mail(&key, true).0.contains_key("libraryDigest"));
        std::fs::remove_dir_all(path).unwrap();
        for request in [true, false] {
            assert!(!copies.ready_mail(&key, request).0.contains_key("libraryDigest"));
        }
    }

    /// What 0.7.2 kept of a computer that's off.
    #[test]
    fn a_library_kept_by_an_earlier_kuvo_is_there_after_the_update() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("run/peers/key");
        let kept = json!({"at": 20, "seen": 30, "items": [{"id": "it"}]});
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("library-v1.json"), kept.to_string()).unwrap();
        assert_eq!(kept_library(&folder), Some(kept.clone()));
        kuvo_store::replaced::remove(home.path()).unwrap();
        assert!(!folder.join("library-v1.json").exists());
        assert_eq!(kept_library(&folder), Some(kept));
    }

    #[test]
    fn older_copy_cannot_replace_newer_copy() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("peer");
        let copy = |at| Map::from_iter([("at".into(), json!(at))]);
        assert!(keep_library(&path, &mut copy(20), 100));
        assert!(!keep_library(&path, &mut copy(19), 101));
        assert!(!keep_library(&path, &mut copy(20), 102));
        assert_eq!(kept_library(&path).unwrap(), json!({"at":20,"seen":100}));
        assert!(keep_library(&path, &mut copy(21), 103));
        assert!(keep_library(&path, &mut copy(104), 104));
        assert!(!keep_library(&path, &mut copy(103), 105));
        let outputs = home.path().join("outputs.json");
        std::fs::write(&outputs, br#"{"at":999,"seen":999}"#).unwrap();
        assert!(keep_outputs(&outputs, &mut copy(105), 1000));
        assert!(!keep_outputs(&outputs, &mut copy(104), 1001));
    }
}

#[cfg(test)]
#[path = "library_sync_tests.rs"]
mod library_sync_tests;
