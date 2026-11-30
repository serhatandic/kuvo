//! Publishing this computer's lists to the others, and taking theirs.
use super::*;

#[derive(Default)]
pub(super) struct Received {
    pub(super) refresh: Option<ComputerKey>,
    pub(super) ask: bool,
    pub(super) reply: Option<(Host, Envelope)>,
}

pub(super) enum Refresh {
    None,
    Moves,
    All,
    Peer { key: ComputerKey, ask: bool },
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
    pub(super) moves: bool,
    pub(super) all: bool,
    pub(super) peers: BTreeMap<ComputerKey, bool>,
    pub(super) reach: BTreeSet<ComputerKey>,
}

impl RefreshBatch {
    pub(super) fn merge(&mut self, refresh: Refresh) {
        match refresh {
            Refresh::None => self.plain = true,
            Refresh::Moves => self.moves = true,
            Refresh::All => self.all = true,
            Refresh::Peer { key, ask } => {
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

pub(super) struct Publisher {
    pub(super) pending: Arc<Mutex<Option<PendingPublication>>>,
    pub(super) ready: watch::Sender<u64>,
    pub(super) task: JoinHandle<()>,
}

impl Drop for Publisher {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Publisher {
    pub(super) fn start(relay: relay::Sender, run: PathBuf, sent_agents: watch::Sender<AgentMail>, clock: Clock) -> Self {
        let pending = Arc::new(Mutex::new(None::<PendingPublication>));
        let (ready, mut changes) = watch::channel(0u64);
        let inbox = pending.clone();
        let task = tokio::spawn(async move {
            let mut previous = BTreeMap::new();
            let mut announcements = BTreeMap::new();
            let mut moves = crate::moves::Announcer::default();
            let mut latest = None::<View>;
            let mut next = None;
            loop {
                tokio::select! {
                    changed = changes.changed() => {
                        if changed.is_err() { break; }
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
                            publish_round(
                                &relay,
                                view.clone(),
                                now,
                                refresh,
                                &mut previous,
                                &mut announcements,
                                &sent_agents,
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
        Self { pending, ready, task }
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

pub(super) async fn publish_round(
    relay: &relay::Sender,
    view: View,
    now: Millis,
    refresh: RefreshBatch,
    previous: &mut BTreeMap<(ComputerKey, &'static str), ([u8; 32], Millis)>,
    announcements: &mut BTreeMap<ComputerKey, ([u8; 32], Millis)>,
    sent_agents: &watch::Sender<AgentMail>,
) {
    let lists = &view.local_lists;
    let mut older_lists = None;
    let activity = activity::local(&view.local);
    let activity_digest: [u8; 32] =
        Sha256::digest(serde_json::to_vec(&activity).expect("activity serializes")).into();
    let notice = serde_json::to_value(view.notices(now)).expect("notice history serializes");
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
        sessions.sort_by(|a, b| {
            b.facts
                .updated
                .as_f64()
                .unwrap_or_default()
                .total_cmp(&a.facts.updated.as_f64().unwrap_or_default())
        });
        owned.extend(sessions.into_iter().map(|row| row.id.as_str()));
    }
    let owns: String = owned.into_iter().take(5000).map(owned_digest).collect();
    let features = view.features();
    let agents = view.announced_agents();
    let sessions = Arc::new(
        agents
            .iter()
            .map(|agent| agent.session.clone())
            .collect::<BTreeSet<_>>(),
    );
    let mut active = view.at_work();
    let working = active.len();
    active.truncate(20);
    let mut asking = view
        .local
        .list
        .as_ref()
        .map_or_else(Vec::new, lists::LocalList::asking);
    let waiting = asking.len();
    asking.truncate(10);
    // (And where a bot deleted here ends up: Kuvo Code's own trash folder, so a computer that lists
    // this one's bots says what deleting one takes as this one would.)
    let mut state = json!({"list": agents, "owns": owns, "features": features, "trash": "kuvo", "computer": {
        "working":working, "atWork":active, "waiting":waiting, "asking":asking,
    }});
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
        // A legacy recipient must get only the bridge's signed facts. Do not
        // expose a selected Rust version while the first update facts are pending.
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
        let known = view.announced.get(&encode(&peer.key));
        let (state, announcement_digest) = bridge
            .as_ref()
            .filter(|(bridge, _)| bridge.recipients.contains(&peer.key))
            .map_or(&current, |(_, offer)| offer);
        let before = announcements.get(&peer.key);
        if forced
            || before.is_none_or(|(digest, at)| {
                digest != announcement_digest || now.saturating_sub(*at) >= 600_000
            })
        {
            let at = before.map_or(now, |(_, before)| now.max(before.saturating_add(1)));
            let mut fields = json!({"at": now, "agents": state});
            fields["agents"]["at"] = json!(at);
            if refresh.all || refresh.reach.contains(&peer.key)
                || (known.is_none() && refresh.plain)
            {
                fields["ask"] = json!("agents");
            }
            if relay.mail(host.clone(), envelope(fields)).await.is_ok() {
                announcements.insert(peer.key, (*announcement_digest, at));
            }
        }
        if announcements
            .get(&peer.key)
            .is_some_and(|(digest, _)| digest == announcement_digest)
        {
            let sent = SentAgents {
                sessions: sessions.clone(),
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
        let activity_key = (peer.key, "activity");
        let before = previous.get(&activity_key);
        if forced
            || before.is_none_or(|(hash, at)| {
                *hash != activity_digest || now.saturating_sub(*at) >= 60_000
            })
        {
            let at = before.map_or(now, |(_, at)| now.max(at.saturating_add(1)));
            let mut sent = false;
            for part in activity::split(&activity, at) {
                sent = relay
                    .mail(host.clone(), envelope(json!({"at":now,"activity":part})))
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
        if known.supports(lists::FEATURE)
            && let Some(lists) = lists
            // (Not before this box has read its bots: one that takes them keeps the copy it has.)
            && (lists.bots.is_some() || !known.supports(lists::BOT_FEATURE))
        {
            let content = if known.supports(lists::BOT_FEATURE) {
                serde_json::to_value(lists.as_ref()).expect("lists serialize")
            } else {
                older_lists
                    .get_or_insert_with(|| {
                        let mut copy =
                            serde_json::to_value(lists.as_ref()).expect("lists serialize");
                        copy.as_object_mut().expect("lists object").remove("bots");
                        copy
                    })
                    .clone()
            };
            publish_copy(
                relay,
                &host,
                Publication {
                    field: "setupLists",
                    content,
                    now,
                    forced,
                    spacing: 0,
                },
                previous,
            )
            .await;
        }
        if known.supports(ARCHIVE_FEATURE)
            && let Some(archives) = &view.local_archives
        {
            publish_copy(
                relay,
                &host,
                Publication {
                    field: "archiveCopy",
                    content: serde_json::to_value(archives.as_ref()).expect("archives serialize"),
                    now,
                    forced,
                    spacing: 0,
                },
                previous,
            )
            .await;
        }
        if known.supports(notices::FEATURE) {
            publish_copy(
                relay,
                &host,
                Publication {
                    field: "noticeCopy",
                    content: notice.clone(),
                    now,
                    forced,
                    spacing: 0,
                },
                previous,
            )
            .await;
        }
    }
}

pub(super) struct Publication {
    pub(super) field: &'static str,
    pub(super) content: Value,
    pub(super) now: Millis,
    pub(super) forced: bool,
    pub(super) spacing: Millis,
}
pub(super) type Sent = BTreeMap<(ComputerKey, &'static str), ([u8; 32], Millis)>;

pub(super) async fn publish_copy(relay: &relay::Sender, host: &Host, item: Publication, previous: &mut Sent) {
    let Publication {
        field,
        mut content,
        now,
        forced,
        spacing,
    } = item;
    let key = (host.key, field);
    let digest: [u8; 32] = Sha256::digest(content.to_string()).into();
    if let Some((old, at)) = previous.get(&key) {
        let age = now.saturating_sub(*at);
        if !forced && (age < spacing || (age < 60_000 && old == &digest)) {
            return;
        }
    }
    let at = previous
        .get(&key)
        .map_or(now, |(_, at)| now.max(at.saturating_add(1)));
    content["at"] = json!(at);
    let single = envelope(json!({"at":now,field:&content}));
    if single.encode().len() <= MAX_PLAINTEXT {
        if relay.mail(host.clone(), single).await.is_err() {
            return;
        }
    } else {
        let Some(parts) = parts::split(content.to_string().as_bytes()) else {
            return;
        };
        for part in parts.iter() {
            if relay
                .mail(
                    host.clone(),
                    envelope(json!({"at":now,field:{"part":part}})),
                )
                .await
                .is_err()
            {
                return;
            }
        }
    }
    previous.insert(key, (digest, at));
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
