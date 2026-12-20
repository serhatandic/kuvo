//! Publishing this computer's lists to the others, and taking theirs.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) const ARCHIVE_REVISION: &str = "line.archive-revision";
pub(super) const AGENTS_REVISION: &str = "line.agents-revision";
const ANNOUNCEMENT_REFRESH: Millis = 10 * 60_000;

#[derive(Default)]
pub(super) struct Received {
    pub(super) refresh: Option<ComputerKey>,
    /// This peer's bot names changed, potentially changing our at-work announcements.
    pub(super) bot_names_changed: bool,
    pub(super) bell_changed: bool,
    pub(super) ask: bool,
    pub(super) full_directory: bool,
    pub(super) reply: Option<(Host, Envelope)>,
    pub(super) list_reply: Option<(Host, Envelope)>,
    pub(super) list_ack: Option<(ComputerKey, Millis)>,
}

pub(super) enum Refresh {
    None,
    Heartbeat,
    Ack,
    Moves,
    All,
    Peer { key: ComputerKey, ask: bool, full_directory: bool },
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
    full_directories: BTreeSet<ComputerKey>,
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
            Refresh::Peer { key, ask, full_directory } => {
                if full_directory { self.full_directories.insert(key); }
                self.peers.entry(key).and_modify(|before| *before |= ask).or_insert(ask);
            }
            Refresh::Reach { key } => { self.reach.insert(key); }
        }
    }

    pub(super) fn forced(&self, key: &ComputerKey) -> bool {
        self.all || self.peers.contains_key(key) || self.reach.contains(key)
    }

    pub(super) fn repeat_moves(&self) -> bool {
        self.peers.values().any(|ask| *ask)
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
    sessions: Arc<BTreeSet<String>>,
}

pub(super) struct Publisher {
    pub(super) pending: Arc<Mutex<Option<PendingPublication>>>,
    pub(super) ready: watch::Sender<u64>,
    pub(super) task: JoinHandle<()>,
    acknowledgements: Arc<Mutex<BTreeMap<ComputerKey, Millis>>>,
    held: Arc<AtomicBool>,
}

impl Drop for Publisher {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Publisher {
    pub(super) fn start(relay: relay::Sender, run: PathBuf, sent_agents: watch::Sender<AgentMail>, clock: Clock, held: bool) -> Self {
        let held = Arc::new(AtomicBool::new(held));
        let holding = held.clone();
        let pending = Arc::new(Mutex::new(None::<PendingPublication>));
        let (ready, mut changes) = watch::channel(0u64);
        let inbox = pending.clone();
        let acknowledgements = Arc::new(Mutex::new(BTreeMap::<ComputerKey, Millis>::new()));
        let acks = acknowledgements.clone();
        let task = tokio::spawn(async move {
            let mut previous = BTreeMap::new();
            let mut deltas = BTreeMap::<ComputerKey, delta::SendState>::new();
            let mut digests = HashMap::new();
            let mut announcements = BTreeMap::new();
            let mut moves = crate::moves::Announcer::default();
            let mut latest = None::<View>;
            let mut next = None;
            loop {
                tokio::select! {
                    changed = changes.changed() => {
                        if changed.is_err() { break; }
                        if holding.load(Ordering::Acquire) { continue; }
                        let request = inbox.lock().unwrap().take();
                        let Some(PendingPublication { view, now, refresh }) = request else { continue; };
                        if !view.relay_connected || view.roster.members.is_empty() {
                            next = None;
                        } else {
                            let new_recipients = refresh.disconnected || latest.as_ref().is_none_or(|before| !before.relay_connected
                                || before.roster.members.iter().map(|peer| (peer.key, peer.address))
                                    .ne(view.roster.members.iter().map(|peer| (peer.key, peer.address))));
                            let repeat = new_recipients || refresh.repeat_moves();
                            if repeat { moves.repeat(); }
                            let announce = repeat || refresh.moves;
                            let before = !repeat && refresh.moves;
                            if before {
                                next = moves.announce(&run, &view.roster, &view.move_waiting, &relay, now).await;
                            }
                            let received = std::mem::take(&mut *acks.lock().unwrap());
                            let acknowledged = received.into_iter().filter_map(|(key, at)| {
                                let state = deltas.get_mut(&key)?;
                                state.acknowledge(at).then_some(key)
                            }).collect::<Vec<_>>();
                            deltas.retain(|key, _| view.roster.member(key).is_some());
                            if !repeat && !refresh.plain && !refresh.moves && !refresh.all
                                && refresh.peers.is_empty() && refresh.reach.is_empty()
                            {
                                if let Some(lists) = view.local_lists.as_ref().filter(|lists| view.local.knows_its_own() && lists.bots.is_some()) {
                                    let mut without_primary_facts = None;
                                    for key in acknowledged {
                                        if view.away(&key) { continue; }
                                        let Some(known) = view.announced.get(&encode(&key))
                                            .filter(|known| known.supports(delta::FEATURE) && known.supports(lists::BOT_FEATURE))
                                        else { continue };
                                        if let Some(host) = view.roster.member(&key).and_then(|peer| peer.host())
                                            && let Some(state) = deltas.get_mut(&key)
                                        {
                                            let current = lists_for(known, lists, &mut without_primary_facts);
                                            state.publish(&relay, &host, current, now, false, known).await;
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
                                &mut deltas,
                                &sent_agents,
                                &mut digests,
                            ).await;
                            if announce && !before {
                                // A fresh/asked peer must hear the agent announcement first.
                                next = moves.announce(&run, &view.roster, &view.move_waiting, &relay, now).await;
                            }
                        }
                        latest = Some(view);
                    }
                    _ = async { match next {
                        Some(at) => timer_fires::sleep_until(Timer::PeerMoveAnnounce, at).await,
                        None => std::future::pending().await,
                    } } => {
                        if let Some(view) = latest.as_ref() {
                            next = moves.announce(&run, &view.roster, &view.move_waiting, &relay, clock()).await;
                        } else { next = None; }
                    }
                }
            }
        });
        Self { pending, ready, task, acknowledgements, held }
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
fn lists_for(known: &Announcement, lists: &Arc<Lists>, without_primary_facts: &mut Option<Arc<Lists>>) -> Arc<Lists> {
    if known.supports("bots.primary") {
        return lists.clone();
    }
    without_primary_facts.get_or_insert_with(|| {
        let mut copy = lists.as_ref().clone();
        copy.agent_signed_in = None;
        for row in copy.sessions.iter_mut().filter(|row| row.has_run.is_some() || row.agent.is_some()) {
            let row = Arc::make_mut(row);
            row.has_run = None;
            row.agent = None;
        }
        Arc::new(copy)
    }).clone()
}

async fn publish_round(
    relay: &relay::Sender,
    view: View,
    now: Millis,
    refresh: RefreshBatch,
    previous: &mut BTreeMap<(ComputerKey, &'static str), ([u8; 32], Millis)>,
    announcements: &mut BTreeMap<ComputerKey, ToldAnnouncement>,
    deltas: &mut BTreeMap<ComputerKey, delta::SendState>,
    sent_agents: &watch::Sender<AgentMail>,
    digests: &mut HashMap<String, String>,
) {
    // The saved list is useful here, but must not replace a peer's last complete copy.
    let ready = view.local.knows_its_own();
    let lists = view.local_lists.as_ref().filter(|_| ready);
    let mut older_lists = None;
    // COMPAT(2027-03-11): The frozen reference validates the entire old shape, including each session row.
    // Goes when all supported peers, clients and rollback releases use the replacement.
    let mut without_primary_facts = None;
    let activity = activity::local(&view.local);
    let activity_digest: [u8; 32] =
        Sha256::digest(serde_json::to_vec(&activity).expect("activity serializes")).into();
    let notice = serde_json::to_value(view.notices(now)).expect("notice history serializes");
    let mut marks = (*view.bell_marks).clone();
    marks.expire(now);
    let bell = json!({ "marks": marks });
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
    let agents = if ready { view.announced_agents() } else { Vec::new() };
    let mut active = view.at_work();
    let working = active.len();
    active.truncate(20);
    let mut asking = view.asking();
    let waiting = asking.len();
    asking.truncate(10);
    // (And where a bot deleted here ends up: Kuvo Code's own trash folder, so a computer that lists
    // this one's bots says what deleting one takes as this one would.)
    let mut state = json!({"list": agents, "owns": owns, "features": features, "trash": "kuvo", "computer": {
        "working":working, "atWork":active, "waiting":waiting, "asking":asking,
        "systemType":match std::env::consts::OS { "macos" => "mac", "windows" => "windows", "linux" => "linux", _ => "unknown" },
    }});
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
        let digest: [u8; 32] = Sha256::digest(state.to_string()).into();
        (state, digest)
    };
    let current = offer(&view.update.facts, true);
    let bridge = view
        .update
        .bridge
        .as_ref()
        .map(|bridge| (bridge, offer(&bridge.facts, false)));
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
        if refresh.heartbeat && (stale || away) {
            let _ = relay
                .mail(host.clone(), envelope(json!({"at": now, "ask": "agents"})))
                .await;
        }
        // While the relay says the peer is away, probe with just the request above.
        // Explicit connect/wake still announces us. Its first authenticated mail
        // clears away and forces a complete refresh, including edits made meanwhile.
        if away && !forced {
            continue;
        }
        if forced
            || before.is_none_or(|sent| {
                &sent.digest != announcement_digest
                    || now.saturating_sub(sent.at) >= ANNOUNCEMENT_REFRESH
            })
        {
            let ask = refresh.all || refresh.reach.contains(&peer.key) || (known.is_none() && refresh.plain);
            // Only a recipient that can check its saved revision may skip an
            // unchanged directory. Keep the periodic full refresh as a backstop.
            if let Some(sent) = before.filter(|sent| {
                forced && !away && ready && !refresh.full_directories.contains(&peer.key)
                    && known.is_some_and(|entry| entry.supports(AGENTS_REVISION))
                    && &sent.digest == announcement_digest
                    && now.saturating_sub(sent.at) < ANNOUNCEMENT_REFRESH
            }) {
                let mut fields = json!({"at": now, "agentsAt": sent.at});
                if ask { fields["ask"] = json!("agents"); }
                let _ = relay.mail(host.clone(), envelope(fields)).await;
            } else {
                let at = before.map_or(now, |sent| now.max(sent.at.saturating_add(1)));
                let state = fit_announcement(state.clone());
                let sessions = Arc::new(
                    state["list"].as_array().into_iter().flatten()
                        .filter_map(|agent| agent["session"].as_str().map(str::to_owned))
                        .collect(),
                );
                let mut fields = json!({"at": now, "agents": state});
                fields["agents"]["at"] = json!(at);
                if ask {
                    fields["ask"] = json!("agents");
                }
                match relay.mail(host.clone(), envelope(fields)).await {
                    Ok(()) => {
                        announcements.insert(peer.key, ToldAnnouncement {
                            digest: *announcement_digest, at, sessions,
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
        if let Some(known) = known
            && known.supports(lists::FEATURE)
            && let Some(lists) = lists
            // (Not before this box has read its bots: one that takes them keeps the copy it has.)
            && (lists.bots.is_some() || !known.supports(lists::BOT_FEATURE))
        {
            let lists = lists_for(known, lists, &mut without_primary_facts);
            let state = deltas.entry(peer.key).or_default();
            if known.supports(delta::FEATURE) && known.supports(lists::BOT_FEATURE) && lists.bots.is_some() {
                lists_at = state.publish(relay, &host, lists, now, forced || refresh.disconnected, known).await;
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
        let activity_key = (peer.key, "activity");
        let before = previous.get(&activity_key);
        if forced
            || before.is_none_or(|(hash, at)| {
                *hash != activity_digest || now.saturating_sub(*at) >= 60_000
            })
        {
            let at = before.map_or(now, |(_, at)| now.max(at.saturating_add(1)));
            let mut sent = false;
            for (index, part) in activity::split(&activity, at).enumerate() {
                let mut fields = json!({"at":now,"activity":part});
                if index == 0 && let Some(revision) = lists_at {
                    fields["setupListsAt"] = json!(revision);
                }
                sent = relay
                    .mail(host.clone(), envelope(fields))
                    .await
                    .is_ok();
                if !sent {
                    break;
                }
            }
            if sent {
                previous.insert(activity_key, (activity_digest, at));
            }
        }
        let Some(known) = known else {
            continue;
        };
        if known.supports(ARCHIVE_FEATURE)
            && let Some(archives) = &view.local_archives
        {
            publish_copy(
                relay,
                &host,
                Publication {
                    field: "archiveCopy",
                    revision: known.supports(ARCHIVE_REVISION).then_some(refresh.heartbeat),
                    content: serde_json::to_value(archives.as_ref()).expect("archives serialize"),
                    now,
                    forced,
                    spacing: 0,
                },
                previous,
            )
            .await;
        }
        // Don't replace a peer's good copy with the history from before the
        // native resident has attached its live (and restoring) requests.
        if known.supports(notices::FEATURE) && !view.awaiting_live_requests {
            publish_copy(
                relay,
                &host,
                Publication {
                    field: "noticeCopy",
                    revision: None,
                    content: notice.clone(),
                    now,
                    forced,
                    spacing: 0,
                },
                previous,
            )
            .await;
        }
        // Keep the old noticeCopy shape valid for older computers.
        if known.supports("notices.retained") {
            publish_copy(
                relay,
                &host,
                Publication {
                    field: "noticeMarks",
                    revision: None,
                    content: bell.clone(),
                    now,
                    forced,
                    spacing: 0,
                },
                previous,
            ).await;
        }
    }
}

/// The release facts must not disappear because the other fields in the
/// directory exceed the relay's single-mail limit. Send fewer conversations,
/// then less detail, and only then fewer bots and ownership digests if needed.
/// Budget for timestamps and a possible request as well as the state itself.
pub(super) fn fit_announcement(mut state: Value) -> Value {
    let fits = |state: &Value| {
        envelope(json!({"at": i64::MAX, "ask": "agents", "agents": state}))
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

pub(super) struct Publication {
    pub(super) field: &'static str,
    pub(super) content: Value,
    pub(super) now: Millis,
    pub(super) forced: bool,
    pub(super) spacing: Millis,
    /// For archives on a peer that accepts the revision alone, whether a heartbeat is due.
    pub(super) revision: Option<bool>,
}
pub(super) type Sent = BTreeMap<(ComputerKey, &'static str), ([u8; 32], Millis)>;

pub(super) async fn publish_copy(relay: &relay::Sender, host: &Host, item: Publication, previous: &mut Sent) {
    let Publication {
        field,
        mut content,
        now,
        forced,
        spacing,
        revision,
    } = item;
    let key = (host.key, field);
    let digest: [u8; 32] = Sha256::digest(content.to_string()).into();
    if let Some((old, at)) = previous.get(&key) {
        // A heartbeat confirms the last complete archive. A receiver missing
        // that revision asks for it, which forces a whole copy.
        if !forced
            && old == &digest
            && let Some(heartbeat) = revision
        {
            if heartbeat {
                let _ = relay
                    .mail(host.clone(), envelope(json!({"at":now,"archiveAt":at})))
                    .await;
            }
            return;
        }
        let age = now.saturating_sub(*at);
        if !forced && (age < spacing || (age < 60_000 && old == &digest)) {
            return;
        }
    }
    let at = previous
        .get(&key)
        .map_or(now, |(_, at)| now.max(at.saturating_add(1)));
    content["at"] = json!(at);
    if send_content(relay, host, field, &content, now).await {
        previous.insert(key, (digest, at));
    }
}

pub(super) async fn send_content(relay: &relay::Sender, host: &Host, field: &str, content: &Value, now: Millis) -> bool {
    let single = envelope(json!({"at":now,field:content}));
    if single.encode().len() <= MAX_PLAINTEXT {
        relay.mail(host.clone(), single).await.is_ok()
    } else {
        let Some(parts) = parts::split(content.to_string().as_bytes()) else {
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
