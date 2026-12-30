//! Publishing this computer's lists to the others, and taking theirs.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Weak;

pub const ACTIVITY_REVISIONS: &str = "line.activity-revisions";
pub(super) const ARCHIVE_REVISION: &str = "line.archive-revision";
pub(super) const AGENTS_REVISION: &str = "line.agents-revision";
/// Reads what changed in a computer's announcement (`agentsDelta`), and has the minute's mail say
/// which one it should have.
pub(super) const AGENTS_DELTA: &str = "line.agents-delta";
/// The longest change that goes in one mail with others.
pub(super) const ALONG: usize = 8_192;
const ANNOUNCEMENT_REFRESH: Millis = 10 * 60_000;
/// What changes here goes to the others this long after the first of it: a turn that begins or ends
/// changes its session, its bot and what's at work one after another.
const GATHERS: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(super) struct Received {
    pub(super) refresh: Option<ComputerKey>,
    /// This peer's bot names changed, potentially changing our at-work announcements.
    pub(super) bot_names_changed: bool,
    pub(super) bell_changed: bool,
    pub(super) ask: bool,
    /// Asks for all of the announcement, having one of this revision (0: none said).
    pub(super) full_directory: Option<Millis>,
    pub(super) missing: Vec<Missing>,
    pub(super) reply: Option<(Host, Envelope)>,
    pub(super) list_reply: Option<(Host, Envelope)>,
    pub(super) list_ack: Option<(ComputerKey, Millis)>,
    pub(super) list_has: Option<(ComputerKey, delta::Has)>,
}

/// A copy another computer asks for: which, and the digest of the one it has, where it says.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Missing {
    pub(super) field: &'static str,
    pub(super) has: Option<String>,
}

pub(super) enum Refresh {
    None,
    Heartbeat,
    Ack,
    Moves,
    All,
    Peer { key: ComputerKey, ask: bool, full_directory: Option<Millis>, missing: Vec<Missing> },
    /// Connect: tell this peer alone, and ask for its agents.
    Reach { key: ComputerKey },
}

/// Coalesce latest state independently of delivery intents. A burst of local
/// changes needs only one projection, but an explicit peer refresh or Connect
/// must not be discarded just because the writer is busy sending a copy.
#[derive(Default)]
pub(super) struct RefreshBatch {
    pub(super) disconnected: bool,
    pub(super) plain: bool,
    pub(super) heartbeat: bool,
    pub(super) moves: bool,
    pub(super) all: bool,
    pub(super) peers: BTreeMap<ComputerKey, bool>,
    pub(super) reach: BTreeSet<ComputerKey>,
    full_directories: BTreeMap<ComputerKey, Millis>,
    missing: BTreeMap<(ComputerKey, &'static str), Option<String>>,
}

impl RefreshBatch {
    pub(super) fn merge(&mut self, refresh: Refresh) {
        match refresh {
            Refresh::None => self.plain = true,
            Refresh::Heartbeat => {
                self.plain = true;
                self.heartbeat = true;
            }
            Refresh::Ack => {},
            Refresh::Moves => self.moves = true,
            Refresh::All => self.all = true,
            Refresh::Peer { key, ask, full_directory, missing } => {
                self.missing.extend(missing.into_iter().map(|missing| ((key, missing.field), missing.has)));
                if let Some(has) = full_directory { self.full_directories.insert(key, has); }
                self.peers.entry(key).and_modify(|before| *before |= ask).or_insert(ask);
            }
            Refresh::Reach { key } => { self.reach.insert(key); }
        }
    }

    pub(super) fn forced(&self, key: &ComputerKey) -> bool {
        self.all || self.peers.contains_key(key) || self.reach.contains(key)
    }

    /// Whether lists on their way to `key` go again: at once over a new connection, while one that
    /// only asks may have asked before they came.
    pub(super) fn repeats(&self, key: &ComputerKey) -> delta::Repeat {
        if self.all || self.disconnected || self.reach.contains(key) {
            delta::Repeat::AtOnce
        } else if self.peers.contains_key(key) {
            delta::Repeat::Asked
        } else {
            delta::Repeat::No
        }
    }

    /// Whether it's only what changed here, which nobody asked for.
    fn can_wait(&self) -> bool {
        self.plain && !self.disconnected && !self.heartbeat && !self.moves && !self.all
            && self.peers.is_empty() && self.reach.is_empty()
    }

    pub(super) fn repeat_moves(&self) -> bool {
        self.all || !self.reach.is_empty() || !self.peers.is_empty()
    }
}

pub(super) struct PendingPublication {
    pub(super) view: View,
    pub(super) now: Millis,
    pub(super) refresh: RefreshBatch,
}

struct ToldAnnouncement {
    digest: [u8; 32],
    at: Millis,
    /// When it was last held against what's so, sent or not.
    looked: Millis,
    /// As it went, without its `at`, and whether it said what's here.
    bytes: Vec<u8>,
    ready: bool,
    /// The release it named.
    release: Release,
    sessions: Arc<BTreeSet<String>>,
}

impl ToldAnnouncement {
    /// What was told before a restart, to who was told it.
    fn kept(word: &word::Word) -> BTreeMap<ComputerKey, Self> {
        let Ok(state) = serde_json::from_slice::<Value>(&word.bytes) else { return BTreeMap::new() };
        let (sessions, release) = (sessions_in(&state), release_in(&state));
        word.to.iter().filter_map(|(key, at)| Some((kuvo_wire::keys::decode_exact(key)?, Self {
            // (Nothing is so yet.)
            digest: [0; 32], looked: 0,
            at: *at, bytes: word.bytes.clone(), ready: true, sessions: sessions.clone(), release: release.clone(),
        }))).collect()
    }
}

fn sessions_in(state: &Value) -> Arc<BTreeSet<String>> {
    Arc::new(state["list"].as_array().into_iter().flatten()
        .filter_map(|agent| agent["session"].as_str().map(str::to_owned)).collect())
}

/// What an announcement says of the release running: each part it names.
type Release = [Option<String>; 3];

fn release_in(state: &Value) -> Release {
    ["kuvo", "version", "installedSha256"].map(|part| state["computer"][part].as_str().map(str::to_owned))
}

pub(super) struct Publisher {
    pub(super) pending: Arc<Mutex<Option<PendingPublication>>>,
    pub(super) ready: watch::Sender<u64>,
    pub(super) task: JoinHandle<()>,
    acknowledgements: Arc<Mutex<BTreeMap<ComputerKey, Millis>>>,
    compared: Arc<Mutex<BTreeMap<ComputerKey, delta::Has>>>,
    held: Arc<AtomicBool>,
}

/// Until something is to be published. `since` keeps when the first of it came, also when this is
/// dropped half way.
async fn due(changes: &mut watch::Receiver<u64>, pending: &Mutex<Option<PendingPublication>>, since: &mut Option<tokio::time::Instant>) -> Result<(), watch::error::RecvError> {
    loop {
        match *since {
            None => changes.changed().await?,
            Some(at) => tokio::select! {
                changed = changes.changed() => changed?,
                () = timer_fires::sleep_until(Timer::PeerListsGathered, at + GATHERS) => {
                    *since = None;
                    return Ok(());
                }
            },
        }
        if !pending.lock().unwrap().as_ref().is_some_and(|pending| pending.refresh.can_wait()) {
            *since = None;
            return Ok(());
        }
        since.get_or_insert_with(tokio::time::Instant::now);
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Publisher {
    pub(super) fn start(relay: relay::Sender, run: PathBuf, sent_agents: watch::Sender<AgentMail>, clock: Clock, held: bool, revisions: Arc<Mutex<Heartbeat>>) -> Self {
        let held = Arc::new(AtomicBool::new(held));
        let holding = held.clone();
        let pending = Arc::new(Mutex::new(None::<PendingPublication>));
        let (ready, mut changes) = watch::channel(0u64);
        let inbox = pending.clone();
        let acknowledgements = Arc::new(Mutex::new(BTreeMap::<ComputerKey, Millis>::new()));
        let acks = acknowledgements.clone();
        let compared = Arc::new(Mutex::new(BTreeMap::<ComputerKey, delta::Has>::new()));
        let answers = compared.clone();
        let task = tokio::spawn(async move {
            let mut previous = Sent::default();
            let mut deltas = BTreeMap::<ComputerKey, delta::SendState>::new();
            let mut digests = HashMap::new();
            let mut word = word::Word::read(&run.join(word::FILE));
            let mut announcements = ToldAnnouncement::kept(&word);
            let mut moves = crate::moves::Announcer::default();
            let mut latest = None::<View>;
            let mut next = None;
            // When lists go again to who asked for them while they were on their way.
            let mut again = None::<tokio::time::Instant>;
            let mut since = None;
            loop {
                tokio::select! {
                    changed = due(&mut changes, &inbox, &mut since) => {
                        if changed.is_err() { break; }
                        if holding.load(Ordering::Acquire) { continue; }
                        let request = inbox.lock().unwrap().take();
                        let Some(PendingPublication { view, now, refresh }) = request else { continue; };
                        if !view.relay_connected || view.roster.members.is_empty() {
                            next = None;
                            previous.older = OlderLists::default();
                        } else {
                            let new_recipients = refresh.disconnected || latest.as_ref().is_none_or(|before| !before.relay_connected
                                || before.roster.members.iter().map(|peer| (peer.key, peer.address))
                                    .ne(view.roster.members.iter().map(|peer| (peer.key, peer.address))));
                            if new_recipients {
                                previous.older = OlderLists::default();
                            }
                            let repeat = new_recipients || refresh.repeat_moves();
                            if repeat {
                                for peer in &view.roster.members {
                                    let key = &peer.key;
                                    let legacy = !view.advertises(key, crate::moves::MOVE_DELTAS);
                                    if refresh.missing.contains_key(&(*key, "moving"))
                                        || legacy && (refresh.disconnected || refresh.all || refresh.reach.contains(key)
                                            || refresh.peers.get(key) == Some(&true))
                                    {
                                        moves.forget(key);
                                    }
                                }
                            }
                            let announce = repeat || refresh.moves || refresh.heartbeat && moves.active();
                            let before = !repeat && announce;
                            if before {
                                next = moves.announce(&run, &view, &relay, now).await;
                            }
                            let received = std::mem::take(&mut *acks.lock().unwrap());
                            let mut acknowledged = received.into_iter().filter_map(|(key, at)| {
                                let state = deltas.get_mut(&key)?;
                                state.acknowledge(at).then_some(key)
                            }).collect::<Vec<_>>();
                            let compared = std::mem::take(&mut *answers.lock().unwrap());
                            for (key, has) in compared {
                                let long = view.announced.get(&encode(&key)).is_some_and(|known| known.supports(parts::LONG_FEATURE));
                                if let Some(state) = deltas.get_mut(&key)
                                    && let Some(host) = view.roster.member(&key).and_then(|peer| peer.host())
                                    && state.answer(&relay, &host, &has, now, long).await
                                {
                                    acknowledged.push(key);
                                }
                            }
                            deltas.retain(|key, _| view.roster.member(key).is_some());
                            if !repeat && !refresh.plain && !refresh.moves && !refresh.all
                                && refresh.peers.is_empty() && refresh.reach.is_empty()
                            {
                                if let Some(lists) = view.local_lists.as_ref().filter(|lists| view.local.knows_its_own() && lists.bots.is_some()) {
                                    for key in acknowledged {
                                        if view.away(&key) { continue; }
                                        let Some(known) = view.announced.get(&encode(&key))
                                            .filter(|known| known.supports(delta::FEATURE) && known.supports(lists::BOT_FEATURE))
                                        else { continue };
                                        if let Some(host) = view.roster.member(&key).and_then(|peer| peer.host())
                                            && let Some(state) = deltas.get_mut(&key)
                                        {
                                            let current = lists_for(known, lists, &mut previous.older);
                                            state.publish(&relay, &host, current, now, delta::Repeat::No, known, None).await;
                                        }
                                    }
                                }
                                latest = Some(view);
                                continue;
                            }
                            publish_round(
                                &relay,
                                view.clone(),
                                now,
                                refresh,
                                &mut previous,
                                &mut announcements,
                                (&mut word, &run.join(word::FILE)),
                                &mut deltas,
                                &moves,
                                &sent_agents,
                                &mut digests,
                                &revisions,
                            ).await;
                            if again.is_none() && deltas.values().any(delta::SendState::asked_again) {
                                again = Some(tokio::time::Instant::now() + Duration::from_millis(delta::ON_THE_WAY as u64));
                            }
                            if announce && !before {
                                // A fresh/asked peer must hear the agent announcement first.
                                next = moves.announce(&run, &view, &relay, now).await;
                            }
                        }
                        latest = Some(view);
                    }
                    _ = async { match again {
                        Some(at) => timer_fires::sleep_until(Timer::PeerListsAgain, at).await,
                        None => std::future::pending().await,
                    } } => {
                        again = None;
                        if let Some(view) = latest.as_ref().filter(|view| view.relay_connected && view.local.knows_its_own())
                            && let Some(lists) = &view.local_lists
                        {
                            for (key, state) in deltas.iter_mut().filter(|(_, state)| state.asked_again()) {
                                if let Some(known) = view.announced.get(&encode(key)).filter(|_| !view.away(key))
                                    && let Some(host) = view.roster.member(key).and_then(|peer| peer.host())
                                {
                                    state.publish(&relay, &host, lists_for(known, lists, &mut previous.older), clock(), delta::Repeat::AtOnce, known, None).await;
                                }
                            }
                        }
                    }
                    _ = async { match next {
                        Some(at) => timer_fires::sleep_until(Timer::PeerMoveAnnounce, at).await,
                        None => std::future::pending().await,
                    } } => {
                        if let Some(view) = latest.as_ref() {
                            next = moves.announce(&run, view, &relay, clock()).await;
                        } else { next = None; }
                    }
                }
            }
        });
        Self { pending, ready, task, acknowledgements, compared, held }
    }

    pub(super) fn compared(&self, key: ComputerKey, has: delta::Has) {
        self.compared.lock().unwrap().insert(key, has);
    }

    pub(super) fn release(&mut self) {
        self.held.store(false, Ordering::Release);
        self.ready.send_modify(|revision| *revision = revision.wrapping_add(1));
    }

    pub(super) fn acknowledge(&self, key: ComputerKey, at: Millis) {
        // A missing base must win over any coalesced acknowledgement.
        self.acknowledgements.lock().unwrap().entry(key).and_modify(|before| {
            if *before != 0 { *before = if at == 0 { 0 } else { (*before).max(at) }; }
        }).or_insert(at);
    }

    pub(super) fn request(&mut self, view: View, now: Millis, refresh: Refresh) {
        let mut pending = self.pending.lock().unwrap();
        if let Some(request) = pending.as_mut() {
            request.refresh.disconnected |= !view.relay_connected;
            request.view = view;
            request.now = now;
            request.refresh.merge(refresh);
            request.refresh.peers.retain(|key, _| request.view.roster.member(key).is_some());
            request.refresh.reach.retain(|key| request.view.roster.member(key).is_some());
        } else {
            let mut batch = RefreshBatch { disconnected: !view.relay_connected, ..RefreshBatch::default() };
            batch.merge(refresh);
            *pending = Some(PendingPublication { view, now, refresh: batch });
        }
        drop(pending);
        self.ready.send_modify(|revision| *revision = revision.wrapping_add(1));
    }
}

// ACKs can release a queued edit outside a publication round. Both paths
// must compare the same projection against the recipient's baseline.
pub(super) fn lists_for(known: &Announcement, lists: &Arc<Lists>, older: &mut OlderLists) -> Arc<Lists> {
    let (primary, accounts, asked) = (known.supports("bots.primary"), known.supports(lists::accounts::FEATURE), known.supports(lists::asked::FEATURE));
    let long = known.supports(parts::LONG_FEATURE);
    // The same immutable list can come back on a receipt or retry. A weak
    // reference keeps its address unique without keeping the source alive.
    if older.source.as_ptr() != Arc::as_ptr(lists) {
        older.source = Arc::downgrade(lists);
        older.versions.clear();
        if lists.sessions.len() <= SURELY_SHORT {
            older.short = Default::default();
        }
    }
    if primary && accounts && asked && (long || lists.sessions.len() <= SURELY_SHORT) {
        return lists.clone();
    }
    older.versions.entry((primary, accounts, asked, long)).or_insert_with(|| {
        let mut copy = lists.as_ref().clone();
        if !accounts {
            copy.accounts = None;
        }
        if !asked {
            copy.asked = None;
        }
        if !primary {
            copy.agent_signed_in = None;
            for row in copy.sessions.iter_mut().filter(|row| row.has_run.is_some() || row.agent.is_some()) {
                let row = Arc::make_mut(row);
                row.has_run = None;
                row.agent = None;
            }
        }
        if !long {
            older.short[primary as usize].shorten(&mut copy, &lists.sessions, parts::SHORT_BYTES);
        }
        Arc::new(copy)
    }).clone()
}

/// Lists of no more sessions than this always reach a computer without `parts::LONG_FEATURE`.
const SURELY_SHORT: usize = 2_000;

#[cfg(test)]
thread_local! {
    static MEASURED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn size(value: &impl Serialize) -> usize {
    #[cfg(test)]
    MEASURED.set(MEASURED.get() + 1);
    serde_json::to_vec(value).expect("lists serialize").len()
}

/// One projection per reader shape for the latest publication. Only primary
/// bot support affects the serialized size of a session.
#[derive(Default)]
pub(super) struct OlderLists {
    source: Weak<Lists>,
    versions: BTreeMap<(bool, bool, bool, bool), Arc<Lists>>,
    short: [ShortList; 2],
}

#[derive(Default)]
struct ShortList {
    sizes: Vec<(Weak<lists::Session>, usize)>,
    whole: bool,
}

impl ShortList {
    /// The newest sessions that fit alongside everything else in `most` bytes.
    fn shorten(&mut self, lists: &mut Lists, source: &[Arc<lists::Session>], most: usize) {
        if lists.sessions.len() <= SURELY_SHORT {
            return;
        }
        let all = std::mem::take(&mut lists.sessions);
        // The revision and the names around the rows go with them.
        let mut left = most.saturating_sub(size(lists) + 1_000);
        // Match the shared source, even when the recipient needs fields removed.
        // Insertion, removal or reordering simply misses at the shifted slots.
        self.sizes.resize_with(all.len(), Default::default);
        let mut bytes = |index: usize| {
            let slot = &mut self.sizes[index];
            if slot.0.as_ptr() != Arc::as_ptr(&source[index]) {
                *slot = (Arc::downgrade(&source[index]), size(all[index].as_ref()) + 1);
            }
            slot.1
        };
        // If everything still fits there is no need to sort the list at all.
        if self.whole && (0..all.len()).try_fold(left, |space, i| space.checked_sub(bytes(i))).is_some() {
            lists.sessions = all;
            return;
        }
        let mut newest: Vec<_> = all.iter().enumerate().collect();
        newest.sort_by_key(|(_, row)| std::cmp::Reverse(row.facts.updated.as_f64().unwrap_or(0.) as i64));
        let mut kept = BTreeSet::new();
        for (index, _) in newest {
            let Some(rest) = left.checked_sub(bytes(index)) else { break };
            left = rest;
            kept.insert(index);
        }
        self.whole = kept.len() == all.len();
        lists.sessions = kept.into_iter().map(|index| Arc::clone(&all[index])).collect();
    }
}

fn say_usage(fields: &mut Value, heartbeat: &Mutex<Heartbeat>) {
    if let Some(usage) = heartbeat.lock().unwrap().usage {
        fields["usageAt"] = json!(usage);
    }
}

async fn publish_round(
    relay: &relay::Sender,
    view: View,
    now: Millis,
    refresh: RefreshBatch,
    previous: &mut Sent,
    announcements: &mut BTreeMap<ComputerKey, ToldAnnouncement>,
    (word, word_file): (&mut word::Word, &Path),
    deltas: &mut BTreeMap<ComputerKey, delta::SendState>,
    moves: &crate::moves::Announcer,
    sent_agents: &watch::Sender<AgentMail>,
    digests: &mut HashMap<String, String>,
    heartbeat: &Mutex<Heartbeat>,
) {
    // The saved list is useful here, but must not replace a peer's last complete copy.
    let ready = view.local.knows_its_own();
    let lists = view.local_lists.as_ref().filter(|_| ready);
    let mut older_lists = None;
    previous.copies.retain(|(key, _), _| view.roster.member(key).is_some());
    previous.activity.retain(|key, _| view.roster.member(key).is_some());
    previous.minutes.retain(|key| view.roster.member(key).is_some());
    previous.plans.retain(|key, _| view.roster.member(key).is_some());
    previous.models.retain(|key, _| view.roster.member(key).is_some());
    let activity = activity::local(&view.local);
    let activity_digest: [u8; 32] =
        Sha256::digest(serde_json::to_vec(&activity).expect("activity serializes")).into();
    let archives = view.local_archives.as_deref().map(Publication::new);
    let notice = Publication::new(&view.notices(now));
    let mut marks = (*view.bell_marks).clone();
    marks.expire(now);
    let bell = Publication::new(&json!({ "marks": marks }));
    let owns_here = |record: &(RecordScope, String)| {
        !view.local.ownership.frozen.contains(&record.1)
            && view
                .local
                .ownership
                .journal
                .get(record)
                .is_none_or(|owner| view.roster.here == Some(owner.key))
    };
    let mut owned: Vec<_> = view
        .local
        .ownership
        .held
        .iter()
        .filter(|record| owns_here(record))
        .map(|(_, id)| id.as_str())
        .collect();
    if let Some(lists) = lists {
        let mut sessions: Vec<_> = lists
            .sessions
            .iter()
            .filter(|row| {
                row.facts.parent.is_none()
                    && !row.actions.is_empty()
                    && owns_here(&(RecordScope::Session, row.id.clone()))
            })
            .collect();
        if owned.len() + sessions.len() > 5000 {
            // Only choose by recency when the wire's ownership cap requires it.
            sessions.sort_by(|a, b| b.facts.updated.as_f64().unwrap_or_default()
                .total_cmp(&a.facts.updated.as_f64().unwrap_or_default()));
        }
        owned.extend(sessions.into_iter().map(|row| row.id.as_str()));
    }
    // (Each id's digest made once: a round made them all again, thousands each change, #5263.)
    let owned: Vec<&str> = owned.into_iter().take(5000).collect();
    if digests.len() > owned.len() * 2 + 1000 {
        digests.clear();
    }
    for id in &owned {
        if !digests.contains_key(*id) {
            digests.insert((*id).to_owned(), owned_digest(id));
        }
    }
    let owns: String = owned.iter().map(|id| digests[*id].as_str()).collect();
    let features = view.features();
    let agents = if ready { view.told_agents_here(now) } else { Vec::new() };
    let mut active = view.at_work();
    let working = active.len();
    active.truncate(20);
    let mut asking = view.asking();
    let waiting = asking.len();
    asking.truncate(10);
    // (And where a bot deleted here ends up: Kuvo's own trash folder, so a computer that lists
    // this one's bots says what deleting one takes as this one would.)
    let mut state = json!({"list": agents, "owns": owns, "features": features, "trash": "kuvo", "computer": {
        "working":working, "atWork":active, "waiting":waiting, "asking":asking,
        "systemType":match std::env::consts::OS { "macos" => "mac", "windows" => "windows", "linux" => "linux", _ => "unknown" },
    }});
    if !view.search_copies.is_empty() {
        state["searchCopies"] = json!(view.search_copies);
    }
    // COMPAT(2027-03-11): A starting announcement has metadata but no new directory. Older readers reject
    // announcements without a list, preserving their last good copy as well.
    // Goes when all supported peers, clients and rollback releases use the replacement.
    if !ready {
        let state = state.as_object_mut().expect("announcement object");
        state.remove("list");
        state.remove("owns");
    }
    let destinations = kuvo_os::ssh_address::Destinations::here();
    state["computer"]["addresses"] = json!(destinations.addresses);
    if let Some(wsl) = destinations.wsl {
        state["computer"]["wsl"] = json!(wsl);
    }
    if let Some(system) = view.system.as_deref() {
        state["computer"]["system"] = json!(system);
    }
    if let Some(engine) = view
        .endpoint
        .as_ref()
        .and_then(|endpoint| endpoint.hello.engine.as_ref())
    {
        state["computer"]["engine"] = json!(engine);
    }
    let offer = |update: &UpdateFacts, normal: bool| {
        // COMPAT(2027-03-11): A legacy recipient must get only the bridge's signed facts. Do not
        // expose a selected Rust version while the first update facts are pending.
        // Goes when all supported peers, clients and rollback releases use the replacement.
        let metadata = normal && (view.bridge.is_none() || update.kuvo.is_some());
        let mut state = state.clone();
        if let (Some(computer), Ok(Value::Object(update))) = (
            state["computer"].as_object_mut(),
            serde_json::to_value(update),
        ) {
            computer.extend(update);
            if metadata {
                if let Some(version) = &view.versions.version {
                    computer.insert("version".into(), json!(version));
                }
                if !computer.contains_key("kuvo")
                    && let Some(running) = &view.versions.running
                {
                    computer.insert("kuvo".into(), json!(running));
                }
            }
        }
        // (When its updater last looked changes every few minutes: it goes along with the next
        // announcement, and never sends one by itself.)
        let looked = state
            .pointer_mut("/computer/updater")
            .and_then(Value::as_object_mut)
            .and_then(|updater| updater.remove("checkedAt"));
        let digest: [u8; 32] = Sha256::digest(state.to_string()).into();
        if let Some(looked) = looked {
            state["computer"]["updater"]["checkedAt"] = looked;
        }
        (state, digest)
    };
    let current = offer(&view.update.facts, true);
    let bridge = view
        .update
        .bridge
        .as_ref()
        .map(|bridge| (bridge, offer(&bridge.facts, false)));
    // (The last whole text told now, with a directory.)
    let mut told_now = None;
    for peer in &view.roster.members {
        let Some(host) = peer.host() else {
            continue;
        };
        let forced = refresh.forced(&peer.key);
        let peer_id = encode(&peer.key);
        let known = view.announced.get(&peer_id);
        let (state, announcement_digest) = bridge
            .as_ref()
            .filter(|(bridge, _)| bridge.recipients.contains(&peer.key))
            .map_or(&current, |(_, offer)| offer);
        let before = announcements.get(&peer.key);
        // A successfully queued announcement is not a delivery receipt. Ordinary
        // authenticated mail renews reach, not the version facts we last heard.
        // Ask independently of the outgoing directory digest. The existing
        // heartbeat bounds refreshes without a new timer.
        let stale = known.is_none_or(|entry| {
            entry.received_at.is_none_or(|at| {
                !(0..ANNOUNCEMENT_REFRESH).contains(&now.saturating_sub(at))
            })
        });
        let away = view.away(&peer.key);
        // A departing peer announces itself on return. Keep the old forced
        // handshake for a new local connection or explicit Connect, including
        // when both sides have a saved unreachable observation.
        if away && (!forced || view.reach.departed(&peer_id) && !refresh.reach.contains(&peer.key)) {
            continue;
        }
        if refresh.heartbeat && stale && !away {
            let _ = relay
                .mail(host.clone(), envelope(json!({"at": now, "ask": "agents"})))
                .await;
        }
        // COMPAT(2027-06-25): 0.8.0-beta.103 and earlier read only a whole announcement.
        // Goes when all supported peers and rollback releases name it.
        let by_delta = known.is_some_and(|entry| entry.supports(AGENTS_DELTA));
        // Reconnection calls for an immediate check. Only a negative
        // receipt (or a legacy reader) calls for an identical body.
        let needs = |field| refresh.missing.contains_key(&(peer.key, field));
        let has = |field| refresh.missing.get(&(peer.key, field)).and_then(Option::as_deref);
        let revisions = view.supports_activity_revisions(&peer.key);
        // An activity sent before we learned the receiver's capabilities
        // isn't a revisioned base. Start that exchange with a full activity.
        let changed = needs("activity") || previous.activity.get(&peer.key).is_none_or(|(hash, _, checked)| {
            *hash != activity_digest || revisions && !checked
        });
        // Goes along with what's at work, which changes with it, or this minute's mail, or else the
        // change in the lists.
        let mut agents_change = None;
        let joins = revisions && !forced && !away;
        if forced
            || before.is_none_or(|sent| {
                &sent.digest != announcement_digest
                    || now.saturating_sub(sent.looked) >= ANNOUNCEMENT_REFRESH
            })
        {
            let ask = refresh.all || refresh.reach.contains(&peer.key) || (known.is_none() && refresh.plain);
            // Only a recipient that can check its saved revision may skip an
            // unchanged directory. Keep the periodic full refresh as a backstop.
            if let Some(sent) = before.filter(|sent| {
                forced && !away && ready && !refresh.full_directories.contains_key(&peer.key)
                    && known.is_some_and(|entry| entry.supports(AGENTS_REVISION))
                    && &sent.digest == announcement_digest
                    && now.saturating_sub(sent.looked) < ANNOUNCEMENT_REFRESH
            }) {
                let mut fields = json!({"at": now, "agentsAt": sent.at});
                say_usage(&mut fields, heartbeat);
                if ask { fields["ask"] = json!("agents"); }
                let _ = relay.mail(host.clone(), envelope(fields)).await;
            } else {
                // (Above the one it has, too: it could be from before this computer's clock was set back.)
                let known_at = refresh.full_directories.get(&peer.key).copied().max(before.map(|sent| sent.at));
                let at = known_at.map_or(now, |known| now.max(known.saturating_add(1)));
                let mut state = state.clone();
                // An update's announcement goes whole: calls held for a trial go by it.
                let release: Release = std::array::from_fn(|part| release_in(&state)[part].clone()
                    .or_else(|| before?.release[part].clone()));
                let base = before.filter(|sent| {
                    by_delta && sent.ready && !refresh.full_directories.contains_key(&peer.key)
                        && release.iter().zip(&sent.release).all(|(now, told)| told.is_none() || now == told)
                });
                // While this box starts, its directory is the one it told last, as that computer
                // takes it.
                let ready = ready || base.is_some_and(|sent| tell_as_before(&mut state, &sent.bytes));
                let base = base.filter(|_| ready);
                let state = fit_announcement(state);
                let bytes = serde_json::to_vec(&state).expect("announcement serializes");
                let sessions = sessions_in(&state);
                let change = base.and_then(|sent| {
                    crate::copy_delta::between(&sent.bytes, &bytes)
                        .map(|delta| json!({"base": sent.at, "at": at, "delta": delta}))
                });
                let same = base.is_some_and(|sent| sent.bytes == bytes);
                let mut fields = json!({"at": now});
                say_usage(&mut fields, heartbeat);
                if ask {
                    fields["ask"] = json!("agents");
                }
                if same {
                    // (The minute's mail says it still holds, to one that reads that.)
                    fields["agentsAt"] = json!(before.map(|sent| sent.at));
                } else if let Some(change) = change {
                    fields["agentsDelta"] = change;
                } else {
                    fields["agents"] = state;
                    fields["agents"]["at"] = json!(at);
                }
                // (Work and letters go once this is told: what they rest on isn't left for later.)
                let rests = sent_agents.borrow().get(&peer.key)
                    .is_none_or(|told| told.lacks(&sessions, lists.is_some(), view.local_work_admitted()));
                let alone = same || rests || !joins
                    || fields["agentsDelta"].is_null() || fields["agentsDelta"].to_string().len() > ALONG;
                let sent = if same && !forced {
                    Ok(())
                } else if alone {
                    relay.mail(host.clone(), envelope(fields)).await
                } else {
                    agents_change = Some(fields["agentsDelta"].take());
                    Ok(())
                };
                match sent {
                    Ok(()) => {
                        let at = if same { before.map_or(at, |sent| sent.at) } else { at };
                        if ready { told_now = Some(bytes.clone()); }
                        announcements.insert(peer.key, ToldAnnouncement {
                            digest: *announcement_digest, at, looked: now, bytes, ready, sessions, release,
                        });
                    }
                    // A local envelope failure is different from a disconnected
                    // relay: report it rather than silently losing release facts.
                    Err(relay::Error::Mail(error)) => {
                        eprintln!("Announcing this computer to {}: {error}", peer.name);
                    }
                    Err(_) => {}
                }
            }
        }
        if let Some(told) = announcements
            .get(&peer.key)
            .filter(|told| &told.digest == announcement_digest)
        {
            let sent = SentAgents {
                sessions: told.sessions.clone(),
                complete: lists.is_some(),
                work_ready: view.local_work_admitted(),
            };
            sent_agents.send_if_modified(|known| {
                if known.get(&peer.key) == Some(&sent) {
                    return false;
                }
                known.insert(peer.key, sent);
                true
            });
        }
        if away {
            continue;
        }
        let mut lists_at = None;
        let mut lists_change = None;
        if let Some(known) = known
            && known.supports(lists::FEATURE)
            && let Some(lists) = lists
            // (Not before this box has read its bots: one that takes them keeps the copy it has.)
            && (lists.bots.is_some() || !known.supports(lists::BOT_FEATURE))
        {
            let lists = lists_for(known, lists, &mut previous.older);
            let state = deltas.entry(peer.key).or_default();
            if known.supports(delta::FEATURE) && known.supports(lists::BOT_FEATURE) && lists.bots.is_some() {
                lists_at = state.publish(relay, &host, lists, now, refresh.repeats(&peer.key), known, joins.then_some(&mut lists_change)).await;
            } else {
                let content = if known.supports(lists::BOT_FEATURE) {
                    serde_json::to_value(lists.as_ref()).expect("lists serialize")
                } else {
                    older_lists
                        .get_or_insert_with(|| {
                            let mut copy = serde_json::to_value(lists.as_ref()).expect("lists serialize");
                            copy.as_object_mut().expect("lists object").remove("bots");
                            copy
                        })
                        .clone()
                };
                state.publish_legacy(relay, &host, content, now, forced).await;
            }
        }
        let mut fields = json!({"at": now});
        if let Some(at) = lists_at {
            fields["setupListsAt"] = json!(at);
        }
        let before = previous.activity.get(&peer.key).copied();
        let due = forced || changed || if revisions {
            refresh.heartbeat
        } else {
            before.is_some_and(|(_, at, _)| now.saturating_sub(at) >= 60_000)
        };
        // A computer is told what models run here by their fingerprint: once a connection, and now
        // and then with what goes anyway. The list goes to one that keeps another, and when it changed.
        let models = view.local.models.as_ref().filter(|_| known.is_some_and(|known| known.supports(lists::MODELS_FEATURE)));
        let told = previous.models.get(&peer.key);
        let list = models.filter(|models| needs("models") || told.is_some_and(|(told, _)| *told != models.fingerprint));
        let named = models.filter(|_| list.is_none() && (forced
            || told.is_none_or(|(_, at)| due && now.saturating_sub(*at) >= ANNOUNCEMENT_REFRESH)));
        if let Some(models) = named {
            fields["modelsAre"] = json!(models.fingerprint);
            previous.models.insert(peer.key, (models.fingerprint.clone(), now));
        }
        let mut due = due || named.is_some();
        if !away && known.is_some_and(|entry| entry.supports("line.plan-hint")) {
            let changed = previous.plans.get(&peer.key) != view.plan_hint.as_ref();
            if changed || (forced || refresh.heartbeat) && view.plan_hint.is_some() {
                fields["planHint"] = json!(view.plan_hint.as_deref().unwrap_or_default());
                if let Some(digest) = &view.plan_hint {
                    previous.plans.insert(peer.key, digest.clone());
                } else {
                    previous.plans.remove(&peer.key);
                }
                due = true;
            }
        }
        // Keep the original publication order for older readers. New readers
        // can check all complete copies in the first activity part.
        if !revisions && due {
            send_activity(relay, &host, &activity, activity_digest, revisions, now, fields.clone(), previous).await;
        }
        let Some(known) = known else { continue };
        let deltas = known.supports(crate::copy_delta::FEATURE);
        let long = known.supports(parts::LONG_FEATURE);
        let archives_checked = revisions || known.supports(ARCHIVE_REVISION);
        if known.supports(ARCHIVE_FEATURE)
            && let Some(archives) = &archives
            && let Some(at) = publish_copy(relay, &host, "archiveCopy", archives,
                now, needs("archiveCopy") || forced && !archives_checked, has("archiveCopy"), archives_checked, deltas, long, previous, None).await
        {
            if revisions {
                fields["archiveAt"] = json!(at);
            } else if refresh.heartbeat || forced {
                let _ = relay.mail(host.clone(), envelope(json!({"at":now,"archiveAt":at}))).await;
            }
        }
        // A turn's end often changes both the lists and the bell. When a
        // revision-aware reader is already owed mail in this round, carry
        // the notice in it. A notice on its own still goes immediately.
        let mut notice_change = None;
        let together = joins && (changed || lists_change.is_some() || agents_change.is_some());
        // Never confirm a history from before live requests have been restored.
        if known.supports(notices::FEATURE) && !view.awaiting_live_requests
            && let Some(at) = publish_copy(relay, &host, "noticeCopy", &notice,
                now, needs("noticeCopy") || forced && !revisions, has("noticeCopy"), revisions, deltas, long, previous,
                together.then_some(&mut notice_change)).await
        {
            fields["noticeAt"] = json!(at);
        }
        if known.supports("notices.retained")
            && let Some(at) = publish_copy(relay, &host, "noticeMarks", &bell,
                now, needs("noticeMarks") || forced && !revisions, None, revisions, deltas, long, previous, None).await
        {
            fields["noticeMarksAt"] = json!(at);
        }
        if let Some(models) = list {
            let mut content = serde_json::to_value(models.as_ref()).expect("models serialize");
            content["at"] = json!(now);
            if send_content(relay, &host, "models", &content, now, long).await {
                previous.models.insert(peer.key, (models.fingerprint.clone(), now));
            }
        }
        let (notice_at, notice_change) = notice_change.unzip();
        let sent = if revisions && due {
            if (refresh.heartbeat || forced) && known.supports(crate::moves::MOVE_DELTAS)
                && let Some(revision) = moves.revision(&peer.key)
            {
                fields["movingAt"] = json!(revision);
            }
            // (That the other copies still hold is the minute's to say, not each turn's.)
            if !refresh.heartbeat && !forced && let Some(fields) = fields.as_object_mut() {
                for held in ["setupListsAt", "archiveAt", "noticeAt", "noticeMarksAt"] { fields.remove(held); }
            }
            let told_agents = agents_change.is_some();
            if let Some(change) = agents_change {
                fields["agentsDelta"] = change;
            }
            if let Some(change) = lists_change {
                fields["setupListsDelta"] = change;
            }
            if let Some(change) = notice_change {
                fields["noticeCopy"] = change;
            }
            if refresh.heartbeat {
                if !told_agents && by_delta && let Some(told) = announcements.get(&peer.key) {
                    fields["agentsAt"] = json!(told.at);
                }
                let hints = heartbeat.lock().unwrap();
                if let Some(revision) = &hints.documents {
                    fields["docs"] = json!({"same":revision});
                }
                if let Some(queue) = hints.queue.as_ref().filter(|q| q.members.contains(&peer.key)) {
                    fields["workQueue"] = json!({"check":queue.check});
                }
            }
            if let Some((_, at, _)) = before.filter(|_| !changed) {
                fields["activity"] = json!({"same":at});
                let mut mail = envelope(fields);
                if forced {
                    previous.minutes.forget(&peer.key); // (It may have started again.)
                } else if refresh.heartbeat && known.supports(relay::still::FEATURE) {
                    previous.minutes.shorten(peer.key, &mut mail);
                }
                let sent = relay.mail(host, mail).await.is_ok();
                if !sent { previous.minutes.forget(&peer.key); }
                sent
            } else {
                send_activity(relay, &host, &activity, activity_digest, revisions, now, fields, previous).await
            }
        } else if agents_change.is_some() || lists_change.is_some() {
            let mut fields = json!({"at": now});
            for (field, change) in [("agentsDelta", agents_change), ("setupListsDelta", lists_change), ("noticeCopy", notice_change)] {
                if let Some(change) = change { fields[field] = change; }
            }
            relay.mail(host, envelope(fields)).await.is_ok()
        } else {
            false
        };
        if sent && let Some(at) = notice_at {
            previous.copies.insert((peer.key, "noticeCopy"), (notice.bytes.clone(), at));
        }
    }
    if let Some(bytes) = told_now {
        let to = announcements.iter()
            .filter(|(key, told)| told.bytes == bytes && view.roster.member(key).is_some())
            .map(|(key, told)| (encode(key), told.at)).collect();
        if let Err(error) = word.say(word_file, bytes, to) {
            eprintln!("Keeping what the other computers were told of the agents here: {error}");
        }
    }
}

/// The directory `told` had, in `state`, which has none.
fn tell_as_before(state: &mut Value, told: &[u8]) -> bool {
    let Ok(mut told) = serde_json::from_slice::<Value>(told) else { return false };
    if !told["list"].is_array() || !told["owns"].is_string() {
        return false;
    }
    for part in ["list", "owns"] {
        state[part] = told[part].take();
    }
    true
}

/// The release facts must not disappear because the other fields in the
/// directory exceed the relay's single-mail limit. Send fewer conversations,
/// then less detail, and only then fewer bots and ownership digests if needed.
/// Budget for timestamps and a possible request as well as the state itself.
pub(super) fn fit_announcement(mut state: Value) -> Value {
    let fits = |state: &Value| {
        envelope(json!({"at": i64::MAX, "ask": "agents", "usageAt": [u64::MAX, u64::MAX], "agents": state}))
            .encode().len() <= MAX_PLAINTEXT - 32
    };
    if fits(&state) {
        return state;
    }
    // A question's summary can be longer than a mail by itself. Keep its
    // session and count, rather than losing every directory entry to it.
    if let Some(asking) = state["computer"]["asking"].as_array_mut() {
        for row in asking {
            if row["asks"].as_str().is_some_and(|text| text.len() > 2_048)
                && let Some(fields) = row.as_object_mut()
            {
                fields.remove("asks");
            }
        }
    }
    if fits(&state) {
        return state;
    }
    // Its conversations go before its bots (first in the list, `announced_agents`): a bot missing
    // from it is drawn as deleted on the computer that takes it.
    while let Some(list) = state.get_mut("list").and_then(Value::as_array_mut) {
        let bots = list.iter().take_while(|agent| agent["kind"] == "bot").count();
        if list.len() == bots {
            break;
        }
        list.truncate((list.len() / 2).max(bots));
        if fits(&state) {
            return state;
        }
    }
    // Then what's said beside them: the bots' jobs, and the rows behind the counts of what's at
    // work and asking (the counts stay).
    for agent in state.get_mut("list").and_then(Value::as_array_mut).into_iter().flatten() {
        if let Some(fields) = agent.as_object_mut() {
            fields.remove("about");
        }
    }
    if fits(&state) {
        return state;
    }
    if let Some(computer) = state["computer"].as_object_mut() {
        computer.remove("asking");
        computer.remove("atWork");
    }
    if fits(&state) {
        return state;
    }
    while let Some(list) = state.get_mut("list").and_then(Value::as_array_mut) {
        if list.is_empty() {
            break;
        }
        list.truncate(list.len() / 2);
        if fits(&state) {
            return state;
        }
    }
    while let Some(owns) = state.get("owns").and_then(Value::as_str) {
        if owns.is_empty() {
            break;
        }
        // Each ownership digest has six ASCII bytes.
        let half = owns[..(owns.len() / 12 * 6)].to_owned();
        state["owns"] = half.into();
        if fits(&state) {
            return state;
        }
    }
    state
}

// A single serialized baseline shared by everyone sent this revision.
struct Publication {
    bytes: Arc<[u8]>,
}

impl Publication {
    fn new(copy: &impl Serialize) -> Self {
        let bytes = serde_json::to_vec(copy).expect("peer copy serializes");
        Self { bytes: bytes.into() }
    }
}

#[derive(Default)]
struct Sent {
    // COMPAT(2027-03-11): The frozen reference validates the entire old shape, including each session row.
    // Goes when all supported peers, clients and rollback releases use the replacement.
    older: OlderLists,
    activity: BTreeMap<ComputerKey, ([u8; 32], Millis, bool)>,
    copies: BTreeMap<(ComputerKey, &'static str), (Arc<[u8]>, Millis)>,
    /// The fingerprint of the models each was last told, and when.
    models: BTreeMap<ComputerKey, (String, Millis)>,
    plans: BTreeMap<ComputerKey, String>,
    minutes: relay::still::Said,
}

/// Whether the fields accompanying activity made it into the relay queue.
/// Later activity parts can fail independently of that first mail.
async fn send_activity(
    relay: &relay::Sender, host: &Host, rows: &[activity::Fact], digest: [u8; 32], revisions: bool,
    now: Millis, mut fields: Value, previous: &mut Sent,
) -> bool {
    let at = previous.activity.get(&host.key).map_or(now, |(_, at, _)| now.max(at.saturating_add(1)));
    let mut parts = activity::split(rows, at);
    // The other owners still need their periodic checks when activity
    // exceeds its part limit or cannot share the first mail.
    let checks = fields.as_object().is_some_and(|fields| fields.len() > 1);
    let Some(first) = parts.next() else {
        return checks && relay.mail(host.clone(), envelope(fields)).await.is_ok();
    };
    fields["activity"] = first;
    let mut mail = envelope(fields);
    let separate = checks && mail.encode().len() > MAX_PLAINTEXT;
    if separate {
        let first = mail.0.remove("activity").expect("first activity part");
        if relay.mail(host.clone(), mail).await.is_err() { return false; }
        mail = envelope(json!({"at":now,"activity":first}));
    }
    if relay.mail(host.clone(), mail).await.is_err() { return separate; }
    for part in parts {
        let mail = envelope(json!({"at":now,"activity":part}));
        if relay.mail(host.clone(), mail).await.is_err() { return true; }
    }
    previous.activity.insert(host.key, (digest, at, revisions));
    true
}

/// Reuse the revision only for identical content. The receiver
/// requests a full copy when a revision or delta doesn't match, and names the
/// one it has: only what that one lacks goes then.
async fn publish_copy(
    relay: &relay::Sender, host: &Host, field: &'static str, copy: &Publication,
    now: Millis, full: bool, has: Option<&str>, revisions: bool, deltas: bool, long: bool, previous: &mut Sent,
    along: Option<&mut Option<(Millis, Value)>>,
) -> Option<Millis> {
    let key = (host.key, field);
    let before = previous.copies.get(&key);
    let hash = |bytes: &[u8]| encode(&Sha256::digest(bytes));
    let same = deltas && has.is_some_and(|has| has == hash(&copy.bytes));
    let full = full && !same && !(deltas && has.zip(before).is_some_and(|(has, (old, _))| has == hash(old)));
    if !same && !full && let Some((old, at)) = before && old == &copy.bytes {
        if revisions { return Some(*at); }
        if now.saturating_sub(*at) < 60_000 { return None; }
    }
    // After a publisher restart the other computer may still have
    // the whole file. Offer its content hash with the new revision. (A list as short as that
    // question and its answer goes at once.)
    if same || !full && deltas && before.is_none() && copy.bytes.len() > 1024
        && matches!(field, "archiveCopy" | "noticeCopy")
    {
        let revision = if field == "archiveCopy" { "archiveAt" } else { "noticeAt" };
        let at = before.map_or(now, |(_, at)| now.max(at.saturating_add(1)));
        let check = envelope(json!({"at":now, revision:at, "copyDigest":hash(&copy.bytes)}));
        if relay.mail(host.clone(), check).await.is_ok() {
            previous.copies.insert(key, (copy.bytes.clone(), at));
        }
        return None;
    }
    let mut content = None;
    let whole = || serde_json::from_slice::<Value>(&copy.bytes).expect("serialized copy");
    if !full && deltas && let Some((old, at)) = before {
        if field == "noticeMarks" {
            let mut marks_copy = whole();
            // Marks join monotonically. A recipient retains the merged
            // decisions and the revision, not this sender's original set.
            if let Ok(prior) = serde_json::from_slice::<Value>(old)
                && let Some(marks) = marks_copy["marks"].as_object_mut()
            {
                marks.retain(|id, decision| prior["marks"][id] != *decision);
                marks_copy["marksBase"] = json!(at);
                content = Some(marks_copy);
            }
        } else if let Some(delta) = crate::copy_delta::between(old, &copy.bytes) {
            content = Some(json!({"delta":delta}));
        }
    }
    let mut content = content.unwrap_or_else(whole);
    let at = before.map_or(now, |(_, at)| now.max(at.saturating_add(1)));
    content["at"] = json!(at);
    if let Some(along) = along.filter(|_| !full && before.is_some() && size(&content) <= ALONG) {
        *along = Some((at, content));
    } else if send_content(relay, host, field, &content, now, long).await {
        previous.copies.insert(key, (copy.bytes.clone(), at));
    }
    None
}

/// `long`: the computer it goes to takes `parts::LONG_FEATURE`.
pub(super) async fn send_content(relay: &relay::Sender, host: &Host, field: &'static str, content: &Value, now: Millis, long: bool) -> bool {
    let single = envelope(json!({"at":now,field:content}));
    if single.encode().len() <= MAX_PLAINTEXT {
        relay.mail(host.clone(), single).await.is_ok()
    } else {
        let bytes = content.to_string();
        let Some(parts) = (if long { parts::split_long(bytes.as_bytes()) } else { parts::split(bytes.as_bytes()) }) else {
            // (It's tried at every round, and said once.)
            static SAID: Mutex<BTreeSet<(ComputerKey, &str)>> = Mutex::new(BTreeSet::new());
            if SAID.lock().unwrap().insert((host.key, field)) {
                eprintln!("{field} for another computer is {} bytes, too much to send{}.", bytes.len(), if long { "" } else { " until it’s updated" });
            }
            return false;
        };
        for part in parts.iter() {
            if relay.mail(host.clone(), envelope(json!({"at":now,field:{"part":part}}))).await.is_err() {
                return false;
            }
        }
        true
    }
}

pub(super) fn envelope(value: Value) -> Envelope {
    Envelope(value.as_object().expect("mail object").clone())
}

/// The project a session is announced under, as the Mac names its own: a project's name where it
/// isn't its folder's, "Chats" for a chat, else its folder's name.
pub(super) fn project_name(lists: &lists::Lists, facts: &lists::Facts) -> Option<String> {
    let directory = facts.directory.as_str();
    if let Some(name) = lists
        .projects
        .iter()
        .find(|project| project.directory == directory)
        .and_then(|project| project.facts.name.clone())
    {
        return Some(name);
    }
    if facts.kind == lists::Kind::Chat {
        return Some("Chats".into());
    }
    std::path::Path::new(directory)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
}

#[cfg(test)]
mod long_tests {
    use super::*;

    #[test]
    fn a_plan_hint_costs_thirty_bytes_once_and_nothing_on_an_unchanged_minute() {
        let sizes = |with_hint| {
            let mut said = relay::still::Said::default();
            [1_800_000_000_000_i64, 1_800_000_060_000].map(|at| {
                let mut fields = json!({"at":at, "activity":{"same":1}});
                if with_hint { fields["planHint"] = json!("BX5m9JZ8BWx6z1oa"); }
                let mut mail = envelope(fields);
                said.shorten([1; 32], &mut mail);
                (mail.encode().len(), mail.packed_frame_size().unwrap() + 17)
            })
        };
        let [(plain, packed), repeat] = sizes(false);
        let [(with_hint, sealed), unchanged] = sizes(true);
        assert_eq!(with_hint, plain + 30);
        assert_eq!(unchanged, repeat);
        assert!(sealed <= packed + 32);
        println!("Full heartbeat {packed} to {sealed} bytes, unchanged {} bytes", repeat.1);
    }

    #[test]
    fn a_short_list_measures_only_changed_rows() {
        let list = json!({
            "epoch": "fixture", "seq": 1, "gone": {}, "projects": {},
            "sessions": (0..=SURELY_SHORT).map(|n| (format!("ses_{n:05}"), json!({
                "facts": {"kind": "chat", "directory": "/work", "created": 1, "updated": n, "title": "Before"},
                "place": "bridge", "hasRun": true,
            }))).collect::<BTreeMap<_, _>>()
        });
        let mut lists = Arc::new(lists::Local {
            list: Some(serde_json::from_value(list).unwrap()),
            ..Default::default()
        }.publication().unwrap());
        let peer = Announcement::default();
        let mut older = OlderLists::default();
        let first = lists_for(&peer, &lists, &mut older);
        assert_eq!(first.sessions.len(), SURELY_SHORT + 1);
        let newest = Arc::make_mut(&mut lists).sessions.last_mut().unwrap();
        Arc::make_mut(newest).facts.title = Some("After".into());
        MEASURED.set(0);
        let next = lists_for(&peer, &lists, &mut older);
        assert_eq!(next.sessions.last().unwrap().facts.title.as_deref(), Some("After"));
        assert_eq!(MEASURED.get(), 2, "only the list header and the changed row");
        assert!(Arc::ptr_eq(&next, &lists_for(&peer, &lists, &mut older)), "receipt for the same list");
        assert_eq!(next, lists_for(&peer, &lists, &mut OlderLists::default()));

        // A reader that takes hasRun needs the larger size at the very same slot.
        let primary = Announcement { features: Some(vec!["bots.primary".into()]), ..Default::default() };
        let full = lists_for(&primary, &lists, &mut older);
        assert_eq!(next.sessions[0].has_run, None);
        assert_eq!(full.sessions[0].has_run, Some(true));
        // Initially all fit exactly. Making the newest title one byte longer
        // must evict the oldest, then admit it again when the title shrinks.
        let mut header = full.as_ref().clone();
        header.sessions.clear();
        let limit = size(&header) + 1_000 + full.sessions.iter().map(|row| size(row.as_ref()) + 1).sum::<usize>();
        let mut changed = full.as_ref().clone();
        Arc::make_mut(changed.sessions.last_mut().unwrap()).facts.title = Some("After!".into());
        let mut cut = changed.clone();
        older.short[1].shorten(&mut cut, &changed.sessions, limit);
        assert_eq!(cut.sessions, changed.sessions[1..]);
        let mut back = full.as_ref().clone();
        older.short[1].shorten(&mut back, &full.sessions, limit);
        assert_eq!(back, *full);
    }

    /// 22,000 conversations are 7 MB: whole for a computer that takes it, the newest for one that doesn't.
    #[test]
    fn a_long_list_goes_whole_or_as_its_newest_conversations() {
        let list = json!({
            "epoch": "fixture", "seq": 1, "gone": {}, "projects": {},
            "sessions": (0..22_000).map(|n| (format!("ses_{:05}", (n * 7_919) % 22_000), json!({
                "facts": {"kind": "chat", "directory": "/scratch/customer-portal", "created": 1, "updated": n, "title": format!("Fix the sign-in page and its tests for customers, {}", "part ".repeat(35))},
                "place": "bridge",
            }))).collect::<BTreeMap<_, _>>()
        });
        let lists = Arc::new(lists::Local {
            list: Some(serde_json::from_value(list).unwrap()),
            bots: Some(BTreeMap::new()),
            ..Default::default()
        }.publication().unwrap());
        let with = |features: &[&str]| Announcement {
            features: Some(["bots.primary", lists::accounts::FEATURE, lists::asked::FEATURE].iter().chain(features).map(|name| (*name).to_owned()).collect()),
            ..Announcement::default()
        };
        let bytes = |lists: &Lists| serde_json::to_vec(lists).unwrap();
        let whole = lists_for(&with(&[parts::LONG_FEATURE]), &lists, &mut OlderLists::default());
        assert!(Arc::ptr_eq(&whole, &lists));
        assert!(parts::split(&bytes(&whole)).is_none());
        let mut arriving = Parts::default();
        let sent = parts::split_long(&bytes(&whole)).unwrap();
        let taken: Vec<_> = sent.iter().filter_map(|part| arriving.add(serde_json::from_value(json!(part)).unwrap())).collect();
        assert_eq!(taken, [bytes(&whole)], "once, when all of it is there");

        let some = lists_for(&with(&[]), &lists, &mut OlderLists::default());
        assert!(parts::split(&bytes(&some)).is_some());
        let updated = |lists: &Lists| lists.sessions.iter().map(|row| row.facts.updated.as_i64().unwrap()).collect::<BTreeSet<_>>();
        let count = some.sessions.len() as i64;
        assert!(count > 10_000 && count < 22_000, "{count}");
        assert_eq!(updated(&some), (22_000 - count..22_000).collect());
        assert!(some.sessions.is_sorted_by(|a, b| a.id < b.id));
    }
}
