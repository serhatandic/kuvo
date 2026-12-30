//! The resident transfer owner. An accepted command outlives its caller.
//! The durable journal separates a complete copy from an ownership decision.

use kuvo_os::timer_fires::{self, Timer};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};

use super::agent_moves::AgentMoves;
use http::StatusCode;
use kuvo_engine::Engine;
use kuvo_server::Refusal;
use kuvo_store::{files, locks::try_file_lock};
use kuvo_wire::{
    keys::{decode_exact, encode},
    mail::Envelope,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::{
    sync::{broadcast, mpsc, oneshot, watch},
    task::JoinHandle,
    time::{self, Instant},
};

use super::{
    Journal, Kind, Role, SIDE_CHATS_MOVE, Stage, archive, background, batch, forward_evidence, handoff, journals, left,
    listing,
    manifest::{Lane, Manifest, Origin},
    move_id,
    receipt::{self, Bundle, Decided, Decision, Payloads, Receipts},
    session_files, session_notes,
    transfer::{
        BundleSize, Flight, IncomingBundle, MAX_BUNDLE_BYTES, OutgoingBundle, PART_BYTES, Receiving,
    },
    wake_folder,
};
use crate::{
    directory::ComputerKey,
    ownership,
    reach::Millis,
    relay::{RelayEvent, RelayHandle},
    setup_lists::{Reader, View},
};

pub(super) const MOVING: &str = "It’s moving to another computer. Try again once it’s there.";
const CHECK_WAIT: Millis = 45_000;
// Renew an active transfer's five-minute assertion before the OS lets it go.
const RENEW: Duration = Duration::from_secs(4 * 60);
const STEP_AGAIN: Millis = 60_000;
const NO_OFFER_ANSWER: Duration = Duration::from_secs(30);
const QUIET_BEFORE_SWITCH: Duration = Duration::from_secs(10 * 60);
const PREPARE_AT_MOST: Duration = Duration::from_secs(30 * 60);
const SET_UP_AT_MOST: Duration = Duration::from_secs(30 * 60);
const WAITING_AFTER: Duration = Duration::from_secs(90);
const WAITING_FOR_SWITCH: Duration = Duration::from_secs(150);
const HELD_AT_MOST: Millis = 7 * 24 * 60 * 60_000;
const DROP_AGAIN_LATE: Millis = 60 * 60_000;
const DROP_AT_MOST: Millis = 24 * 3_600_000;
const ORPHAN_AFTER: Duration = Duration::from_secs(20 * 60);

#[derive(Deserialize)]
struct AgentRequest {
    ticket: String,
    own: bool,
    direct: bool,
    then: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct Request {
    agent: Option<AgentRequest>,
    answer: Option<super::MoveAnswer>,
    #[serde(rename = "takeSessions")]
    take_sessions: Option<String>,
    #[serde(default, rename = "takeSettings")]
    take_settings: Vec<String>,
    #[serde(skip)]
    selected: Option<batch::Plan>,
    kind: Kind,
    id: String,
    to: String,
    #[serde(default)]
    pub(super) receipt: bool,
    #[serde(default)]
    project: bool,
    #[serde(default)]
    with: Vec<String>,
    env: Option<bool>,
    #[serde(rename = "envFiles")]
    env_files: Option<Vec<String>>,
    #[serde(rename = "envIdentity")]
    env_identity: Option<String>,
}

impl Request {
    /// Recheck what the person saw before waking the destination or reserving
    /// a single conversation. No ids supplied by the caller can join the list.
    pub(super) async fn select(&mut self, reader: &Reader, mover: &Handle, engine: &Engine) -> Result<(), Refusal> {
        let Some(revision) = &self.take_sessions else {
            return if self.take_settings.is_empty() { Ok(()) } else { Err(batch::changed()) };
        };
        if self.kind != Kind::Bot { return Err(batch::changed()); }
        let root = mover.subject(engine, &reader.run, self.kind, &self.id).await?.root;
        let mut plan = batch::Plan::read(reader, mover, engine, &root).await?;
        if plan.items.is_empty() || plan.revision(&self.to) != *revision {
            return Err(batch::changed());
        }
        plan.approve(&self.to, &self.take_settings)?;
        self.selected = Some(plan);
        Ok(())
    }

    fn child(item: &batch::Item, ticket: String, to: String) -> Self {
        let settings = item.settings.as_ref().filter(|choice| choice.take);
        Self {
            kind: Kind::Chat, id: item.id.clone(), to, receipt: true,
            answer: None,
            agent: Some(AgentRequest { ticket, own: false, direct: false, then: None }),
            selected: None, take_sessions: None, take_settings: Vec::new(),
            project: item.project, with: Vec::new(), env: item.project.then_some(settings.is_some()),
            env_files: settings.map(|s| s.files.clone()), env_identity: settings.map(|s| s.identity.clone()),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Handle(
    mpsc::Sender<Command>,
    Arc<OnceLock<AgentMoves>>,
    Arc<tokio::sync::Notify>,
    ownership::Handle,
);

enum Command {
    Begin { request: Request, result: oneshot::Sender<Result<Journal, Refusal>> },
    Cancel { id: String, result: oneshot::Sender<Option<watch::Sender<bool>>> },
}

impl Handle {
    /// The marker stops new work. Drain a pause or command already in flight before returning.
    pub(super) async fn cancel(&self, id: String) -> Result<(), Refusal> {
        let (result, receive) = oneshot::channel();
        self.0.send(Command::Cancel { id, result }).await.map_err(|_| unavailable())?;
        if let Some(cancel) = receive.await.map_err(|_| unavailable())? {
            cancel.closed().await;
        }
        Ok(())
    }

    pub(super) async fn family(&self, roots: &[String]) -> Result<Vec<String>, Refusal> {
        self.1.get().ok_or_else(unavailable)?.carrying.families(roots).await.map_err(|_| unavailable())
    }

    pub(super) async fn subject(
        &self,
        engine: &Engine,
        run: &Path,
        kind: Kind,
        id: &str,
    ) -> Result<Subject, Refusal> {
        subject(
            engine,
            self.1.get(),
            run,
            kind,
            id,
        )
        .await
    }
    pub(crate) fn bind_agents(&self, agents: AgentMoves) {
        let _ = self.1.set(agents);
        self.2.notify_one();
    }
    /// Whether `to` is a rented computer on standby: a move there wakes it first.
    pub(super) fn sleeping_rental(&self, to: &str) -> bool {
        decode_exact(to).is_some_and(|key| self.3.sleeping_rental(&key))
    }

    pub(super) async fn begin(&self, request: Request) -> Result<Journal, Refusal> {
        let (result, receive) = oneshot::channel();
        self.0
            .send(Command::Begin { request, result })
            .await
            .map_err(|_| unavailable())?;
        receive.await.map_err(|_| unavailable())?
    }
}

pub(crate) fn start(
    reader: Reader,
    relay: RelayHandle,
    engine: Engine,
    ownership: ownership::Handle,
    waiting: watch::Sender<Arc<BTreeSet<String>>>,
) -> io::Result<(Handle, JoinHandle<()>)> {
    let events = relay
        .subscribe()
        .ok_or_else(|| io::Error::other("The resident relay stopped"))?;
    files::create_private_dirs(&reader.run.join("moves"))?;
    let (tx, commands) = mpsc::channel(16);
    let agents = Arc::new(OnceLock::new());
    let ready = Arc::new(tokio::sync::Notify::new());
    let driver = Driver {
        agents: agents.clone(),
        agent_ready: ready.clone(),
        awake: None,
        reader,
        relay,
        engine,
        ownership: ownership.clone(),
        copies: Receiving::default(),
        sending: HashMap::new(),
        preparing: HashMap::new(),
        workers: Default::default(),
        relay_connected: None,
        retry: HashMap::new(),
        logged_stuck: HashSet::new(),
        orphans: HashMap::new(),
        owned: HashSet::new(),
        heard: HashMap::new(),
        looking_since: Instant::now(),
        waiting,
        asked_trash: HashMap::new(),
    };
    Ok((
        Handle(tx, agents, ready, ownership),
        tokio::spawn(driver.run(events, commands)),
    ))
}

struct Sending {
    manifest: Manifest,
    bundle: OutgoingBundle,
    flight: Flight,
    since: Instant,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct RetryClock {
    wall: Millis,
    since: Instant,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RetryState {
    Unsent,
    Sent(RetryClock),
}

// The directory may already have seen a reconnect while this driver
// still has the previous connection's departure queued.
fn lost_check(key: ComputerKey, sent: Option<&RetryState>, departed: Option<(ComputerKey, Instant)>) -> bool {
    matches!((sent, departed), (Some(RetryState::Sent(clock)), Some((peer, at)))
        if peer == key && clock.since <= at)
}

struct Driver {
    agents: Arc<OnceLock<AgentMoves>>,
    agent_ready: Arc<tokio::sync::Notify>,
    awake: Option<(kuvo_os::power::IdleSleepHold, Instant)>,
    reader: Reader,
    relay: RelayHandle,
    relay_connected: Option<bool>,
    engine: Engine,
    ownership: ownership::Handle,
    copies: Receiving,
    sending: HashMap<String, Sending>,
    preparing: HashMap<String, watch::Sender<bool>>,
    workers: tokio::task::JoinSet<(String, io::Result<()>)>,
    retry: HashMap<String, RetryState>,
    logged_stuck: HashSet<String>,
    orphans: HashMap<String, Instant>,
    owned: HashSet<String>,
    heard: HashMap<String, Instant>,
    looking_since: Instant,
    waiting: watch::Sender<Arc<BTreeSet<String>>>,
    asked_trash: HashMap<String, Instant>,
}

impl Driver {
    fn target(&self, lane: bool) -> Result<AgentMoves, kuvo_engine::MoveEngineError> {
        // (Every conversation's the coding agents': an engine one, of another lane, is gone.)
        match lane {
            true => self.agents.get().cloned().ok_or(kuvo_engine::MoveEngineError::Unavailable),
            false => Err(kuvo_engine::MoveEngineError::Unavailable),
        }
    }

    async fn run(
        mut self,
        mut events: broadcast::Receiver<std::sync::Arc<RelayEvent>>,
        mut commands: mpsc::Receiver<Command>,
    ) {
        if let Err(error) = wake_folder::release_orphans(self.run_dir()) {
            eprintln!("Keeping orphaned wake-up holds: {error}");
        }
        let hub = kuvo_os::watch::WatchHub::default();
        let root = self.run_dir().join("moves");
        let mut journals = hub
            .subscribe(
                root.clone(),
                kuvo_os::watch::Options {
                    recursive: false,
                    create: false,
                },
            )
            .await
            .ok();
        let mut facts = kuvo_os::watch::FileSet::new(hub);
        facts.set_targets(
            vec![self.run_dir().join("test-setup-clock.json")],
            vec![(root.join("decisions"), false)],
        );
        let mut engine = self.engine.states();
        let mut view = self.reader.view();
        let mut next = self.recover(None).await;
        loop {
            let mut departed = None;
            let relevant = tokio::select! {
                command = commands.recv() => {
                    match command {
                        Some(Command::Begin { request, result }) => { let _ = result.send(self.begin(request).await); }
                        Some(Command::Cancel { id, result }) => {
                            let cancel = self.preparing.get(&id).cloned();
                            if let Some(cancel) = &cancel { cancel.send_replace(true); }
                            let _ = result.send(cancel);
                        }
                        None => return,
                    }
                    true
                }
                worker = self.workers.join_next(), if !self.workers.is_empty() => {
                    let Some(Ok((id, result))) = worker else {
                        // A worker that panicked left the journal at its last durable phase.
                        self.preparing.retain(|_, cancel| !cancel.is_closed());
                        next = self.recover(None).await;
                        continue;
                    };
                    self.preparing.remove(&id);
                    if let Err(error) = result
                        && let Ok(Some(mut row)) = Journal::read(self.run_dir(), &id)
                        && let Some(key) = decode_exact(&row.peer)
                    {
                        let message = row.failure(error);
                        if let Err(error) = self.fail_source(&self.reader.view(), key, &mut row, message, 409).await {
                            eprintln!("Giving up the move: {error}");
                        }
                    }
                    true
                }
                event = events.recv() => match event {
                    Ok(event) => {
                        let view = self.reader.view();
                        match event.as_ref() {
                            RelayEvent::Mail { key, envelope, .. }
                                if view.roster.member(key).is_some() =>
                            {
                                if let Some(movement) = envelope.0.get("move") {
                                    if let Err(error) = self.receive(&view, *key, movement).await {
                                        eprintln!("Keeping the move: {error}");
                                        moving_failed();
                                        true
                                    } else if matches!(movement["op"].as_str(), Some("part" | "got")) {
                                        // The existing receive path advances the window immediately.
                                        // A part is not a request to scan every transfer journal.
                                        if let Some(id) = movement["id"].as_str()
                                            && let Some(sending) = self.sending.get(id)
                                            && let Some(at) = sending.flight.next_due(Instant::now()) {
                                            earlier(&mut next, at);
                                        }
                                        false
                                    } else { true }
                                } else {
                                    false
                                }
                            }
                            // A quick restart can replace the away observation in the
                            // directory before we read it. The old check lost its peer.
                            RelayEvent::Unreachable { address, received }
                            | RelayEvent::Gone { address, received, .. }
                                if !self.owned.is_empty() => {
                                departed = view.roster.at_address(*address).map(|peer| (peer.key, *received));
                                departed.is_some()
                            }
                            RelayEvent::Connected(_) => {
                                self.relay_connected = Some(true);
                                true
                            }
                            RelayEvent::Disconnected(_) => {
                                self.relay_connected = Some(false);
                                true
                            }
                            _ => false,
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        self.relay_connected = None;
                        true
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                },
                changed = self.reader.changed() => {
                    if changed.is_err() { return; }
                    let current = self.reader.view();
                    let relevant = crate::remote_work::routing_changed(&view, &current)
                        || view.relay_connected != current.relay_connected;
                    view = current;
                    relevant
                }
                _ = self.agent_ready.notified()=>true,
                changed = engine.changed() => if changed.is_err() { return } else { true },
                _ = move_files_changed(&root, &mut journals) => true,
                _ = facts.changed() => true,
                _ = wait_round(next) => true,
            };
            if relevant {
                next = self.recover(departed).await;
            }
        }
    }

    async fn recover(&mut self, departed: Option<(ComputerKey, Instant)>) -> Option<Instant> {
        match self.round(departed).await {
            Ok(next) => next,
            Err(error) => {
                eprintln!("Keeping the move: {error}");
                moving_failed();
                Some(Instant::now() + Duration::from_secs(1))
            }
        }
    }

    fn run_dir(&self) -> &Path {
        self.reader.run.as_ref()
    }

    fn staged(&self, id: &str) -> PathBuf {
        self.run_dir().join("moves").join(id)
    }

    async fn begin(&mut self, request: Request) -> Result<Journal, Refusal> {
        let view = self.reader.view();
        let destination = decode_exact(&request.to).and_then(|key| view.roster.member(&key));
        let Some(here) = view
            .roster
            .here
            .filter(|here| destination.is_some_and(|peer| peer.key != *here))
        else {
            return Err(Refusal::new(
                StatusCode::NOT_FOUND,
                "That computer isn’t one of yours.",
            ));
        };
        if !movable_id(request.kind, &request.id) {
            return Err(gone());
        }
        // A move needs both computers: none is recorded to start once this one is back.
        if !self.is_relay_connected(&view) {
            return Err(Refusal::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "This computer is offline, and a move needs both computers online. Try again once it’s back online.",
            ));
        }
        if let Some(active) = journals(self.run_dir())
            .map_err(|error| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, error.to_string()))?
            .into_iter()
            .find(|r| r.live() && r.covers(&request.id))
        {
            if active.thing == request.id && active.peer == request.to
                && request.agent.as_ref().is_some_and(|ask| ask.ticket == active.id)
            {
                return Ok(active);
            }
            if request.agent.is_none() && active.extra.contains_key("trip")
                && active.peer == request.to
                && request.project
                && active.thing == request.id
                && active.reservation.as_ref().is_none_or(|r| {
                    request.env.is_none_or(|take| take == r.settings.take)
                        && request.env_files.as_ref().is_none_or(|files| *files == r.settings.files)
                        && request.env_identity.as_ref().is_none_or(|id| Some(id) == r.settings.identity.as_ref())
                })
                && active.extra["trip"]["sessions"] == json!(std::iter::once(&request.id)
                    .chain(request.with.iter()).collect::<Vec<_>>())
            {
                return Ok(active);
            }
            return Err(Refusal::new(StatusCode::CONFLICT, MOVING));
        }
        let selected = subject(
            &self.engine,
            self.agents.get(),
            self.run_dir(),
            request.kind,
            &request.id,
        )
        .await?;
        let Subject {
            root,
            name,
            lane,
            model,
            sides,
            in_project: project,
            folder,
            folder_refusal,
        } = selected;
        if let Some(name) = project {
            return Err(Refusal::new(StatusCode::CONFLICT, in_project(&name)));
        }
        if folder.is_some() != request.project
            || folder.is_none() && (!request.with.is_empty() || request.env.is_some())
        {
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                "This session works in a project. It can’t move without its files.",
            ));
        }
        // (Its side chats go with it: what keeps one here keeps it here.)
        let family =
            || std::iter::once(root.as_str()).chain(sides.iter().map(|side| side.id.as_str()));
        if folder.is_none()
            && let Some(reason) =
                background::refusal(self.run_dir(), family(), &name, self.reader.now())
        {
            return Err(Refusal::new(StatusCode::CONFLICT, reason));
        }
        if let Some(odd) = folder_refusal {
            return Err(Refusal::new(StatusCode::CONFLICT, odd.why(&name)));
        }
        // The list may have been drawn from the previous run's announcement. While
        // a new announcement says its worker is starting, give it a brief chance
        // to become ready before reserving any work.
        let mut reader = self.reader.clone();
        let waking = destination.is_some_and(|peer| self.ownership.awaiting_work(&peer.key));
        let accepted = listing::checkpointed(self.run_dir());
        let deadline = Instant::now() + Duration::from_secs(3);
        let view = loop {
            let view = reader.view();
            if waking || !listing::starting_moves(&view, &request.to, accepted, lane) {
                break view;
            }
            let entry = view.announced.get(&request.to);
            if view.reach.peer_is_away(&request.to, entry.and_then(|entry| entry.heard), reader.now()) {
                let name = listing::place_name(listing::name_of(&view.roster, &request.to));
                return Err(Refusal::new(StatusCode::SERVICE_UNAVAILABLE,
                    format!("{name} isn’t connected. Connect to it, then try again.")));
            }
            if !matches!(time::timeout_at(deadline, reader.changed()).await, Ok(Ok(()))) {
                let name = listing::place_name(listing::name_of(&view.roster, &request.to));
                return Err(Refusal::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    listing::still_starting(&name),
                ));
            }
        };
        let destination = decode_exact(&request.to).and_then(|key| view.roster.member(&key));
        if view.roster.here != Some(here) || destination.is_none() {
            return Err(Refusal::new(StatusCode::NOT_FOUND, "That computer isn’t one of yours."));
        }
        if !self.is_relay_connected(&view) {
            return Err(unavailable());
        }
        if (folder.is_some() && !destination.is_some_and(|p| view.advertises(&p.key, super::PROJECTS)))
            || ((request.agent.is_some() || request.selected.is_some()) && !destination.is_some_and(|p| view.advertises(&p.key, super::TOOL_MOVES)))
        {
            let name = listing::place_name(listing::name_of(&view.roster, &request.to));
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                format!("{name} needs a newer version of Kuvo. It updates by itself."),
            ));
        }
        if folder.is_none() && let (Some(port), Some(peer)) = (self.agents.get(), destination) {
            use kuvo_engine::MoveEngineError::UnreadableQueue;
            let sessions = family().map(str::to_owned).collect();
            let accepts = view.advertises(&peer.key, "sign-in.waits");
            if let Err((id, error)) = port.sessions.preflight_waits(sessions, accepts).await {
                let side = sides.iter().find(|side| Some(&side.id) == id.as_ref());
                let message = match (error, side) {
                    (UnreadableQueue(_), Some(side)) => format!(
                        "{} has a waiting message Kuvo couldn’t read. Check its queue before moving {name}.", side.name
                    ),
                    (UnreadableQueue(_), None) => format!(
                        "A message waiting for {name} couldn’t be read. Check the queue before trying again."
                    ),
                    (other, _) => other.to_string(),
                };
                return Err(Refusal::new(StatusCode::CONFLICT, message));
            }
        }
        let scope = self.ownership.scope(&root, None).map_err(|error| {
            Refusal::new(StatusCode::SERVICE_UNAVAILABLE, error.to_string())
        })?;
        let held = scope.held || scope.owner.is_some_and(|owner| !owner.local);
        if held {
            if request.project && !request.with.is_empty() {
                return Err(session_refusal(&root, format!("{name} is changing computers. Try again once it arrives.")));
            }
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                "This record is held while its owner changes.",
            ));
        }
        if let Some(peer) = destination
            && (!listing::supports_moves(&view, &request.to, listing::checkpointed(self.run_dir()))
                || lane && !listing::supports_agent_moves(&view, &request.to))
        {
            let name = listing::plain_name(&peer.name);
            let place = if !view.local_work_admitted() {
                "This computer"
            } else if name.is_empty() {
                "That computer"
            } else {
                &name
            };
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                listing::needs_update(place),
            ));
        }
        if let Some(peer) = destination
            && !sides.is_empty()
            && !view.advertises(&peer.key, SIDE_CHATS_MOVE)
        {
            let place = listing::place_name(Some(&peer.name));
            return Err(Refusal::new(StatusCode::CONFLICT, sides_need_update(&place, &name)));
        }
        let now = self.reader.now();
        if folder.is_none()
            && let Some(reason) = background::refusal(self.run_dir(), family(), &name, now)
        {
            return Err(Refusal::new(StatusCode::CONFLICT, reason));
        }
        // A card answer can be replayed before its first receipt was saved.
        // Reuse its move id, including the stable id of any queued next step.
        let id = if let Some(ask) = &request.agent {
            if !move_id(&ask.ticket).is_some_and(|id| id.len() == 24 && id.bytes().all(|b| b.is_ascii_hexdigit()))
                || ask.then.as_ref().is_some_and(|text| text.is_empty() || text.len() > super::NEXT_BYTES)
            {
                return Err(Refusal::new(StatusCode::BAD_REQUEST, "That move request is incomplete."));
            }
            ask.ticket.clone()
        } else {
            let mut random = [0; 12];
            getrandom::fill(&mut random).map_err(|_| unavailable())?;
            format!("mov_{}", encode(&random).replace(['-', '_'], ""))
        };
        let check = request.project || destination.is_some_and(|peer| view.advertises(&peer.key, "moves.check"));
        let mut row = new_chat_journal(id, request.id, name, encode(&here), request.to, Role::From, now);
        row.kind = Some(request.kind);
        row.sessions.push(root);
        let tool = request.agent.map(|ask| super::ToolMove {
            destination: listing::place_name(destination.map(|peer| peer.name.as_str())),
            own: ask.own,
            direct: ask.direct,
            then: ask.then,
        });
        row.lane = lane;
        row.step = if waking { Some("wake".into()) } else { check.then(|| "check".to_owned()) };
        row.extra.insert("twoComputers".into(), true.into());
        if let Some(model) = model {
            row.extra.insert("model".into(), json!(model));
        }
        if folder.is_none() && !sides.is_empty() {
            row.extra.insert("sides".into(), json!(sides));
        }
        let mut lines = BTreeSet::new();
        let mut settings = super::SettingsChoice {
            take: request.env == Some(true),
            files: request.env_files.unwrap_or_default(),
            identity: request.env_identity,
        };
        let trip = if let Some(folder) = folder {
            let mut sessions = vec![row.thing.clone()];
            let mut titles = vec![row.display_name().to_owned()];
            for id in request.with {
                if sessions.contains(&id) {
                    continue;
                }
                if sessions.len() >= 21 {
                    return Err(Refusal::new(
                        StatusCode::CONFLICT,
                        "Take up to 20 other sessions at once.",
                    ));
                }
                let other = subject(&self.engine, self.agents.get(), self.run_dir(), Kind::Chat, &id).await
                .map_err(|error| match error.status() {
                    StatusCode::NOT_FOUND | StatusCode::CONFLICT => session_refusal(
                        &id, "One of the selected sessions is no longer available in this project.",
                    ),
                    _ => error,
                })?;
                if other.folder.as_ref() != Some(&folder) {
                    return Err(session_refusal(&id, format!("{} works in a different folder.", other.name)));
                }
                titles.push(other.name);
                sessions.push(id);
            }
            let agents = self.agents.get().ok_or_else(unavailable)?;
            let family = agents.carrying.families_with_roots(&sessions).await.map_err(|_| gone())?;
            row.sessions = family.sessions;
            let owners = family.owners;
            lines = family.lines;
            // Keep the selection local. The destination need only say which check failed.
            if sessions.len() > 1 && row.sessions.len() > sessions.len() {
                row.extra.insert("sideRoots".into(), json!(&owners[sessions.len()..]));
            }
            let mut checks = Vec::new();
            for (id, &selected) in row.sessions.iter().zip(&owners).skip(1) {
                let title = &titles[selected];
                let header = agents.sessions.lookup(id).await.map_err(|_| unavailable())?.ok_or_else(|| {
                    session_refusal(&sessions[selected], format!("The conversations in {title} changed. Try again."))
                })?;
                let scope = self.ownership.scope(id, None).map_err(|_| unavailable())?;
                if scope.held || scope.owner.is_some_and(|owner| !owner.local) {
                    return Err(session_refusal(&sessions[selected], format!("{title} is already moving.")));
                }
                checks.push(SideChat { id: id.clone(), model: self::model(&header), name: chat_name(&header) });
            }
            if !checks.is_empty() {
                row.extra.insert("sides".into(), json!(checks));
            }
            let trips = self.engine.project_places().ok_or_else(unavailable)?.trips();
            let home = trips.returning(&folder, &row.peer);
            // Legacy app buttons can mean "use the named settings already
            // approved". Resolve that once here, never in a later copy pass.
            if home { settings.take = false; }
            if !settings.take {
                let look = trips.inspect(&folder, Vec::new()).await.map_err(|e| settings_refusal(e.to_string()))?;
                settings.identity = Some(look.identity);
                if !home && request.env.is_none() && tool.is_none() && look.copying_settings {
                    settings.take = true;
                    settings.files = look.remembered_files;
                }
            }
            let trip = kuvo_engine::ProjectTrip {
                id: row.id.clone(), folder, peer: row.peer.clone(), sessions, env: Some(settings.take), home,
            };
            row.extra.insert("trip".into(), json!(trip));
            // All selected sessions and descendants must pass before freezing settings or pausing.
            let accepts = destination.is_some_and(|peer| view.advertises(&peer.key, "sign-in.waits"));
            if let Err((id, error)) = agents.sessions.preflight_waits(row.sessions.clone(), accepts).await {
                let Some(index) = row.sessions.iter().position(|session| Some(session) == id.as_ref()) else {
                    return Err(Refusal::new(StatusCode::CONFLICT, error.to_string()));
                };
                let message = match error {
                    kuvo_engine::MoveEngineError::UnreadableQueue(_) => {
                        let title = if index == 0 { row.display_name() } else { &checks[index - 1].name };
                        format!("{title} has a waiting message Kuvo couldn’t read. Check its queue before trying again.")
                    }
                    other => other.to_string(),
                };
                let message = row.session_failure(index, message);
                return Err(match row.extra.get("failedSession").and_then(Value::as_str) {
                    Some(id) => session_refusal(id, message),
                    None => Refusal::new(StatusCode::CONFLICT, message),
                });
            }
            if settings.take && (settings.files.is_empty() || settings.files.len() > 20
                || settings.identity.as_deref().is_none_or(str::is_empty))
            {
                return Err(settings_refusal("Choose which local settings files to take."));
            }
            // A missing phase means the approved list has yet to be frozen.
            Some((trips, trip))
        } else { None };
        let unsaved = |error: io::Error| {
            eprintln!("Saving a new move: {error}");
            Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "The move couldn’t be saved on this computer. Try again.")
        };
        let mut waiting = std::collections::BTreeMap::new();
        if lane {
            let agents = self.agents.get().ok_or_else(unavailable)?;
            if trip.is_none() {
                let family = agents.carrying.families_with_roots(&row.sessions).await.map_err(unsaved)?;
                row.sessions = family.sessions;
                lines = family.lines;
            }
            let active = agents.carrying.runs().turns();
            lines.extend(row.sessions.iter().filter(|id| active.contains_key(*id)).cloned());
            waiting = agents.sessions.waiting_order(row.sessions.clone(), lines, |id, input| {
                serde_json::from_str::<kuvo_agents::inbox::Input>(input).map(|input| input.listed(id))
            }).await.map_err(unsaved)?;
            let turns = row.sessions.iter().filter_map(|id| active.get(id).map(|turn| (id, turn)))
                .collect::<std::collections::BTreeMap<_, _>>();
            row.extra.insert("turns".into(), json!(turns));
        }
        row.reservation = Some(super::Reservation { settings, waiting, tool, answer: request.answer });
        if let Some(plan) = request.selected {
            // Staged once, before publishing the journal. An orphaned stage
            // follows the existing cleanup for unreferenced bundles.
            if self.staged(&row.id).try_exists().map_err(unsaved)? {
                return Err(Refusal::new(StatusCode::CONFLICT, MOVING));
            }
            plan.save(self.run_dir(), &mut row).map_err(unsaved)?;
        }
        if !self.reserve(&row).map_err(unsaved)? {
            return Err(Refusal::new(StatusCode::CONFLICT, MOVING));
        }
        if let Some((trips, trip)) = trip {
            if handoff::testing("reserved") { return Ok(row); }
            let choice = &row.reservation.as_ref().expect("source reservation").settings;
            if let Err(error) = trips.freeze(&trip, Some(&choice.files), choice.identity.as_deref()) {
                let key = decode_exact(&row.peer).ok_or_else(unavailable)?;
                self.fail_source(&view, key, &mut row, error.to_string(), 409).await.map_err(unsaved)?;
                return Err(if trip.env == Some(true) && error.kind() == io::ErrorKind::InvalidInput {
                    settings_refusal(error.to_string())
                } else { Refusal::new(StatusCode::CONFLICT, error.to_string()) });
            }
            row.set_phase(self.run_dir(), "copying").map_err(unsaved)?;
        }
        self.owned.insert(row.id.clone());
        Ok(row)
    }

    fn trips(&self) -> io::Result<&dyn kuvo_engine::ProjectTrips> {
        Ok(self.engine.project_places().ok_or(io::ErrorKind::WouldBlock)?.trips())
    }

    /// Keeps a new move, unless another that covers its conversations goes on.
    fn reserve(&self, row: &Journal) -> io::Result<bool> {
        let moves = self.run_dir().join("moves");
        files::create_private_dirs(&moves)?;
        let _guard = try_file_lock(&moves.join(".admission-edit.lock"))?;
        let rows = journals(self.run_dir()).map_err(io::Error::other)?;
        if row.reservation.is_some()
            && (moves.join(format!("{}.outcome.json", row.id)).try_exists()?
                || moves.join("decisions").join(format!("{}.json", row.id)).try_exists()?)
        {
            return Ok(false);
        }
        if rows.iter().any(|other| {
            other.id == row.id
                || other.live()
                    && (other.covers(&row.thing) || row.sessions.iter().any(|id| other.covers(id)))
        }) {
            return Ok(false);
        }
        row.save(self.run_dir())?;
        Ok(true)
    }

    async fn round(&mut self, departed: Option<(ComputerKey, Instant)>) -> io::Result<Option<Instant>> {
        let view = self.reader.view();
        let now = self.reader.now();
        let ticks = Instant::now();
        let mut next = None;
        let rows = journals(self.run_dir()).map_err(io::Error::other)?;
        // Stop renewing if a peer disappears. Its decision can stay on disk for a week.
        let active = rows.iter().any(|row| {
            row.listed() && row.lane && (
                now.saturating_sub(row.started) <= QUIET_BEFORE_SWITCH.as_millis() as Millis
                || self.heard.get(&row.id).is_some_and(|last| last.elapsed() <= QUIET_BEFORE_SWITCH)
                || self.sending.get(&row.id).is_some_and(|sending| sending.since.elapsed() <= QUIET_BEFORE_SWITCH)
            )
        });
        if active {
            if self.awake.as_ref().is_none_or(|(_, until)| ticks >= *until) {
                let mut hold = kuvo_os::power::IdleSleepHold::default();
                hold.update(true);
                self.awake = Some((hold, ticks + RENEW));
            }
            if let Some((_, until)) = &self.awake {
                earlier(&mut next, *until);
            }
        } else {
            self.awake = None;
        }
        if let Err(error) =
            remove_orphaned_bundles(&self.reader.run, &mut self.orphans, Instant::now())
        {
            eprintln!("Removing an orphaned move bundle: {error}");
            earlier(&mut next, ticks + Duration::from_secs(1));
        }
        for since in self.orphans.values() {
            earlier(&mut next, *since + ORPHAN_AFTER + Duration::from_millis(1));
        }
        self.refresh_waiting(&rows);
        if let Some(at) = self.check_trash(&view, &rows).await? {
            earlier(&mut next, at);
        }
        for mut row in rows {
            // (A group chat's move that an earlier Kuvo began: only that one can end it.)
            if row.lane && self.agents.get().is_none() || row.kind == Some(Kind::Group) {
                continue;
            }
            // The agents bind before project storage on startup. Recovering either side
            // during that gap must not turn a saved trip into a failure.
            if row.extra.contains_key("trip") && self.engine.project_places().is_none() {
                earlier(&mut next, ticks + Duration::from_secs(1));
                continue;
            }
            let result = if row.role == Role::From {
                self.source_step(&view, &mut row, departed).await
            } else if row.dropping && row.activation.is_none() {
                self.retry_drop(&view, &mut row, now).await;
                Ok(())
            } else if row.activation.is_some()
                || row.set_up_since.is_some()
                || Receipts::open(self.run_dir())
                    .for_peer(&row.id, &row.peer)
                    .map_err(io::Error::other)?
                    .is_some_and(|decision| {
                        decision.decided == Decided::Dropped && decision.bundle == row.bundle
                    })
            {
                self.resume_destination(&view, &mut row).await
            } else if !row.extra.contains_key("trip") && now.saturating_sub(row.started) > HELD_AT_MOST
                && let Some(peer) = decode_exact(&row.peer)
            {
                self.drop_copy(&view, peer, &mut row, false).await
            } else {
                Ok(())
            };
            if let Err(error) = result {
                eprintln!("Recovering move {}: {error}", row.id);
                if !self.retry.contains_key(&row.id) {
                    earlier(&mut next, Instant::now() + Duration::from_secs(1));
                }
            }
            if super::journal_file(self.run_dir(), &row.id).exists()
                && let Some(at) = self.row_deadline(&view, &row)
            {
                earlier(&mut next, at);
            }
        }
        Ok(next)
    }

    /// A live journal has protocol deadlines, not a periodic round. An unchanged held copy
    /// whose expiry has already been considered waits for the owner's decision or peer event.
    fn row_deadline(&self, view: &View, row: &Journal) -> Option<Instant> {
        let now = self.reader.now();
        let ticks = Instant::now();
        let stamp = |key| row.extra.get(key).and_then(Value::as_i64);
        let mut next = None;
        let mut at = |when: Instant| earlier(&mut next, when);
        let wall =
            |when: Millis| ticks + Duration::from_millis(when.saturating_sub(now).max(1) as u64);
        let connected = self.is_relay_connected(view)
            && decode_exact(&row.peer)
                .and_then(|key| view.roster.member(&key).and_then(|peer| peer.host()))
                .is_some();
        let retry = |every: Millis| match self.retry.get(&row.id) {
            Some(RetryState::Sent(clock)) => clock.since + Duration::from_millis(every as u64),
            // An unsent real step may need another attempt, rather than a periodic scan
            // of all moves while there is no address to send to.
            _ => ticks + Duration::from_secs(1),
        };
        let sending = self.sending.get(&row.id);
        let heard = self
            .heard
            .get(&row.id)
            .copied()
            .unwrap_or(self.looking_since);
        // (By what's shown, not by the time alone: it can come to wait between the look at what
        // waits and this one, with the disk work in between.)
        if !self.waiting.borrow().contains(&row.id) && let Some(delay) = waiting_delay(
            row,
            now,
            sending.map(|s| ticks.saturating_duration_since(s.since)),
            ticks.saturating_duration_since(heard),
        ) {
            at(ticks + delay);
        }
        if row.role == Role::From {
            if !row.live() {
                if row.needs_release() {
                    at(ticks + Duration::from_secs(1));
                }
                if row.step.as_deref() == Some("drop") {
                    if row.extra.get("dropUntilAck") != Some(&Value::Bool(true)) {
                        at(wall(
                            stamp("dropSince")
                                .unwrap_or(row.started)
                                .saturating_add(DROP_AT_MOST + 1),
                        ));
                    }
                    if connected {
                        at(retry(STEP_AGAIN));
                    }
                }
                return next;
            }
            if row.stage == Stage::Finishing {
                at(retry(STEP_AGAIN));
                return next;
            }
            if row.stage == Stage::Switching {
                if connected {
                    at(retry(STEP_AGAIN));
                }
                return next;
            }
            if row.step.as_deref() == Some("wake") {
                at(wall(resume_until(row).saturating_add(1)));
                return next;
            }
            if connected && row.stage == Stage::Holding && self.waits_for_link(row) {
                at(ticks + Duration::from_secs(1));
            }
            if row.extra.contains_key("selection") && row.step.is_none() {
                // Child journals and outcomes wake this driver as they change.
                if let Some(since) = stamp("waitingForChild") {
                    at(wall(since.saturating_add(QUIET_BEFORE_SWITCH.as_millis() as Millis)));
                    if connected && self.engine.project_places().is_none() { at(ticks + Duration::from_secs(1)); }
                }
                return next;
            }
            if !self.owned.contains(&row.id) {
                at(wall(
                    resume_until(row).saturating_add(1),
                ));
            }
            if row.step.as_deref() == Some("check") {
                if self.owned.contains(&row.id) {
                    at(wall(check_until(row)));
                }
                if connected {
                    at(retry(STEP_AGAIN));
                }
                return next;
            }
            if let Some(sending) = sending {
                let step = row.step.as_deref();
                let tries = stamp("tries").unwrap_or_default();
                if step == Some("offer") && tries == 0 && sending.flight.acknowledged() == 0 {
                    at(sending.since + NO_OFFER_ANSWER + Duration::from_millis(1));
                } else if matches!(step, Some("parts" | "arrive"))
                    || step == Some("offer") && tries > 0
                {
                    let last = self.heard.get(&row.id).copied().unwrap_or(sending.since);
                    at(sending.since.max(last) + QUIET_BEFORE_SWITCH + Duration::from_millis(1));
                }
                if connected
                    && step == Some("parts")
                    && let Some(due) = sending.flight.next_due(ticks)
                {
                    at(due);
                }
            }
            if connected && matches!(row.step.as_deref(), Some("offer" | "arrive")) {
                at(retry(STEP_AGAIN));
            }
        } else if row.dropping && row.activation.is_none() {
            let since = stamp("dropSince").unwrap_or(row.started);
            let late = now.saturating_sub(since) > HELD_AT_MOST;
            at(retry(if late { DROP_AGAIN_LATE } else { STEP_AGAIN }));
            if !late {
                at(wall(since.saturating_add(HELD_AT_MOST + 1)));
            }
        } else if row.activation.is_some() {
            // A real interrupted activation must survive a failed local cleanup.
            at(ticks + Duration::from_secs(1));
        } else if row.set_up_since.is_some() {
            if connected {
                at(ticks + Duration::from_secs(1));
            }
        } else {
            let expiry = row.started.saturating_add(HELD_AT_MOST + 1);
            if expiry > now {
                at(wall(expiry));
            }
        }
        next
    }

    async fn retry_drop(&mut self, view: &View, row: &mut Journal, now: Millis) {
        let drop_since = row
            .extra
            .get("dropSince")
            .and_then(Value::as_i64)
            .unwrap_or(row.started);
        let late = now.saturating_sub(drop_since) > HELD_AT_MOST;
        let every = if late { DROP_AGAIN_LATE } else { STEP_AGAIN };
        if self.retry.contains_key(&row.id) && !self.retry_due(row, every) {
            return;
        }
        if let Err(error) = self.resume_destination(view, row).await
            && late
            && self.logged_stuck.insert(row.id.clone())
        {
            eprintln!(
                "kuvo-link: a copy of {} that came here couldn’t be let go of in a week, so it stays held: {error}",
                row.display_name()
            );
        }
    }

    fn refresh_waiting(&mut self, rows: &[Journal]) {
        let ticks = Instant::now();
        let wall = self.reader.now();
        self.heard
            .retain(|_, time| ticks.duration_since(*time) <= QUIET_BEFORE_SWITCH);
        let waiting: BTreeSet<_> = rows
            .iter()
            .filter(|row| {
                let last = self
                    .heard
                    .get(&row.id)
                    .copied()
                    .unwrap_or(self.looking_since);
                let sent = self
                    .sending
                    .get(&row.id)
                    .map(|sending| ticks.duration_since(sending.since));
                waiting_on_peer(row, wall, sent, ticks.duration_since(last))
            })
            .map(|row| row.id.clone())
            .collect();
        self.waiting.send_if_modified(|before| {
            if **before == waiting {
                return false;
            }
            *before = Arc::new(waiting);
            true
        });
    }

    // The relay and the project store are available before the project link is attached.
    // Even a saved first pass will need that link for the final pass after pausing.
    fn waits_for_link(&self, row: &Journal) -> bool {
        row.extra.contains_key("trip") && !row.extra.contains_key("left")
            && !self.engine.project_places().is_some_and(|places| places.transfer_ready())
    }

    /// The parent completes the sandbox wake before starting this list.
    /// A child is an ordinary move with its own ownership decision.
    /// Persist its ticket before starting it and consume the receipt before
    /// advancing. A restart at either boundary cannot start a second copy.
    async fn next_child(&mut self, view: &View, row: &mut Journal) -> io::Result<bool> {
        let plan = batch::Plan::load(self.run_dir(), row)?;
        let index = row.extra.get("cursor").and_then(Value::as_u64).ok_or(io::ErrorKind::InvalidData)? as usize;
        if index > plan.items.len() { return Err(io::ErrorKind::InvalidData.into()); }
        let Some(item) = plan.items.get(index) else {
            batch::finish(row);
            row.extra.insert("progressAt".into(), self.reader.now().into());
            row.save(self.run_dir())?;
            return Ok(true);
        };
        let mut reason = item.why.clone();
        if reason.is_none() {
            let ticket = match row.extra.get("child").and_then(Value::as_str) {
                Some(ticket) => ticket.to_owned(),
                None => {
                    use sha2::{Digest, Sha256};
                    let hash = Sha256::digest(format!("child/{}/{index}", row.id));
                    let ticket = format!("mov_{}", hash[..12].iter().map(|b| format!("{b:02x}")).collect::<String>());
                    row.extra.insert("child".into(), ticket.clone().into());
                    row.extra.insert("movingSession".into(), plan.progress(index).into());
                    row.save(self.run_dir())?;
                    ticket
                }
            };
            if let Some(receipt) = listing::child_receipt(view, self.run_dir(), &ticket)? {
                match receipt["state"].as_str() {
                    Some("done") => {}
                    Some("failed") => reason = Some(receipt["message"].as_str().unwrap_or("The move failed.").to_owned()),
                    _ => return Ok(false),
                }
            } else {
                if !self.is_relay_connected(view) || self.engine.project_places().is_none() && item.project
                    || !decode_exact(&row.peer).is_some_and(|key| view.advertises(&key, super::TOOL_MOVES))
                {
                    let now = self.reader.now();
                    if let Some(since) = row.extra.get("waitingForChild").and_then(Value::as_i64) {
                        if now.saturating_sub(since) >= QUIET_BEFORE_SWITCH.as_millis() as Millis {
                            return Err(io::ErrorKind::TimedOut.into());
                        }
                    } else {
                        row.extra.insert("waitingForChild".into(), now.into());
                        row.save(self.run_dir())?;
                    }
                    return Ok(false);
                }
                if row.extra.shift_remove("waitingForChild").is_some() { row.save(self.run_dir())?; }
                match self.begin(Request::child(item, ticket, row.peer.clone())).await {
                    Ok(_) => return Ok(false),
                    Err(error) => reason = Some(batch::words(error).await),
                }
            }
        }
        batch::record(row, index, item, reason.as_deref());
        row.extra.insert("progressAt".into(), self.reader.now().into());
        row.save(self.run_dir())?;
        Ok(false)
    }

    async fn source_step(&mut self, view: &View, row: &mut Journal, departed: Option<(ComputerKey, Instant)>) -> io::Result<()> {
        let now = self.reader.now();
        let Some(key) = decode_exact(&row.peer) else {
            return Ok(());
        };
        if self.preparing.contains_key(&row.id) {
            return Ok(());
        }
        if let Some(give_up) = row.extra.get("givingUp") {
            let reason = give_up.as_str().ok_or(io::ErrorKind::InvalidData)?.to_owned();
            return self.fail_source(view, key, row, reason, 409).await;
        }
        if !row.live() {
            return self.settle_failure(view, key, row).await;
        }
        if row.extra.contains_key("trip") && !row.stage.switched() && row.cancelled(self.run_dir())
        {
            return self
                .fail_source(view, key, row, "The session stayed here.".into(), 409)
                .await;
        }
        if row.stage == Stage::Finishing {
            if self.retry.contains_key(&row.id) && !self.retry_due(row, STEP_AGAIN) {
                return Ok(());
            }
            return self.finish(row).await;
        }
        if row.stage == Stage::Switching {
            if row.extra.contains_key("trip") && handoff::testing("starting") { return Ok(()); }
            if row.extra.contains_key("trip") && !self.owned.contains(&row.id) && self.is_relay_connected(view) {
                self.mark_unsent(row);
                self.owned.insert(row.id.clone());
            }
            let op = if row.bundle.generation.is_some() {
                "switch"
            } else {
                "decision?"
            };
            if self.is_relay_connected(view) && self.retry_ready(row, STEP_AGAIN) {
                if self
                    .tell(view, key, row, op, json!({"safeSwitch":true}))
                    .await
                {
                    row.step = Some("switch".into());
                    row.extra.insert("sentAt".into(), now.into());
                    row.extra.shift_remove("againAt");
                    row.save(self.run_dir())?;
                    self.mark_retry(row);
                } else {
                    self.mark_unsent(row);
                }
            }
            return Ok(());
        }
        // Saving a self-move's answer can itself fail on every retry.
        // Bound preparation even before the first wake or check is sent.
        let waking = row.step.as_deref() == Some("wake");
        let answering = row.reservation.as_ref().is_some_and(|r| r.answer.is_some());
        if (waking || answering) && now > resume_until(row) {
            return self.fail_source(view, key, row, preparation_timeout(self.run_dir(), row), 409).await;
        }
        if let Some(reservation) = &row.reservation
            && let Some(trip) = row.extra.get("trip")
            && !row.extra.contains_key("phase")
        {
            if handoff::testing("reserved") { return Ok(()); }
            let choice = &reservation.settings;
            let trip = serde_json::from_value(trip.clone())?;
            if let Err(error) = self.trips()?.freeze(&trip, Some(&choice.files), choice.identity.as_deref()) {
                return self.fail_source(view, key, row, error.to_string(), 409).await;
            }
            row.set_phase(self.run_dir(), "copying")?;
        }
        // A self-move takes its answer with it. The journal already owns
        // the line, so redoing this write after a crash cannot start a turn.
        if let Some(answer) = row.reservation.as_ref().and_then(|r| r.answer.as_ref()) {
            let agents = self.target(row.lane).map_err(io::Error::other)?;
            agents.sessions.move_answer(root_of(row), &row.id, &answer.line, &answer.card).await?;
            row.reservation.as_mut().expect("reserved").answer = None;
            row.save(self.run_dir())?;
        }
        if waking {
            if !self.is_relay_connected(view) { return Ok(()); }
            // No command or activation is blocked on the broker. On restart
            // join the outstanding wake or observe the already awake owner.
            let needs: &[&str] = match row.kind {
                Some(Kind::Chat) if row.extra.contains_key("trip") => &["moves", "moves.agents", super::PROJECTS],
                Some(Kind::Chat) => &["moves"],
                _ => &["moves", "moves.agents"],
            };
            let ownership = self.ownership.clone();
            let reader = self.reader.clone();
            let mut job = row.clone();
            let (cancel, mut stop) = watch::channel(false);
            self.preparing.insert(row.id.clone(), cancel);
            self.workers.spawn(async move {
                let result = tokio::select! {
                    _ = stop.changed() => Err(io::Error::other("The session stayed here.")),
                    ready = ownership.before_work(key, needs) => ready.map_err(io::Error::other).and_then(|_| {
                        let check = job.extra.contains_key("trip") || reader.view().advertises(&key, "moves.check");
                        job.step = check.then(|| "check".into());
                        job.save(&reader.run)
                    }),
                };
                (job.id, result)
            });
            return Ok(());
        }
        if row.extra.contains_key("selection") && row.step.is_none() && row.stage == Stage::Holding {
            match self.next_child(view, row).await {
                Ok(false) => return Ok(()),
                Ok(true) => {}
                Err(error) => {
                    // Never guess which child ran. Its own journal, if already
                    // started, still owns the decision for that session.
                    let why = if error.kind() == io::ErrorKind::TimedOut {
                        "The destination didn’t come back in time."
                    } else {
                        "Kuvo couldn’t read the selected moves."
                    };
                    return self.fail_source(view, key, row, format!("{why} The bot stayed here. Check where its sessions are."), 409).await;
                }
            }
        }
        if row.extra.contains_key("trip") && now > resume_until(row) {
            return self.fail_source(view, key, row, preparation_timeout(self.run_dir(), row), 409).await;
        }
        if !self.owned.contains(&row.id) {
            if !row.lane || now > resume_until(row) {
                let reason = preparation_timeout(self.run_dir(), row);
                return self.fail_source(view, key, row, reason, 409).await;
            }
            if !self.is_relay_connected(view) {
                return Ok(());
            }
            // After a restart the relay can connect before its first directory update.
            // Let the peer announce the transfer protocol before opening the folder link.
            if row.extra.contains_key("trip") && (!view.relay_connected
                || !view.advertises(&key, super::PROJECTS)
                || !view.advertises(&key, crate::project_link::FEATURE)
                || view.reach.away_since(&row.peer).is_some())
            {
                return Ok(());
            }
            if row.stage == Stage::Copying {
                if let Some(sending) = self.reopen(row).await? {
                    // Re-offer the exact generation. Only the receiver knows which
                    // parts survived. An older receiver accepts it and asks for all.
                    self.step(row, "offer")?;
                    self.sending.insert(row.id.clone(), sending);
                    self.mark_unsent(row);
                } else {
                    // The conversation is still fenced here. Pack it again under
                    // a new generation so old acknowledgements cannot advance it.
                    row.stage = Stage::Holding;
                    row.step = None;
                    row.save(self.run_dir())?;
                }
            }
            self.owned.insert(row.id.clone());
            row.extra.shift_remove("sentAt");
            row.extra.shift_remove("againAt");
        }
        if row.step.as_deref() == Some("check") {
            if now >= check_until(row) || view.away(&key)
                || lost_check(key, self.retry.get(&row.id), departed)
            {
                let place = listing::place_name(listing::name_of(&view.roster, &row.peer));
                return self
                    .fail_source(
                        view,
                        key,
                        row,
                        format!("{place} isn’t connected. Connect to it, then try again."),
                        503,
                    )
                    .await;
            }
            if self.is_relay_connected(view) && self.retry_ready(row, STEP_AGAIN) {
                let mut check = json!({"kind":row.kind,"name":row.name});
                if row.lane {
                    check_lane(&mut check, view.advertises(&key, "sign-in.waits"));
                    if row.extra.contains_key("trip") { check["project"] = true.into(); }
                }
                if let Some(model) = row.extra.get("model") {
                    check["model"] = model.clone();
                }
                if let Some(sides) = row.extra.get("sides") {
                    check["sides"] = sides.clone();
                }
                let since = Instant::now();
                if self.tell(view, key, row, "check", check).await {
                    if !row.extra.contains_key("checkSent") {
                        row.extra.insert("checkSent".into(), now.into());
                        row.save(self.run_dir())?;
                    }
                    self.retry.insert(row.id.clone(), RetryState::Sent(RetryClock { wall: now, since }));
                } else {
                    self.mark_unsent(row);
                }
            }
        } else if row.stage == Stage::Holding {
            let trip = row.extra.get("trip").filter(|_| !row.extra.contains_key("left"));
            // A project has already settled the family in its final pass.
            let pause = !row.extra.contains_key("trip")
                && row.reservation.as_ref().and_then(|r| r.tool.as_ref())
                .map_or_else(|| row.extra.contains_key("pauseForMove"), |tool| !tool.own)
                && !row.extra.contains_key("pausedForMove");
            if trip.is_some() || pause {
                if trip.is_some() && self.waits_for_link(row) { return Ok(()); }
                let trip = trip.cloned().map(serde_json::from_value).transpose()?;
                let (cancel, stop) = watch::channel(false);
                let agents = self.agents.get().cloned().ok_or(io::ErrorKind::WouldBlock)?;
                let reader = self.reader.clone();
                let engine = self.engine.clone();
                let mut job = row.clone();
                self.preparing.insert(row.id.clone(), cancel);
                self.workers.spawn(async move {
                    let result = match trip {
                        Some(trip) => handoff::prepare(&reader, &engine, &agents, &mut job, trip, stop).await,
                        None => handoff::pause_conversation(&reader, &agents, &mut job, stop).await,
                    };
                    (job.id, result)
                });
                return Ok(());
            }
            let message = match time::timeout(PREPARE_AT_MOST, self.pack(view, row)).await {
                Ok(Ok(())) => {
                    self.offer(view, key, row).await;
                    return Ok(());
                }
                Ok(Err(error)) => row.failure(error),
                Err(_) => preparation_timeout(self.run_dir(), row),
            };
            return self.fail_source(view, key, row, message, 409).await;
        } else {
            let step = row.step.as_deref();
            let tries = row
                .extra
                .get("tries")
                .and_then(Value::as_u64)
                .unwrap_or_default();
            if let Some(sending) = self.sending.get(&row.id) {
                let place = listing::place_name(listing::name_of(&view.roster, &row.peer));
                let no_answer = step == Some("offer")
                    && tries == 0
                    && sending.since.elapsed() > NO_OFFER_ANSWER
                    && sending.flight.acknowledged() == 0;
                let quiet = (matches!(step, Some("parts" | "arrive"))
                    || step == Some("offer") && tries > 0)
                    && sending.since.elapsed() > QUIET_BEFORE_SWITCH
                    && self
                        .heard
                        .get(&row.id)
                        .is_none_or(|last| last.elapsed() > QUIET_BEFORE_SWITCH);
                if no_answer || quiet {
                    let message = if no_answer {
                        format!("{place} isn’t connected. Connect to it, then try again.")
                    } else {
                        format!(
                            "{place} stopped answering, so {} stayed here. Try again once it’s back.",
                            row.display_name()
                        )
                    };
                    return self.fail_source(view, key, row, message, 503).await;
                }
            }
            match row.step.as_deref() {
                Some("offer")
                    if self.is_relay_connected(view) && self.retry_ready(row, STEP_AGAIN) =>
                {
                    if self.offer(view, key, row).await {
                        row.extra.insert("againAt".into(), now.into());
                        row.save(self.run_dir())?;
                    }
                }
                Some("parts") => self.send_parts(view, key, row).await?,
                Some("arrive")
                    if self.is_relay_connected(view) && self.retry_ready(row, STEP_AGAIN) =>
                {
                    if self.tell(view, key, row, "arrive", json!({})).await {
                        row.extra.insert("againAt".into(), now.into());
                        row.save(self.run_dir())?;
                        self.mark_retry(row);
                    } else {
                        self.mark_unsent(row);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    async fn receive(&mut self, view: &View, key: ComputerKey, given: &Value) -> io::Result<()> {
        let Some(id) = given["id"]
            .as_str()
            .filter(|id| move_id(id).is_some_and(|tail| tail.len() <= 40))
        else {
            return Ok(());
        };
        let Some(op) = given["op"].as_str() else {
            return Ok(());
        };
        let peer = encode(&key);
        match op {
            "ran" => {
                if let Some(at) = given["at"].as_i64() {
                    left::note_ran(self.run_dir(), id, &peer, at)?;
                }
                return Ok(());
            }
            "ran?" => {
                if let Some(session) = given["session"].as_str().filter(|id| session_id(id)) {
                    self.report_run(view, key, id, session, given["lane"] == true)
                        .await?;
                }
                return Ok(());
            }
            _ => {}
        }
        let stored = Journal::read(self.run_dir(), id)?;
        if stored.is_none() && matches!(op, "check" | "offer") && !view.work_admitted(&peer) {
            return Ok(());
        }
        if op != "offer" && stored.as_ref().is_some_and(|row| row.peer != peer) {
            return Ok(());
        }
        if stored
            .as_ref()
            .is_some_and(|row| row.peer == peer && (op == "checked" || row.bundle.matches(given)))
        {
            self.heard.insert(id.into(), Instant::now());
            self.waiting.send_if_modified(|waiting| {
                waiting.contains(id) && Arc::make_mut(waiting).remove(id)
            });
        }
        if op == "check" {
            let answer = match self.check_destination(view, given).await {
                Ok(checked) => checked,
                Err(message) => json!({"ok":false,"message":message}),
            };
            self.wire(view, key, id, &Bundle::default(), "checked", answer)
                .await;
            return Ok(());
        }
        if op == "drop" && given["project"] == true && stored.is_none() {
            // The project can have arrived before any conversation was offered. Remember
            // giving it up even then, so a late offer can never reopen the trip.
            let receipts = Receipts::open(self.run_dir());
            let bundle = Bundle {
                generation: given["generation"].as_u64(),
                hash: given["hash"].as_str().map(str::to_owned),
            };
            if !receipts.is_decided(id).map_err(io::Error::other)? {
                receipts.record(id, &Decision {
                    accepted: None,
                    decided: Decided::Dropped, at: self.reader.now(), bundle: bundle.clone(),
                    peer: Some(peer.clone()), payloads: None, last: None,
                }, &[]).map_err(io::Error::other)?;
            }
            if receipts.for_peer(id, &peer).map_err(io::Error::other)?.is_some_and(|d| d.decided == Decided::Dropped) {
                self.trips()?.settle(&peer, id, false, None)?;
                self.wire(view, key, id, &bundle, "dropped", json!({"neverSwitched":true})).await;
                return Ok(());
            }
        }
        if op == "offer" {
            return self.accept_offer(view, key, given, id, stored).await;
        }
        let Some(mut row) = stored else {
            if op == "arrive" {
                let bundle = Bundle {
                    generation: given["generation"].as_u64(),
                    hash: given["hash"].as_str().map(str::to_owned),
                };
                self.wire(
                    view,
                    key,
                    id,
                    &bundle,
                    "failed",
                    json!({"message":self.could_not_set_up(view)}),
                )
                .await;
                return Ok(());
            }
            return self.replay(view, key, &peer, given).await;
        };
        if row.role == Role::From && row.live() && !row.stage.switched() && row.cancelled(self.run_dir()) {
            return Ok(());
        }
        if op == "drop" && given["project"] == true && row.role == Role::To
            && row.extra.contains_key("trip") && row.activation.is_none()
        {
            return self.drop_copy(view, key, &mut row, true).await;
        }
        if op != "checked" && !row.bundle.matches(given) {
            return Ok(());
        }
        if row.role == Role::To {
            return self.destination_mail(view, key, &mut row, op, given).await;
        }
        if !row.live() {
            if op == "dropped" && row.step.as_deref() == Some("drop") {
                if row.needs_release() {
                    row.step = Some("done".into());
                    row.save(self.run_dir())?;
                } else {
                    self.retire_memory(&row.id);
                    handoff::remove_completed(self.run_dir(), &row)?;
                }
            }
            return Ok(());
        }
        match op {
            "checked" if row.stage == Stage::Holding && row.step.as_deref() == Some("check") => {
                if given["ok"] != true {
                    let message = given["message"]
                        .as_str()
                        .unwrap_or("The other computer couldn’t take this conversation.")
                        .to_owned();
                    let message = match given["index"].as_u64().and_then(|i| usize::try_from(i).ok()) {
                        Some(index) => row.session_failure(index, message),
                        None => message,
                    };
                    return self.fail_source(view, key, &mut row, message, 409).await;
                }
                // Earlier destinations report a substitution only for the root.
                // For a different side-chat account require its own confirmation
                // from that computer's existing account list as well.
                if row.lane && (given["note"].is_string() || !view.advertises(&key, "sign-in.waits")
                    && !side_accounts_match(view, key, &row))
                {
                    let place = listing::place_name(listing::name_of(&view.roster, &row.peer));
                    let why = format!("Sign in to the same account on {place} before moving this conversation.");
                    return self.fail_source(view, key, &mut row, why, 409).await;
                }
                row.note = given["note"].as_str().map(str::to_owned);
                row.step = None;
                row.save(self.run_dir())?;
                self.source_step(view, &mut row, None).await?;
            }
            "ready" if row.step.as_deref() == Some("offer") && self.sending.contains_key(id) => {
                if given["safeSwitch"] != true
                    || (row.verify_payloads && given["verifyPayloads"] != true)
                    || (row.extra.get("typedAttachmentPaths") == Some(&Value::Bool(true))
                        && given["typedAttachmentPaths"] != true)
                {
                    return self
                        .fail_source(
                            view,
                            key,
                            &mut row,
                            "The computer it’s moving to needs a newer version of Kuvo for this move. It updates by itself: try the move again once it has."
                                .into(),
                            409,
                        )
                        .await;
                }
                row.extra.insert("safeSwitch".into(), true.into());
                let sending = self.sending.get_mut(id).expect("checked above");
                sending.since = Instant::now();
                if let Some(parts) = given["received"].as_u64() {
                    sending.flight.resume(parts);
                    row.sent = Some(row.size.unwrap_or_default().min(sending.flight.acknowledged() as u64 * PART_BYTES));
                }
                if sending.flight.complete() {
                    self.step(&mut row, "arrive")?;
                    self.mark_unsent(&row);
                    return Ok(());
                }
                self.step(&mut row, "parts")?;
                self.send_parts(view, key, &row).await?;
            }
            "got" if row.step.as_deref() == Some("parts") => {
                let Some(index) = index(given) else {
                    return Ok(());
                };
                let Some(sending) = self.sending.get_mut(id) else {
                    return Ok(());
                };
                if !sending.flight.acknowledge(index) {
                    return Ok(());
                }
                let size = row.size.unwrap_or_default();
                if sending.flight.complete() {
                    sending.since = Instant::now();
                    row.sent = Some(size);
                    self.step(&mut row, "arrive")?;
                    self.mark_retry(&row);
                } else {
                    if sending.flight.acknowledged().is_multiple_of(32) {
                        row.extra.insert("progressAt".into(), self.reader.now().into());
                        row.sent =
                            Some(size.min(sending.flight.acknowledged() as u64 * PART_BYTES));
                        row.save(self.run_dir())?;
                    }
                    self.send_parts(view, key, &row).await?;
                }
            }
            "arrived"
                if row.stage == Stage::Copying
                    && row.extra.get("safeSwitch") == Some(&Value::Bool(true)) =>
            {
                if (row.lane
                    && (row.digest.is_none() || row.digest.as_deref() != given["digest"].as_str()))
                    || (row.verify_payloads && given["verifiedPayloads"] != true)
                    || (row.extra.get("typedAttachmentPaths") == Some(&Value::Bool(true))
                        && given["typedAttachmentPaths"] != true)
                {
                    return self
                        .fail_source(
                            view,
                            key,
                            &mut row,
                            "The destination could not verify the move’s files.".into(),
                            409,
                        )
                        .await;
                }
                if let Err(error) = self.switch(view, key, &mut row).await {
                    if row.stage == Stage::Switching {
                        return Err(error);
                    }
                    let message = row.failure(error);
                    return self.fail_source(view, key, &mut row, message, 409).await;
                }
            }
            "refused" | "failed" if row.stage == Stage::Copying => {
                let message = given["message"]
                    .as_str()
                    .unwrap_or("It couldn’t go there.")
                    .to_owned();
                self.fail_source(view, key, &mut row, message, 409).await?;
            }
            "switched"
                if row.stage.switched()
                    && (!row.verify_payloads || given["verifiedPayloads"] == true) =>
            {
                if given["verifiedPayloads"] == true {
                    row.extra.insert("verifiedPayloads".into(), true.into());
                }
                if row.extra.contains_key("trip") && given["accepted"].as_str() == Some(&row.id) {
                    self.trips()?.accepted(&row.peer, &row.id)?;
                }
                self.finish(&mut row).await?;
            }
            "dropped"
                if row.stage == Stage::Switching
                    && given["neverSwitched"] == true
                    && (row.extra.get("twoComputers") == Some(&Value::Bool(true))
                        || !listing::checkpointed(self.run_dir())) =>
            {
                let reason = format!(
                    "{} couldn’t be set up there, so it stayed here. Try again.",
                    row.display_name()
                );
                self.fail_source(view, key, &mut row, reason, 409).await?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Why the computer `row` goes to can't take what `feature` says it can (none: it can): it's
    /// still starting, or its Kuvo is too old.
    fn lacking(&self, view: &View, row: &Journal, feature: &str) -> Option<String> {
        if view
            .announced
            .get(&row.peer)
            .and_then(|entry| entry.features.as_ref())
            .is_some_and(|features| features.iter().any(|name| name == feature))
        {
            return None;
        }
        let place = listing::place_name(listing::name_of(&view.roster, &row.peer));
        let checkpointed = listing::checkpointed(self.run_dir());
        Some(if listing::starting_moves(view, &row.peer, checkpointed, row.lane) {
            listing::still_starting(&place)
        } else {
            listing::needs_update(&place)
        })
    }

    async fn reopen(&self, row: &Journal) -> io::Result<Option<Sending>> {
        let path = self.staged(&row.id).join("bundle.tgz");
        let (Some(expected), Some(length), Some(_)) = (row.bundle.hash.clone(), row.size, row.bundle.generation) else {
            return Ok(None);
        };
        tokio::task::spawn_blocking(move || {
            let (size, hash) = match BundleSize::measure(&path) {
                Ok(measured) => measured,
                Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::InvalidData | io::ErrorKind::FileTooLarge) => return Ok(None),
                Err(error) => return Err(error),
            };
            if size != length || hash != expected {
                return Ok(None);
            }
            let bytes = BundleSize::new(size, &hash)?;
            Ok(Some(Sending {
                manifest: archive::read_manifest(&path).map_err(io::Error::other)?,
                bundle: OutgoingBundle::open(&path, bytes.clone())?,
                flight: Flight::new(&bytes),
                since: Instant::now(),
            }))
        }).await?
    }

    async fn pack(&mut self, view: &View, row: &mut Journal) -> io::Result<()> {
        let trip = row
            .extra
            .get("trip")
            .cloned()
            .map(serde_json::from_value::<kuvo_engine::ProjectTrip>)
            .transpose()?;
        if trip.is_none() {
            wake_folder::hold(self.run_dir(), row, self.reader.now())?;
        }
        let agents = self.target(row.lane).map_err(io::Error::other)?;
        agents.sessions
            .settle(&row.sessions)
            .await
            .map_err(io::Error::other)?;
        self.check_background(row)?;
        let roots = row.roots()?;
        if trip.is_none() {
            agents.sessions.prepare(root_of(row)).await.map_err(io::Error::other)?;
        }
        let ids = if trip.is_some() {
            row.sessions.clone()
        } else {
            let carry = &agents.carrying;
            // (A side chat started since the move was asked for goes too, where it can.)
            let takes_sides = view
                .announced
                .get(&row.peer)
                .and_then(|entry| entry.features.as_ref())
                .is_some_and(|features| features.iter().any(|feature| feature == SIDE_CHATS_MOVE));
            let sides = carry.sides(root_of(row)).await?;
            if !takes_sides && !sides.is_empty() {
                let place = listing::place_name(listing::name_of(&view.roster, &row.peer));
                return Err(io::Error::other(sides_need_update(&place, row.display_name())));
            }
            // (One started since the other computer checked them hasn't been checked there.)
            let checked = row.extra.get("sides").and_then(Value::as_array).into_iter().flatten()
                .filter_map(|side| side["id"].as_str())
                .collect::<HashSet<_>>();
            if sides.iter().any(|side| !checked.contains(side.as_str())) {
                return Err(io::Error::other(format!(
                    "A side chat was started beside {} as it was getting ready to move, so it stayed here. Try again.",
                    row.display_name()
                )));
            }
            carry.family(root_of(row)).await?
        };
        let discovered = ids.iter().any(|id| !row.sessions.contains(id));
        // The reservation already fences the original family. Extend the
        // fence before settling any conversations that have since joined it.
        if row.sessions != ids {
            row.sessions = ids;
            row.save(self.run_dir())?;
        }
        agents.sessions
            .settle(&row.sessions)
            .await
            .map_err(io::Error::other)?;
        if discovered {
            self.check_background(row)?;
        }
        if trip.is_none() && row.reservation.is_some() {
            handoff::reconcile(&agents, row).await?;
        }
        // Stop and Hold can settle a working source. Close that admission
        // before packing and wait for any request that already entered.
        row.extra.insert("queueSettled".into(), true.into());
        row.save(self.run_dir())?;
        agents.sessions
            .settle(&row.sessions)
            .await
            .map_err(io::Error::other)?;
        // Include side chats and messages added since the initial check.
        let accepts = decode_exact(&row.peer).is_some_and(|key| view.advertises(&key, "sign-in.waits"));
        row.check_waits(&agents, accepts).await?;
        // What Claude Code saved here for a bot goes with it: before its folder and conversations
        // are packed, and while nothing of it runs.
        if row.kind == Some(Kind::Bot) {
            let home = self.run_dir().parent().expect("resident has a home").to_owned();
            let id = row.thing.clone();
            tokio::task::spawn_blocking(move || {
                kuvo_agents::bot_memory::bring_over_leaving(&home, &id);
            })
            .await
            .map_err(io::Error::other)?;
        }
        let queues = snapshot(&agents, row).await?;
        let carried = {
            let carry = &agents.carrying;
            let path = self.staged(&row.id).join("carry");
            files::remove_tree_synced(&path)?;
            let source = view.roster.here.as_ref().map(|key| encode(key));
            let packed = carry
                .pack_roots(
                    &roots,
                    &path,
                    true,
                    MAX_BUNDLE_BYTES,
                    source.as_deref(),
                )
                .await?;
            if packed.sessions != row.sessions {
                return Err(io::Error::other(
                    "Its conversations changed during the move.",
                ));
            }
            // These describe this particular bundle. Publish them with its
            // generation and hash in stage_manifest, before the first offer.
            row.digest = Some(packed.digest);
            row.left_of = packed.left;
            path
        };
        let notes = session_notes::pack(self.run_dir(), &row.sessions)?;
        if notes.is_some()
            && let Some(why) = self.lacking(view, row, "data.session-notes")
        {
            return Err(io::Error::other(why));
        }
        let setup = self
            .ownership
            .scope(root_of(row), None)
            .map_err(io::Error::other)?
            .setup;
        let evidence_refused = self.lacking(view, row, "data.forward-evidence");
        let home = self.run_dir().parent().expect("resident has a home");
        let location = if let Some(t) = &trip {
            t.folder.clone()
        } else if row.kind == Some(Kind::Bot) {
            home.join("bots").join(&row.thing)
        } else {
            chats_dir(home)
        };
        wake_folder::carry(self.run_dir(), row)?;
        let wake = wake_folder::original(self.run_dir(), row)?;
        let mut manifest = Manifest {
            kind: row.kind.unwrap_or(Kind::Chat),
            thing: row.thing.clone(),
            name: row.display_name().into(),
            exports: vec![],
            queues: (!queues.is_empty()).then_some(queues),
            session_files: None,
            was_paused: Some(row.extra.get("wasPaused") == Some(&Value::Bool(true))),
            was: Some(Origin {
                place: view.roster.name.clone(),
                folder: location.to_str().map(str::to_owned),
            }),
            folder: wake.as_ref().map(|_| row.thing.clone()),
            lane: Some(Lane {
                sessions: row.sessions.clone(),
                root: root_of(row).to_owned(),
            }),
            decided: None,
            work_queue: None,
            forward_evidence: None,
            session_notes: notes,
            extra: Default::default(),
        };
        if let Some(summary) = row.extra.get("companions") {
            manifest.extra.insert("companions".into(), summary.clone());
        }
        if row.reservation.as_ref().and_then(|r| r.tool.as_ref()).is_some_and(|tool| tool.direct)
            || row.extra.contains_key("direct")
        {
            manifest.extra.insert("direct".into(), true.into());
        }
        if let Some(t) = &trip {
            manifest.extra.insert(
                "trip".into(),
                json!({"id":t.id,"home":t.home,"roots":roots,"pass":row.extra.get("projectPass"),"left":row.extra.get("left"),"stops":row.extra.get("stops"),"wakes":wake_folder::pack_trip(self.run_dir(),row)?}),
            );
        }
        self.stage_manifest(row, manifest, carried, wake, setup, evidence_refused)
            .await
    }

    async fn stage_manifest(
        &mut self,
        row: &mut Journal,
        mut manifest: Manifest,
        carried: PathBuf,
        wake: Option<PathBuf>,
        setup: Option<String>,
        evidence_refused: Option<String>,
    ) -> io::Result<()> {
        let directory = self.staged(&row.id);
        let home = self
            .run_dir()
            .parent()
            .expect("resident has a home")
            .to_owned();
        let id = row.id.clone();
        let move_name = row.display_name().to_owned();
        let sessions = row.sessions.clone();
        let run = self.reader.run.clone();
        let trip = row.extra.get("trip").cloned().map(serde_json::from_value).transpose()?;
        let places = self.engine.project_places().cloned();
        let packed = tokio::task::spawn_blocking(move || {
            (|| {
                let stage = directory.join("sending-files");
                let path = directory.join("bundle.tgz");
                files::remove_tree_synced(&stage)?;
                let mut queues = manifest.queues.take().unwrap_or_default();
                let packed = (|| {
                    let mut records = carry_records(&carried, &sessions)?;
                    let payloads = session_files::stage(
                        &home,
                        &id,
                        &sessions,
                        &mut records,
                        &mut queues,
                        &stage,
                        MAX_BUNDLE_BYTES,
                    )?;
                    let evidence = forward_evidence::pack(&run, setup.as_deref(), &sessions)?;
                    manifest.forward_evidence = evidence.entries;
                    if manifest.forward_evidence.is_some() && let Some(why) = evidence_refused {
                        return Err(io::Error::other(why));
                    }
                    manifest.queues = (!queues.is_empty()).then_some(queues);
                    manifest.session_files = Some(payloads);
                    if let Some(trip) = trip {
                        places.ok_or(io::ErrorKind::WouldBlock)?.trips().bundle(&trip, &carried)?;
                    }
                    let proof = archive::write_chat(&path, &manifest, Some(&stage), wake.as_deref(), Some(&carried))
                        .map_err(|error| match error {
                            archive::Error::TooLarge => io::ErrorKind::FileTooLarge.into(),
                            archive::Error::Archive(error) => {
                                if let Some(odd)=error.get_ref().and_then(|source|source.downcast_ref::<super::wake_archive::Odd>()) {
                                    io::Error::new(io::ErrorKind::InvalidData,odd.why(&move_name))
                                } else {io::Error::other(archive::Error::Archive(error))}
                            }
                            other => io::Error::other(other),
                        })?;
                    Ok::<_, io::Error>((evidence.cut_off, proof))
                })();
                let cleaned = files::remove_tree_synced(&stage);
                let (cut_off, proof) = packed?;
                cleaned?;
                let (size, hash) = BundleSize::measure(&path)?;
                Ok::<_, io::Error>((manifest, path, size, hash, cut_off, proof))
            })()
        })
        .await?;
        let (manifest, path, size, hash, cut_off, proof) = packed.map_err(|error| {
            if error.kind() == io::ErrorKind::FileTooLarge {
                io::Error::new(error.kind(), too_large(row.display_name()))
            } else {
                error
            }
        })?;
        if let Some(proof) = proof {
            row.extra.insert("botProof".into(), proof.into());
        }
        let identity = row.bundle.generation.map_or(1, |generation| generation + 1);
        let bytes = BundleSize::new(size, &hash)?;
        let now = Instant::now();
        let sender = Sending {
            manifest,
            bundle: OutgoingBundle::open(&path, bytes.clone())?,
            flight: Flight::new(&bytes),
            since: now,
        };
        row.bundle = Bundle {
            generation: Some(identity),
            hash: Some(hash),
        };
        row.size = Some(size);
        let session_files = sender
            .manifest
            .session_files
            .as_ref()
            .is_some_and(|files| !files.is_empty());
        row.verify_payloads = session_files;
        if session_files {
            row.extra.insert("typedAttachmentPaths".into(), true.into());
        } else {
            row.extra.shift_remove("typedAttachmentPaths");
        }
        // (Packed again, it's said once.)
        if cut_off && !row.note.as_deref().is_some_and(|note| note.contains(forward_evidence::CUT_OFF)) {
            let words = row.note.take().filter(|note| !note.is_empty()).into_iter().chain([forward_evidence::CUT_OFF.to_owned()]);
            row.note = Some(words.collect::<Vec<_>>().join(" "));
        }
        row.sent = Some(0);
        row.stage = Stage::Copying;
        row.extra.insert("offered".into(), true.into());
        self.step(row, "offer")?;
        self.sending.insert(row.id.clone(), sender);
        Ok(())
    }

    async fn offer(&mut self, view: &View, key: ComputerKey, row: &Journal) -> bool {
        let mut payload = json!({
            "safeSwitch":true, "twoComputers":true, "wasPaused":row.extra.get("wasPaused") == Some(&Value::Bool(true)), "kind":row.kind, "thing":row.thing,
            "name":row.name, "size":row.size, "from":row.from,
        });
        if row.extra.contains_key("trip") {
            payload["project"] = true.into();
        }
        if row.lane {
            payload["lane"] = true.into();
        }
        if row.verify_payloads {
            payload["verifyPayloads"] = true.into();
        }
        if let Some(paused) = row.extra.get("pausedAs") {
            payload["pausedAs"] = paused.clone();
        }
        if self.tell(view, key, row, "offer", payload).await {
            self.mark_retry(row);
            true
        } else {
            self.mark_unsent(row);
            false
        }
    }

    async fn send_parts(&mut self, view: &View, key: ComputerKey, row: &Journal) -> io::Result<()> {
        let now = Instant::now();
        let Some(sending) = self.sending.get_mut(&row.id) else {
            return Ok(());
        };
        let due: Vec<_> = sending.flight.due(now).collect();
        for index in due {
            if row.cancelled(&self.reader.run) { break; }
            let part = sending.bundle.part(index)?;
            if !send(
                &self.relay,
                view,
                key,
                packet(
                    &row.id,
                    &row.bundle,
                    "part",
                    serde_json::to_value(part)?,
                    self.reader.now(),
                ),
            )
            .await
            {
                break;
            }
            sending.flight.sent(index, now);
        }
        Ok(())
    }

    fn repack(&mut self, row: &mut Journal, change: &str) -> io::Result<()> {
        if row.bundle.generation.unwrap_or_default() >= 3 {
            return Err(io::Error::other(format!(
                "{} kept {change} while it moved, so it stayed where it is. Try again in a moment.",
                row.display_name()
            )));
        }
        row.extra.insert("tries".into(), row.bundle.generation.unwrap_or_default().into());
        row.stage = Stage::Holding;
        row.step = None;
        row.save(self.run_dir())?;
        self.sending.remove(&row.id);
        Ok(())
    }

    async fn switch(&mut self, view: &View, key: ComputerKey, row: &mut Journal) -> io::Result<()> {
        let Some(sending) = self.sending.get(&row.id) else {
            return Ok(());
        };
        let agents = self.target(row.lane).map_err(io::Error::other)?;
        agents.sessions
            .settle(&row.sessions)
            .await
            .map_err(io::Error::other)?;
        let queues = snapshot(&agents, row).await?;
        let digest = agents.carrying.digest(&row.roots()?, true).await?;
        let changed_conversation = Some(digest.as_str()) != row.digest.as_deref();
        let before = sending.manifest.queues.clone().unwrap_or_default();
        let setup = self.ownership
            .scope(root_of(row), None)
            .map_err(io::Error::other)?
            .setup;
        let (run, sessions) = (self.reader.run.clone(), row.sessions.clone());
        let evidence = tokio::task::spawn_blocking(move || forward_evidence::pack(&run, setup.as_deref(), &sessions)).await??.entries;
        if changed_conversation
            || without_clocks(&queues)? != without_clocks(&before)?
            || session_notes::pack(self.run_dir(), &row.sessions)? != sending.manifest.session_notes
            || evidence != sending.manifest.forward_evidence
        {
            return self.repack(row, "getting messages");
        }
        let home = self.run_dir().parent().expect("resident has a home");
        session_files::source_unchanged(
            home,
            sending
                .manifest
                .session_files
                .as_deref()
                .unwrap_or_default(),
        )?;
        if let Some(trip) = row.extra.get("trip") {
            if handoff::testing("sending") { return Ok(()); }
            row.check_waits(&agents, self.reader.view().advertises(&key, "sign-in.waits")).await?;
            let trip = serde_json::from_value(trip.clone())?;
            if !self.trips()?.check_source(&trip, row.extra.get("projectPass").and_then(Value::as_str)).await? {
                // The final receipt is now the basis of the next delta. Stay
                // fenced in sending, without pausing any conversation twice.
                row.extra.shift_remove("left");
                row.extra.shift_remove("projectPass");
                return self.repack(row, "changing");
            }
        }
        if row.kind == Some(Kind::Bot) {
            let folder = wake_folder::original(self.run_dir(), row)?.ok_or(io::ErrorKind::NotFound)?;
            let name = row.thing.clone();
            let proof = row.extra.get("botProof").and_then(Value::as_str).map(str::to_owned);
            let unchanged = tokio::task::spawn_blocking(move || {
                proof.is_some_and(|proof| archive::bot_matches(&folder, &name, &proof).unwrap_or(false))
            }).await?;
            if !unchanged {
                return self.repack(row, "changing");
            }
        }
        let decision = try_file_lock(&self.run_dir().join("moves/.admission-edit.lock"))?;
        if row.cancelled(self.run_dir()) || row.extra.contains_key("trip") && self.reader.now() > resume_until(row) {
            return Err(io::Error::other("The session stayed here."));
        }
        row.stage = Stage::Switching;
        row.extra
            .insert("switchSince".into(), self.reader.now().into());
        self.step(row, "switch")?;
        drop(decision);
        if row.extra.contains_key("trip") && handoff::testing("starting") { return Ok(()); }
        if let Some(sending) = self.sending.get_mut(&row.id) {
            sending.since = Instant::now();
        }
        if self
            .tell(view, key, row, "switch", json!({"safeSwitch":true}))
            .await
        {
            self.mark_retry(row);
        } else {
            self.mark_unsent(row);
        }
        Ok(())
    }

    async fn fail_source(
        &mut self,
        view: &View,
        key: ComputerKey,
        row: &mut Journal,
        message: String,
        status: u16,
    ) -> io::Result<()> {
        // The check creates no remote copy. Nothing needs a drop receipt
        // from a computer that may stay offline.
        let drop_trip = row.extra.contains_key("trip") && row.step.as_deref() != Some("check");
        if row.extra.contains_key("trip") || row.extra.contains_key("turns") {
            // Recovery must finish giving up (including a cut made just before a crash)
            // before clearing the prompt fence. No error here may send it back to copying.
            row.extra.insert("givingUp".into(), message.clone().into());
            row.save(self.run_dir())?;
            let agents = self.agents.get().ok_or(io::ErrorKind::WouldBlock)?;
            handoff::reconcile(agents, row).await?;
            for id in &row.sessions {
                if let Some(stops) = stopped(row, id) {
                    agents.sessions.moved_instruction(id, &format!("The project stayed here.{stops}")).await.map_err(io::Error::other)?;
                }
            }
            row.extra.shift_remove("givingUp");
            if drop_trip {
                row.extra.insert("dropUntilAck".into(), true.into());
            }
        }
        row.failed = Some(message);
        row.extra.insert("failedStatus".into(), status.into());
        row.extra
            .insert("dropSince".into(), self.reader.now().into());
        let step = if drop_trip || row.bundle.generation.is_some() && row.stage != Stage::Switching {
            "drop"
        } else {
            "done"
        };
        row.step = Some(step.into());
        row.extra.shift_remove("sentAt");
        row.extra.shift_remove("againAt");
        self.retry.remove(&row.id);
        row.save(self.run_dir())?;
        self.sending.remove(&row.id);
        self.settle_failure(view, key, row).await
    }

    async fn settle_failure(
        &mut self,
        view: &View,
        key: ComputerKey,
        row: &mut Journal,
    ) -> io::Result<()> {
        let now = self.reader.now();
        if row.extra.get("offered") == Some(&Value::Bool(true))
            && !matches!(row.step.as_deref(), Some("drop" | "done"))
        {
            row.step = Some("drop".into());
            row.extra.insert("dropSince".into(), now.into());
            row.extra.shift_remove("sentAt");
            row.extra.shift_remove("againAt");
            row.save(self.run_dir())?;
        }
        wake_folder::release(self.run_dir(), row)?;
        if row.needs_release() {
            if row.extra.contains_key("trip") {
                self.trips()?.settle(&row.peer, &row.id, false, None)?;
            }
            let mut released = true;
            for session in &row.sessions {
                // Give the idle event back only to a line the move held.
                let held = row.reservation.as_ref().map_or_else(
                    || row.extra.contains_key("toolDestination"),
                    |reservation| reservation.waiting.contains_key(session)
                        || row.extra.get("turns").is_some_and(|turns| turns[session].is_string()),
                );
                released &= self.engine.release_waiting(session, held).await?;
            }
            if released {
                row.extra.insert("released".into(), true.into());
                row.save(self.run_dir())?;
            }
        }

        let status = row
            .extra
            .get("failedStatus")
            .and_then(Value::as_u64)
            .unwrap_or(409) as u16;
        listing::save_outcome(
            self.run_dir(),
            row,
            None,
            Some((status, row.failed.as_deref().unwrap_or_default())),
        )?;
        let since = row
            .extra
            .get("dropSince")
            .and_then(Value::as_i64)
            .unwrap_or(row.started);
        if row.step.as_deref() == Some("drop")
            && (row.extra.get("dropUntilAck") == Some(&Value::Bool(true))
                || now.saturating_sub(since) <= DROP_AT_MOST)
        {
            files::remove_tree_synced(&self.staged(&row.id))?;
            if self.is_relay_connected(view) && self.retry_ready(row, STEP_AGAIN) {
                let extra = if row.extra.contains_key("trip") { json!({"project":true}) } else { json!({}) };
                if self.tell(view, key, row, "drop", extra).await {
                    row.extra.insert("sentAt".into(), self.reader.now().into());
                    row.save(self.run_dir())?;
                    self.mark_retry(row);
                } else {
                    self.mark_unsent(row);
                }
            }
            return Ok(());
        }
        if row.needs_release() {
            return Ok(());
        }
        self.retire_memory(&row.id);
        handoff::remove_completed(self.run_dir(), row)
    }

    async fn finish(&mut self, row: &mut Journal) -> io::Result<()> {
        handoff::retire_source(self.run_dir(), row, self.reader.now())?;
        self.retire_memory(&row.id);
        let result = self.clean_source(row).await;
        // On success the outcome records completion before journal removal.
        // Until then a restart can repeat cleanup from the finishing journal.
        let note = if result.is_err() {
            row.cleanup_pending = Some(true);
            row.save(self.run_dir())?;
            Some(listing::CLEANUP)
        } else {
            row.note.as_deref()
        };
        listing::save_outcome(self.run_dir(), row, note, None)?;
        if let Err(error) = result {
            self.mark_retry(row);
            return Err(error);
        }
        handoff::remove_completed(self.run_dir(), row)
    }

    async fn clean_source(&self, row: &mut Journal) -> io::Result<()> {
        let agents = self.target(row.lane).map_err(io::Error::other)?;
        let home = self.run_dir().parent().expect("resident has a home");
        if row.extra.contains_key("trip") {
            self.trips()?.settle(&row.peer, &row.id, true, None)?;
        }
        let backup = wake_folder::original(self.run_dir(), row)?
            .unwrap_or_else(|| home.join(format!("moved-{}", row.thing)));
        if row.extra.get("kept") != Some(&Value::Bool(true)) {
            let conversation = left::conversation(self.run_dir(), row, &backup, self.reader.now())?;
            agents.carrying.keep(&row.sessions, &conversation).await?;
        }
        left::mark_kept(self.run_dir(), row, &backup, self.reader.now())?;
        for id in row.sessions.iter().rev() {
            agents.sessions.remove_retired(id).await.map_err(io::Error::other)?;
        }
        if row.extra.contains_key("trip") {
            for root in row.roots()? {
                self.trips()?.retired(&root).await?;
            }
        }
        session_notes::discard(self.run_dir(), &row.sessions, None)?;
        left::keep(self.run_dir(), row, &backup, self.reader.now())?;
        wake_folder::forget(self.run_dir(), row)
    }

    async fn check_trash(
        &mut self,
        view: &View,
        active: &[Journal],
    ) -> io::Result<Option<Instant>> {
        let rows = left::read(self.run_dir())?;
        let ticks = Instant::now();
        let mut next = None;
        self.asked_trash
            .retain(|id, _| rows.iter().any(|row| row.id == *id && row.ran_at.is_none()));
        let now = self.reader.now();
        for row in rows {
            if let Some(ran) = row.ran_at {
                let due = ran.saturating_add(left::KEEP_FOR);
                if due > now {
                    earlier(
                        &mut next,
                        ticks + Duration::from_millis(due.saturating_sub(now) as u64),
                    );
                } else if !active
                    .iter()
                    .any(|active| active.live() && active.thing == row.thing)
                    && let Err(error) = self.expire_left(&row).await
                {
                    eprintln!("Removing an expired move backup {}: {error}", row.id);
                    earlier(&mut next, ticks + Duration::from_secs(1));
                }
            } else if view.relay_connected
                && let (Some(peer), Some(session)) = (decode_exact(&row.to), row.sessions.first())
                && view
                    .roster
                    .member(&peer)
                    .is_some_and(|member| member.host().is_some())
                && !view.away(&peer)
            {
                let every = Duration::from_millis(left::ASK_EVERY as u64);
                if let Some(due) = self
                    .asked_trash
                    .get(&row.id)
                    .map(|at| *at + every)
                    .filter(|at| *at > ticks)
                {
                    earlier(&mut next, due);
                    continue;
                }
                self.asked_trash.insert(row.id.clone(), ticks);
                earlier(&mut next, ticks + every);
                self.wire(
                    view,
                    peer,
                    &row.id,
                    &Bundle::default(),
                    "ran?",
                    if row.lane {
                        json!({"session":session,"lane":true})
                    } else {
                        json!({"session":session})
                    },
                )
                .await;
            }
        }
        Ok(next)
    }

    async fn expire_left(&self, row: &left::Backup) -> io::Result<()> {
        if !row.left.is_empty() {
            let native = self
                .agents
                .get()
                .ok_or_else(|| io::Error::other("The coding agents aren't ready."))?;
            native
                .carrying
                .remove_left(row.left.clone(), row.sessions.clone(), false)
                .await?;
        }
        left::expire(self.run_dir(), row)
    }

    async fn report_run(
        &self,
        view: &View,
        key: ComputerKey,
        id: &str,
        session: &str,
        lane: bool,
    ) -> io::Result<()> {
        let Some(decision) = Receipts::open(self.run_dir())
            .for_peer(id, &encode(&key))
            .map_err(io::Error::other)?
            .filter(|decision| decision.decided == Decided::Switched)
        else {
            return Ok(());
        };
        let engine = self.target(lane).map_err(io::Error::other)?;
        let at = match engine.sessions
            .recent_messages(session, 20)
            .await
            .map_err(io::Error::other)?
        {
            None => Some(self.reader.now()),
            Some(messages) => {
                let index = decision
                    .last
                    .as_ref()
                    .and_then(|last| messages.iter().position(|message| message["id"] == *last));
                let after = index.map_or(messages.as_slice(), |index| &messages[..index]);
                let ordered = decision.last.is_some() && (index.is_some() || messages.len() >= 20);
                after
                    .iter()
                    .filter(|message| message["type"] == "assistant")
                    .filter_map(|message| message["time"]["created"].as_i64())
                    .filter(|at| ordered || *at > decision.at)
                    .map(|at| at.max(decision.at))
                    .min()
            }
        };
        if let Some(at) = at {
            self.wire(view, key, id, &Bundle::default(), "ran", json!({"at":at}))
                .await;
        }
        Ok(())
    }

    fn check_background(&self, row: &Journal) -> io::Result<()> {
        match background::refusal(
            self.run_dir(),
            row.sessions.iter().map(String::as_str),
            row.display_name(),
            self.reader.now(),
        ) {
            Some(reason) => Err(io::Error::other(reason)),
            None => Ok(()),
        }
    }

    fn step(&mut self, row: &mut Journal, step: &str) -> io::Result<()> {
        row.step = Some(step.to_owned());
        row.extra.insert("sentAt".into(), self.reader.now().into());
        row.extra.shift_remove("againAt");
        self.retry.remove(&row.id);
        row.save(self.run_dir())
    }

    fn is_relay_connected(&self, view: &View) -> bool {
        self.relay_connected.unwrap_or(view.relay_connected)
    }

    fn retry_ready(&mut self, row: &Journal, every: Millis) -> bool {
        retry_state_ready(
            &mut self.retry,
            row,
            every,
            self.reader.now(),
            Instant::now(),
        )
    }

    fn retry_due(&mut self, row: &Journal, every: Millis) -> bool {
        if !self.retry_ready(row, every) {
            return false;
        }
        self.mark_retry(row);
        true
    }

    fn mark_retry(&mut self, row: &Journal) {
        self.retry.insert(
            row.id.clone(),
            RetryState::Sent(RetryClock {
                wall: self.reader.now(),
                since: Instant::now(),
            }),
        );
    }

    fn mark_unsent(&mut self, row: &Journal) {
        self.retry.insert(row.id.clone(), RetryState::Unsent);
    }

    fn retire_memory(&mut self, id: &str) {
        self.logged_stuck.remove(id);
        self.retry.remove(id);
        self.owned.remove(id);
        self.sending.remove(id);
        self.heard.remove(id);
    }

    async fn accept_offer(
        &mut self,
        view: &View,
        key: ComputerKey,
        given: &Value,
        id: &str,
        before: Option<Journal>,
    ) -> io::Result<()> {
        let bundle = Bundle {
            generation: given["generation"]
                .as_u64()
                .filter(|generation| (1..=9_007_199_254_740_991).contains(generation)),
            hash: given["hash"].as_str().map(str::to_owned),
        };
        let clock = self.reader.clone();
        let refused = |message: &str| {
            packet(
                id,
                &bundle,
                "refused",
                json!({"message":message}),
                clock.now(),
            )
        };
        let thing = given["thing"].as_str().unwrap_or_default();
        let size = given["size"].as_u64().unwrap_or_default();
        let hash_valid = bundle.hash.as_ref().is_some_and(|hash| {
            decode_exact::<32>(hash).is_some_and(|digest| encode(&digest) == *hash)
        });
        let kind = serde_json::from_value::<Kind>(given["kind"].clone())
            .ok()
            .filter(|kind| movable_id(*kind, thing) && hash_valid && size != 0);
        let Some(kind) = kind else {
            send(&self.relay, view, key, refused("That isn’t a move.")).await;
            return Ok(());
        };
        if given["safeSwitch"] != true || bundle.generation.is_none() {
            send(
                &self.relay,
                view,
                key,
                refused("The computer it’s moving from needs a newer version of Kuvo for this move. It updates by itself: try the move again once it has."),
            )
            .await;
            return Ok(());
        }
        if listing::checkpointed(self.run_dir()) && given["twoComputers"] != true {
            send(
                &self.relay,
                view,
                key,
                refused("The computer it’s moving from needs a newer version of Kuvo for this move. It updates by itself: try the move again once it has."),
            )
            .await;
            return Ok(());
        }
        let ready = |received: u32| {
            let mut capabilities = json!({"safeSwitch":true,"verifyPayloads":true,"typedAttachmentPaths":true});
            if received != 0 {
                capabilities["received"] = received.into();
            }
            packet(
                id,
                &bundle,
                "ready",
                capabilities,
                clock.now(),
            )
        };
        let name = given["name"].as_str().unwrap_or("It");
        let sender = encode(&key);
        if let Some(row) = before.as_ref() {
            if row.role != Role::To
                || row.peer != sender
                || row.thing != thing
                || row.kind != Some(kind)
            {
                send(&self.relay, view, key, refused(MOVING)).await;
                return Ok(());
            }
            if row.bundle.generation > bundle.generation {
                return Ok(());
            }
            if row.dropping {
                let place = listing::place_name(listing::name_of(&view.roster, &sender));
                send(&self.relay, view, key, refused(&old_copy(name, &place))).await;
                return Ok(());
            }
        }
        if before.as_ref().is_some_and(|row| row.activation.is_some())
            || Receipts::open(self.run_dir())
                .is_decided(id)
                .map_err(io::Error::other)?
        {
            send(&self.relay, view, key, refused(MOVING)).await;
            return Ok(());
        }
        if let Some(row) = before
            .as_ref()
            .filter(|row| row.bundle.generation == bundle.generation)
        {
            if row.bundle == bundle {
                let size = BundleSize::new(size, bundle.hash.as_deref().unwrap_or_default())?;
                let staged = IncomingBundle::open(&self.staged(id), size)?;
                send(&self.relay, view, key, ready(staged.prefix())).await;
            }
            return Ok(());
        }
        let place = local_place(self.run_dir(), view);
        if size > MAX_BUNDLE_BYTES {
            send(&self.relay, view, key, refused(&too_large(name))).await;
            return Ok(());
        }
        if kind == Kind::Group {
            let why = "Group chats don’t move between computers any more.";
            send(&self.relay, view, key, refused(why)).await;
            return Ok(());
        }
        let lane = given["lane"] == true;
        // (A computer that has just started may not have its coding agents yet: an offer
        // waits for them as the check before it does, rather than be refused.)
        let Some(engine) = self.ready_target(lane, Instant::now() + Duration::from_secs(20)).await else {
            send(&self.relay, view, key, refused(&self.not_running(view, lane))).await;
            return Ok(());
        };
        let Some(here) = view.roster.here else {
            return Ok(());
        };
        let now = self.reader.now();
        let started = before.as_ref().map_or(now, |row| row.started);
        let mut row = new_chat_journal(
            id.to_owned(),
            thing.into(),
            name.to_owned(),
            encode(&key),
            encode(&here),
            Role::To,
            started,
        );
        row.kind = Some(kind);
        if let Some(before) = before {
            drop(engine);
            if let Err(error) = self.clear_copy(&before).await {
                send(&self.relay, view, key, refused(&old_copy(name, &place))).await;
                return Err(error);
            }
            handoff::remove_completed(self.run_dir(), &before)?;
        } else {
            let earlier = journals(self.run_dir())
                .map_err(io::Error::other)?
                .into_iter()
                .find(|row| row.live() && row.covers(thing));
            if let Some(mut earlier) = earlier {
                if earlier.thing == thing
                    && earlier.role == Role::To
                    && earlier.peer == sender
                    && let Err(error) = self.drop_copy(view, key, &mut earlier, false).await
                {
                    send(&self.relay, view, key, refused(&old_copy(name, &place))).await;
                    return Err(error);
                }
                if Journal::read(self.run_dir(), &earlier.id)?.is_some() {
                    send(&self.relay, view, key, refused(MOVING)).await;
                    return Ok(());
                }
            }
            let exists = kind == Kind::Bot && wake_folder::at(self.run_dir(), kind, thing)?.try_exists()?
                || kind == Kind::Chat && engine.sessions.lookup(thing).await.map_err(io::Error::other)?.is_some();
            if exists {
                send(
                    &self.relay,
                    view,
                    key,
                    refused(&format!("{} is on {place} already.", row.display_name())),
                )
                .await;
                return Ok(());
            }
        }
        row.lane = lane;
        if given["project"] == true {
            row.extra.insert("trip".into(), json!({"id":row.id}));
        }
        row.bundle = bundle.clone();
        row.size = Some(size);
        row.sent = Some(0);
        row.verify_payloads = given["verifyPayloads"] == true;
        row.extra.insert("safeSwitch".into(), true.into());
        row.extra.insert("createdSessions".into(), json!([]));
        row.extra
            .insert("wasPaused".into(), (given["wasPaused"] == true).into());
        if let Some(paused) = given["pausedAs"].as_str() {
            row.extra.insert("pausedAs".into(), paused.into());
        }
        if given["twoComputers"] == true {
            row.extra.insert("twoComputers".into(), true.into());
        }
        let why = match self.reserve(&row) {
            Ok(true) => None,
            Ok(false) => Some(MOVING.to_owned()),
            Err(error) => Some(error.to_string()),
        };
        if let Some(why) = why {
            send(&self.relay, view, key, refused(&why)).await;
            return Ok(());
        }
        send(&self.relay, view, key, ready(0)).await;
        Ok(())
    }

    async fn destination_mail(
        &mut self,
        view: &View,
        key: ComputerKey,
        row: &mut Journal,
        op: &str,
        given: &Value,
    ) -> io::Result<()> {
        match op {
            "part" => {
                if let Some(reply) = self.copies.take(
                    self.reader.run.as_ref(),
                    &row.peer,
                    given,
                    self.reader.now(),
                )? {
                    send(&self.relay, view, key, reply).await;
                    if !row.complete
                        && !row.dropping
                        && let Some(mut current) = Journal::read(self.run_dir(), &row.id)?
                        && current.sent == current.size
                        && current.size.is_some()
                    {
                        self.set_up(view, key, &mut current).await?;
                    }
                }
            }
            "arrive" => {
                if row.set_up_at.is_some() && !row.dropping && row.activation.is_none() {
                    self.took(view, key, row).await;
                } else if row.activation.is_some() || row.set_up_since.is_some() {
                    self.tell(view, key, row, "working", json!({})).await;
                } else if row.sent == row.size && row.size.is_some() && !row.dropping {
                    self.set_up(view, key, row).await?;
                } else {
                    self.tell(
                        view,
                        key,
                        row,
                        "failed",
                        json!({"message":self.could_not_set_up(view)}),
                    )
                    .await;
                }
            }
            "switch" if given["safeSwitch"] == true && row.bundle.generation.is_some() => {
                if row.activation.is_none()
                    && Receipts::open(self.run_dir())
                        .is_decided(&row.id)
                        .map_err(io::Error::other)?
                {
                    return self.replay(view, key, &row.peer, given).await;
                }
                let last = if row.activation.is_none() && row.complete && row.set_up_since.is_none()
                {
                    match self.target(row.lane) {
                        Ok(engine) => engine.sessions
                            .recent_messages(root_of(row), 1)
                            .await
                            .ok()
                            .flatten()
                            .and_then(|messages| {
                                messages.first()?.get("id")?.as_str().map(str::to_owned)
                            }),
                        Err(_) => None,
                    }
                } else {
                    None
                };
                // Home has its own durable landing and recovery after admission.
                // Its external disk may go away between admission and landing.
                if row.activation.is_none() && row.complete
                    && row.extra.get("trip").is_some_and(|trip| trip["home"] == true)
                    && let Err(error) = self.check_folder(row).await
                {
                    if error.kind() == io::ErrorKind::WouldBlock { return Err(error); }
                    return self.drop_copy(view, key, row, true).await;
                }
                if handoff::begin_activation(self.run_dir(), row, self.reader.now(), last)? {
                    self.activate(view, key, row).await?;
                } else if row.set_up_since.is_none()
                    && (!row.complete || row.extra.get("twoComputers") != Some(&Value::Bool(true)))
                {
                    self.drop_copy(view, key, row, false).await?;
                }
            }
            "decision?" | "drop" if row.activation.is_some() => {
                self.activate(view, key, row).await?
            }
            "drop" => self.drop_copy(view, key, row, true).await?,
            _ => {}
        }
        Ok(())
    }

    async fn resume_destination(&mut self, view: &View, row: &mut Journal) -> io::Result<()> {
        let Some(key) = decode_exact(&row.peer) else {
            return Ok(());
        };
        if row.activation.is_some() {
            self.activate(view, key, row).await
        } else {
            let interrupted = !row.dropping;
            if interrupted {
                // (One that isn't in the setup any more is never told, and isn't waited for.)
                if !view.relay_connected && view.roster.member(&key).is_some() {
                    return Ok(());
                }
                let message = self.could_not_set_up(view);
                self.tell(view, key, row, "failed", json!({"message":message}))
                    .await;
            }
            self.drop_copy(view, key, row, false).await
        }
    }

    async fn set_up(&mut self, view: &View, key: ComputerKey, row: &mut Journal) -> io::Result<()> {
        row.set_up_since = Some(self.reader.now());
        row.complete = true;
        row.save(self.run_dir())?;
        self.tell(view, key, row, "working", json!({})).await;
        if let Err(error) = self.place_with_progress(view, key, row).await {
            let message = format!(
                "{}: {error}",
                self.could_not_set_up(view).trim_end_matches('.')
            );
            self.tell(view, key, row, "failed", json!({"message":message}))
                .await;
            self.drop_copy(view, key, row, false).await?;
            return Ok(());
        }
        row.set_up_since = None;
        row.set_up_at = Some(self.reader.now());
        row.save(self.run_dir())?;
        self.took(view, key, row).await;
        Ok(())
    }

    async fn place_with_progress(
        &self,
        view: &View,
        key: ComputerKey,
        row: &mut Journal,
    ) -> io::Result<()> {
        let id = row.id.clone();
        let identity = row.bundle.clone();
        let every = Duration::from_millis(STEP_AGAIN as u64);
        let mut beat =
            timer_fires::interval_at(Timer::MoveTransferHeartbeat, Instant::now() + every, every);
        beat.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        let placement = time::timeout(SET_UP_AT_MOST, self.place(row));
        tokio::pin!(placement);
        loop {
            tokio::select! {
                result = &mut placement => {
                    return result.map_err(|_| io::Error::new(
                        io::ErrorKind::TimedOut, "It took too long to set up."
                    ))?;
                }
                _ = beat.tick() => {
                    self.wire(view, key, &id, &identity, "working", json!({})).await;
                }
            }
        }
    }

    async fn place(&self, row: &mut Journal) -> io::Result<()> {
        let size = BundleSize::new(
            row.size.unwrap_or_default(),
            row.bundle.hash.as_deref().unwrap_or_default(),
        )?;
        let staged = IncomingBundle::open(&self.staged(&row.id), size)?;
        let bundle = staged.verify()?;
        let mut manifest = archive::read_manifest(bundle).map_err(io::Error::other)?;
        // An older computer sent its Work Queue items too: refused, so it keeps them.
        if manifest.work_queue.is_some() {
            return Err(self.queue_carried(&row.peer));
        }
        if manifest.thing != row.thing
            || Some(manifest.kind) != row.kind
            || manifest.decided.is_some()
            || (row.verify_payloads && manifest.session_files.is_none())
            || manifest
                .folder
                .as_deref()
                .is_some_and(|folder| folder != row.thing)
            || manifest.lane.is_some() != row.lane
        {
            return Err(io::Error::other("What came isn’t a move."));
        }
        let chat = row.kind == Some(Kind::Chat);
        if !chat && manifest.folder.as_deref() != Some(row.thing.as_str()) {
            return Err(io::Error::other("The bot's folder didn't come through."));
        }
        let lane = manifest.lane.take().ok_or(io::ErrorKind::InvalidData)?;
        let (root, sessions) = (lane.root, lane.sessions);
        if chat && root != row.thing || sessions.first() != Some(&root)
            || sessions.iter().any(|id| !session_id(id))
            || sessions.iter().collect::<HashSet<_>>().len() != sessions.len()
        {
            return Err(io::Error::other("Its conversations aren’t its own."));
        }
        let home = self.run_dir().parent().expect("resident has a home");
        let project = manifest.extra.get("trip");
        let mut project_roots = Vec::new();
        let directory = if let Some(t) = project {
            if !chat || !row.lane {
                return Err(io::Error::other(
                    "This computer needs a newer version of Kuvo.",
                ));
            }
            let trip = t["id"].as_str().ok_or(io::ErrorKind::InvalidData)?;
            let places = self
                .engine
                .project_places()
                .ok_or(io::ErrorKind::WouldBlock)?;
            project_roots = serde_json::from_value::<Vec<String>>(t["roots"].clone())?;
            if trip != row.id || project_roots.first() != Some(&root)
                || project_roots.len() > 21 || !sessions.starts_with(&project_roots)
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let directory = places.trips().receive(&row.peer, trip, &root)?;
            for id in project_roots.iter().skip(1) {
                if places.trips().receive(&row.peer, trip, id)? != directory {
                    return Err(io::ErrorKind::InvalidData.into());
                }
            }
            row.extra
                .insert("trip".into(), json!({"id":trip,"folder":directory,"sessions":project_roots,"home":t["home"],"pass":t["pass"]}));
            for field in ["left", "stops"] {
                row.extra.insert(field.into(), t[field].clone());
            }
            directory
        } else if chat {
            chats_dir(home)
        } else {
            wake_folder::at(self.run_dir(), Kind::Bot, &row.thing)?.join("workspace")
        };
        let payloads = manifest.session_files.take().unwrap_or_default();
        session_files::validate(&row.id, &sessions, &payloads)?;
        let staged_files = self.staged(&row.id).join("received-files");
        let staged_wake = self.staged(&row.id).join("received-wake");
        let wake = manifest
            .folder
            .as_deref()
            .map(|folder| (folder, staged_wake.as_path()));
        let path = self.staged(&row.id).join("received-carry");
        archive::unpack_chat_files(bundle, &staged_files, &payloads, wake, Some(&path))
            .map_err(io::Error::other)?;
        if project.is_some() {
            self.trips()?.can_admit(&row.peer, &row.id, &path)?;
        }
        let mut queues = manifest.queues.take().unwrap_or_default();
        let mut records = carry_records(&path, &sessions)?;
        session_files::rewrite(home, &payloads, &mut records, &mut queues)?;
        let engine = self.target(row.lane).map_err(io::Error::other)?;
        for id in &sessions {
            if engine.sessions.lookup(id).await.map_err(io::Error::other)?.is_some() {
                return Err(io::Error::other(
                    "Its conversations are on this computer already.",
                ));
            }
        }
        session_files::require_unused_paths(home, &payloads)?;
        row.sessions = sessions;
        row.extra.insert("createdSessions".into(), json!([]));
        if !payloads.is_empty() {
            row.extra.insert("typedAttachmentPaths".into(), true.into());
        }
        row.payloads = Some(Payloads::new(payloads));
        if let Some(was) = manifest.was {
            row.extra.insert("was".into(), serde_json::to_value(was)?);
        }
        if let Some(summary) = manifest.extra.get("companions").and_then(Value::as_str).filter(|s| s.len() <= 8400) {
            row.extra.insert("companions".into(), summary.into());
        }
        if manifest.extra.get("direct") == Some(&Value::Bool(true)) {
            row.extra.insert("direct".into(), true.into());
        }
        // Record what to undo before the first installation. With no
        // attachments, wake_folder::place can make that same save before
        // changing the wake database.
        if let Some(payloads) = row.payloads.as_ref().filter(|p| !p.sessions.is_empty()) {
            row.save(self.run_dir())?;
            session_files::install(home, &staged_files, &payloads.sessions)?;
        } else if wake.is_none() {
            row.save(self.run_dir())?;
        }
        if wake.is_some() {
            wake_folder::place(self.run_dir(), row, &staged_wake, &directory)?;
        }
        if let Some(t) = project {
            wake_folder::place_trip(self.run_dir(), row, &directory, &t["wakes"])?;
        } else {
            files::create_private_dirs(&directory)?;
        }
        let receipt = row.import_receipt()?;
        let carry = &engine.carrying;
        let rewritten = if row
            .payloads
            .as_ref()
            .is_some_and(|payloads| !payloads.sessions.is_empty())
        {
            records
                .into_iter()
                .filter_map(|mut record| {
                    let id = record["info"]["id"].as_str()?.to_owned();
                    let Value::Array(rows) = record["messages"].take() else {
                        return None;
                    };
                    Some((id, rows))
                })
                .collect()
        } else {
            Default::default()
        };
        let waits = decode_exact(&row.peer)
            .is_some_and(|peer| self.reader.view().advertises(&peer, "sign-in.waits"));
        let placed = carry
            .place_on(
                &path,
                &self.staged(&row.id).join("placed-carry"),
                &directory,
                &root,
                &row.sessions,
                rewritten,
                queues.keys().cloned().collect(),
                chat && project.is_none(),
                waits,
                project_roots,
            )
            .await?;
        row.digest = Some(placed.digest);
        row.extra
            .insert("createdSessions".into(), json!(row.sessions));
        // Native undo uses placed-carry and the already recorded family.
        // Save the digest with arrival, unless a bot has to be installed first.
        if !chat {
            row.save(self.run_dir())?;
            self.agents
                .get()
                .ok_or_else(|| io::Error::other("The coding agents aren't ready."))?
                .bots
                .arrived(
                    &row.thing,
                    &root,
                    placed.model.as_ref(),
                    placed.came.as_ref(),
                )?;
            // The destination has rebound its workspace, agent and local
            // settings. Seal those installed bytes while the bot is held.
            let folder = wake_folder::at(self.run_dir(), Kind::Bot, &row.thing)?;
            let name = row.thing.clone();
            let proof = tokio::task::spawn_blocking(move || archive::bot_proof(&folder, &name)).await??;
            row.extra.insert("botProof".into(), proof.into());
        }
        let unpaused = engine.sessions
            .place_queues(&row.sessions, queues)
            .await
            .map_err(io::Error::other)?;
        if !unpaused.is_empty() {
            row.extra.insert("queuesGoOn".into(), json!(unpaused));
        }
        if let Some(notes) = manifest.session_notes {
            session_notes::place(self.run_dir(), &row.sessions, notes, &receipt)?;
        }
        self.place_evidence(row, manifest.forward_evidence)
    }

    /// A move from a computer on an older Kuvo, which sent its Work Queue items along: the
    /// main computer keeps them now, so that computer updates first and keeps them till then.
    fn queue_carried(&self, peer: &str) -> io::Error {
        let name = decode_exact(peer)
            .and_then(|key| self.reader.view().roster.member(&key).map(|member| member.name.clone()))
            .unwrap_or_else(|| "the computer it came from".to_owned());
        io::Error::other(format!(
            "{name} needs a newer version of Kuvo for this move, so its Work Queue items go to your main computer first. It updates by itself: move it again once it has."
        ))
    }

    fn place_evidence(
        &self,
        row: &Journal,
        carried: Option<std::collections::BTreeMap<String, Value>>,
    ) -> io::Result<()> {
        let Some(evidence) = carried else {
            return Ok(());
        };
        let setup = self
            .ownership
            .scope(root_of(row), None)
            .map_err(io::Error::other)?
            .setup;
        forward_evidence::place(self.run_dir(), setup.as_deref(), &row.sessions, evidence)
    }

    async fn took(&self, view: &View, key: ComputerKey, row: &Journal) {
        if let Some(payloads) = row.payloads.as_ref() {
            let home = self.run_dir().parent().expect("resident has a home");
            if session_files::validate(&row.id, &row.sessions, &payloads.sessions)
                .and_then(|()| session_files::verify(home, &payloads.sessions))
                .is_err()
            {
                self.tell(
                    view,
                    key,
                    row,
                    "failed",
                    json!({"message":self.could_not_set_up(view)}),
                )
                .await;
                return;
            }
        }
        let mut extra = if row.verify_payloads {
            json!({"verifiedPayloads":true})
        } else {
            json!({})
        };
        if row
            .payloads
            .as_ref()
            .is_some_and(|payloads| !payloads.sessions.is_empty())
        {
            extra["typedAttachmentPaths"] = true.into();
        }
        if let Some(digest) = &row.digest {
            extra["digest"] = json!(digest);
        }
        self.tell(view, key, row, "arrived", extra).await;
    }

    async fn check_folder(&self, row: &Journal) -> io::Result<()> {
        if row.kind == Some(Kind::Bot) && let Some(expected) = row.extra.get("botProof") {
            let folder = wake_folder::at(self.run_dir(), Kind::Bot, &row.thing)?;
            let name = row.thing.clone();
            let proof = tokio::task::spawn_blocking(move || archive::bot_proof(&folder, &name)).await??;
            if expected.as_str() != Some(proof.as_str()) {
                return Err(io::Error::other("The bot’s files didn’t arrive intact."));
            }
        }
        if let Some(trip) = row.extra.get("trip") {
            self.trips()?.check_copy(&row.id, trip["pass"].as_str()).await?;
            let carry = self.staged(&row.id).join("received-carry");
            self.trips()?.can_admit(&row.peer, &row.id, &carry)?;
            for root in row.roots()? {
                let folder = self.trips()?.receive(&row.peer, &row.id, &root)?;
                if trip["folder"] != json!(folder) {
                    return Err(io::Error::other("The folder chosen for this project changed."));
                }
            }
        }
        Ok(())
    }

    async fn activate(&mut self, view: &View, key: ComputerKey, row: &mut Journal) -> io::Result<()> {
        if handoff::testing("activation") { return Ok(()); }
        let receipts = Receipts::open(self.run_dir());
        if let Some(decision) = receipts
            .for_peer(&row.id, &row.peer)
            .map_err(io::Error::other)?
        {
            if decision.decided != Decided::Switched || decision.bundle != row.bundle {
                return Err(io::Error::other(
                    "Move ownership conflicts with its activation record",
                ));
            }
            receipts.seal(&row.id).map_err(io::Error::other)?;
        } else {
            let here = view
                .roster
                .here
                .ok_or_else(|| io::Error::other("This computer has no setup identity"))?;
            if row.verify_payloads && row.payloads.is_none() {
                return Err(io::Error::other(
                    "The move’s file inventory is unavailable.",
                ));
            }
            if let Some(payloads) = row.payloads.as_ref() {
                let home = self.run_dir().parent().expect("resident has a home");
                session_files::validate(&row.id, &row.sessions, &payloads.sessions)?;
                session_files::verify(home, &payloads.sessions)?;
            }
            let engine = self.target(row.lane).map_err(io::Error::other)?;
            let unpaused: Vec<String> = row.extra.get("queuesGoOn").cloned()
                .map(serde_json::from_value).transpose()?.unwrap_or_default();
            if row.step.as_deref() == Some("verify") {
                // A restart before the claim must check the installed bytes
                // again. After the claim, local edits belong to the new owner.
                if let Err(error) = self.check_folder(row).await {
                    if error.kind() == io::ErrorKind::WouldBlock { return Err(error); }
                    row.activation = None;
                    row.step = None;
                    row.save(self.run_dir())?;
                    return self.drop_copy(view, key, row, true).await;
                }
                row.step = None;
                row.save(self.run_dir())?;
            }
            handoff::claim_destination(self.run_dir(), row, &encode(&here))?;
            let mut accepted = None;
            if row.extra.contains_key("trip") {
                let carry = self.staged(&row.id).join("received-carry");
                // Activation is irreversible. The files now have their own outcome,
                // including a wait for the whole family if the disk went away.
                accepted = self.trips()?.admit(&row.peer, &row.id, &carry, &row.sessions).await?;
                if handoff::testing(&format!("landed:{}", row.thing)) { return Ok(()); }
            }
            for prior in left::read(self.run_dir())?
                .into_iter()
                .filter(|prior| prior.thing == row.thing)
            {
                if let Err(error) = left::forget(self.run_dir(), &prior.id) {
                    eprintln!("Removing a prior move’s retired copy: {error}");
                } else if let Some(native) =
                    self.agents.get().filter(|_| !prior.left.is_empty())
                {
                    if let Err(error) = native
                        .carrying
                        .remove_left(prior.left, prior.sessions.clone(), true)
                        .await
                    {
                        eprintln!("Removing an earlier move's memory: {error}");
                    }
                }
            }
            self.tell_moved(&engine, row).await?;
            if row.extra.contains_key("direct") || row.extra.contains_key("companions") {
                let from = listing::place_name(listing::name_of(&view.roster, &row.peer));
                let to = listing::place_name(Some(&view.roster.name));
                let what = if row.extra.contains_key("trip") {
                    "the conversation and project files"
                } else if row.kind == Some(Kind::Bot) {
                    "the bot, its conversation, memory, files and wake-ups"
                } else {
                    "the conversation and wake-ups"
                };
                let mut line = format!("Moved {what} from {from} to {to}. Vault items, integrations and browser sign-ins stayed on {from}.");
                if row.extra.contains_key("trip") && row.extra.get("direct") == Some(&Value::Bool(true)) {
                    line.push_str(" Other project sessions stayed in place.");
                }
                if let Some(count) = row.extra.get("left").and_then(|left| left["leftCount"].as_u64()).filter(|n| *n > 0) {
                    line.push_str(&format!(" {count} files stayed on {from}."));
                }
                if let Some(summary) = row.extra.get("companions").and_then(Value::as_str) {
                    line.push(' ');
                    line.push_str(summary);
                }
                engine.sessions.moved_notice(root_of(row), &row.id, line).await?;
            }
            engine.sessions
                .activate_queues(&row.id, &unpaused)
                .await
                .map_err(io::Error::other)?;
            wake_folder::release(self.run_dir(), row)?;
            handoff::commit_destination(self.run_dir(), row, accepted)?;
        }
        handoff::remove_completed(self.run_dir(), row)?;
        self.retire_memory(&row.id);
        if row.extra.contains_key("trip") {
            self.trips()?.activated(&row.id);
        }
        self.answer_decision(view, key, row).await?;
        Ok(())
    }

    async fn tell_moved(&self, engine: &AgentMoves, row: &Journal) -> io::Result<()> {
        let Some(was) = row.extra.get("was") else { return Ok(()) };
        let Some(place) = was["place"].as_str() else { return Ok(()) };
        let home = self.run_dir().parent().expect("resident has a home");
        let folder = if let Some(path) = row.extra.get("trip").and_then(|t| t["folder"].as_str()) {
            PathBuf::from(path)
        } else if row.kind == Some(Kind::Bot) {
            home.join("bots").join(&row.thing)
        } else {
            chats_dir(home)
        };
        let mut words = format!(
            "You moved to this computer from {place}. What you did before that happened there."
        );
        if let (Some(from), Some(to)) = (was["folder"].as_str(), folder.to_str())
            && from != to
        {
            words.push_str(&format!(
                " Paths in your conversation under {from} are under {to} now."
            ));
        }
        if row.extra.contains_key("trip") {
            if row.extra["trip"]["home"] == true {
                words.push_str(" The conversation is home again. Read the current project files before continuing.");
            } else {
                words.push_str(" The project is in its own folder. Its dependencies have not been installed here.");
            }
            if let Some(left) = row
                .extra
                .get("left")
                .and_then(|v| v["left"].as_array())
                .filter(|v| !v.is_empty())
            {
                words.push_str(&format!(
                    " Files left behind ({} total) include {}.",
                    row.extra["left"]["leftCount"],
                    json!(left)
                ));
            }
        }
        if let Some(payloads) = row.payloads.as_ref() {
            let root = self
                .run_dir()
                .parent()
                .expect("resident has a home")
                .join("attachments");
            for file in &payloads.sessions {
                if let Ok(target) = session_files::checked_path(&root, &file.relative) {
                    words.push_str(&format!(
                        " The attachment at {} is at {} now.",
                        file.from,
                        target.display()
                    ));
                }
            }
        }
        words.push_str(&format!(" Other paths on {place} aren't here, and the sessions you started there stay there: reach them with list_agents, send_message and read_conversation."));
        if row.extra.contains_key("trip") {
            for id in &row.sessions {
                let instructions = format!("{words}{}", stopped(row, id).unwrap_or_default());
                engine.sessions.moved_instruction(id, &instructions).await.map_err(io::Error::other)?;
            }
        } else if let Err(error) = engine.sessions.moved_instruction(root_of(row), &words).await {
            eprintln!("Telling the moved conversation where it is: {error}");
        }
        Ok(())
    }

    async fn drop_copy(
        &mut self,
        view: &View,
        key: ComputerKey,
        row: &mut Journal,
        explicit: bool,
    ) -> io::Result<()> {
        let receipts = Receipts::open(self.run_dir());
        if let Some(decision) = receipts
            .for_peer(&row.id, &row.peer)
            .map_err(io::Error::other)?
            && decision.decided != Decided::Dropped
        {
            return self.answer_decision(view, key, row).await;
        }
        if row.complete
            && row.set_up_since.is_none()
            && !row.dropping
            && (row.extra.get("safeSwitch") != Some(&Value::Bool(true))
                || !explicit
                    && (row.extra.get("twoComputers") == Some(&Value::Bool(true))
                        || listing::checkpointed(self.run_dir())))
        {
            return Ok(());
        }
        receipts
            .record(
                &row.id,
                &Decision {
                    accepted: None,
                    decided: Decided::Dropped,
                    at: self.reader.now(),
                    bundle: row.bundle.clone(),
                    payloads: None,
                    last: None,
                    peer: Some(row.peer.clone()),
                },
                &row.sessions,
            )
            .map_err(io::Error::other)?;
        if !row.dropping {
            row.dropping = true;
            row.extra
                .insert("dropSince".into(), self.reader.now().into());
            row.save(self.run_dir())?;
        }
        self.mark_retry(row);
        let early = explicit && !row.extra.contains_key("trip");
        if early {
            self.answer_decision(view, key, row).await?;
        }
        if row.extra.contains_key("trip") {
            self.trips()?.settle(&row.peer, &row.id, false, None)?;
        }
        self.clear_copy(row).await?;
        handoff::remove_completed(self.run_dir(), row)?;
        self.retire_memory(&row.id);
        if !early {
            self.answer_decision(view, key, row).await?;
        }
        Ok(())
    }

    async fn clear_copy(&self, row: &Journal) -> io::Result<()> {
        if row.sessions.is_empty() {
            return Ok(());
        }
        if let Some(payloads) = row.payloads.as_ref() {
            let home = self.run_dir().parent().expect("resident has a home");
            session_files::validate(&row.id, &row.sessions, &payloads.sessions)?;
            session_files::discard(home, &payloads.sessions)?;
        }
        let created = row.extra.get("createdSessions").and_then(Value::as_array);
        let importing = row.extra.get("importingSession").and_then(Value::as_str);
        if created.is_none() && importing.is_none() {
            return Err(io::Error::other(
                "The conversation copy has no import ownership receipt",
            ));
        }
        let receipt = row.import_receipt()?;
        session_notes::discard(self.run_dir(), &row.sessions, Some(&receipt))?;
        if row.lane {
            let engine = self.target(true).map_err(io::Error::other)?;
            let carry = &engine.carrying;
            for id in &row.sessions {
                engine.sessions.forget_queues(id).await.map_err(io::Error::other)?;
            }
            carry
                .undo(&self.staged(&row.id).join("placed-carry"))
                .await?;
            return wake_folder::discard(self.run_dir(), row);
        }
        if created.is_none_or(Vec::is_empty) && importing.is_none() {
            return wake_folder::discard(self.run_dir(), row);
        }
        Err(io::Error::other(kuvo_engine::MoveEngineError::Unavailable))
    }

    async fn answer_decision(
        &self,
        view: &View,
        key: ComputerKey,
        row: &Journal,
    ) -> io::Result<()> {
        self.replay(view, key, &row.peer, &json!({"op":"decision?","id":row.id,"generation":row.bundle.generation,"hash":row.bundle.hash})).await
    }

    async fn replay(
        &self,
        view: &View,
        key: ComputerKey,
        peer: &str,
        given: &Value,
    ) -> io::Result<()> {
        if let Some(reply) = receipt::replay(self.run_dir(), peer, given, self.reader.now())
            .map_err(io::Error::other)?
        {
            send(&self.relay, view, key, reply).await;
        }
        Ok(())
    }

    async fn tell(
        &self,
        view: &View,
        key: ComputerKey,
        row: &Journal,
        op: &str,
        extra: Value,
    ) -> bool {
        self.wire(view, key, &row.id, &row.bundle, op, extra).await
    }

    async fn wire(
        &self,
        view: &View,
        key: ComputerKey,
        id: &str,
        bundle: &Bundle,
        op: &str,
        extra: Value,
    ) -> bool {
        send(
            &self.relay,
            view,
            key,
            packet(id, bundle, op, extra, self.reader.now()),
        )
        .await
    }

    fn could_not_set_up(&self, view: &View) -> String {
        format!("It couldn’t be set up on {}.", view.roster.name)
    }

    async fn check_destination(
        &self,
        view: &View,
        given: &Value,
    ) -> Result<Value, String> {
        // (By its name: this is read on the computer the conversation is moving from.)
        let place = listing::place_name(Some(&view.roster.name));
        let deadline = Instant::now() + Duration::from_secs(20);
        let lane = given["lane"] == true;
        let unavailable = || self.not_running(view, lane);
        let engine = self.ready_target(lane, deadline).await.ok_or_else(unavailable)?;
        let name = given["name"].as_str().unwrap_or("It");
        let waits = lane && given["signInWaits"] == true;
        // A project can wait for a sign-in, but must not pause the family
        // for a computer which cannot run its agent.
        let can_wait = |need: &Value| given["project"] != true || need["first"] != "install";
        let mut checked = json!({"ok":true});
        if let Some(model) = model(given) {
            if waits && let Some(need) = engine.sessions.model_needs(&given["model"]).await.filter(can_wait) {
                checked["needs"] = need;
            } else if let Err(refused) = Self::account_here(&engine, &place, name, name, &model, lane, deadline).await {
                return refused_check(given, 0, refused, unavailable);
            }
        }
        // (Its side chats go with it: each one's agent is to be here too.)
        let sides = given["sides"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate();
        for (i, side) in sides {
            let Ok(side) = serde_json::from_value::<SideChat>(side.clone()) else { continue };
            let Some(model) = &side.model else { continue };
            if waits && let Some(need) = engine.sessions.model_needs(&json!(model)).await.filter(can_wait) {
                if checked["needs"].is_null() { checked["needs"] = need; }
                continue;
            }
            if let Err(refused) = Self::account_here(&engine, &place, &side.name, name, model, lane, deadline).await {
                return refused_check(given, i + 1, refused, unavailable);
            }
        }
        Ok(checked)
    }

    /// Each side chat keeps its own account, just like the root conversation.
    async fn account_here(
        engine: &AgentMoves,
        place: &str,
        who: &str,
        name: &str,
        model: &Model,
        lane: bool,
        deadline: Instant,
    ) -> Result<(), Option<String>> {
        use kuvo_agents::session_store::carry::DestinationAccount;
        let checked =
            tokio::time::timeout_at(deadline, engine.carrying.destination_account(&model.provider)).await;
        let side = who != name;
        match checked {
            Ok(DestinationAccount::Ready) => Ok(()),
            Ok(DestinationAccount::NotInstalled { agent }) => Err(Some(format!(
                "{who} talks with {agent}, which isn’t installed on {place}. Install it for {place} in Settings › Accounts."
            ))),
            Ok(DestinationAccount::SignedOut { agent }) => Err(Some(format!(
                "{who} talks with {agent}, which isn’t signed in on {place}. Sign in to it there in Settings › Accounts, then move {name}."
            ))),
            Ok(DestinationAccount::NeedsModelSignIn) if side => Err(Some(format!(
                "{who} uses a model that needs a sign-in on {place}. Sign in to it there in Settings › Accounts, or choose another model in that side chat, then move {name}."
            ))),
            Ok(DestinationAccount::NeedsModelSignIn) => Err(Some(format!(
                "{name}’s model needs a sign-in on {place}. Sign in to it there in Settings › Accounts, or choose another model, then move {name}."
            ))),
            // The old engine's sign-in probe has always been advisory.
            _ if !lane => Ok(()),
            _ => Err(None),
        }
    }

    /// Where its conversations go here, once ready: while this computer's coding agents are still
    /// starting, waited for until `deadline`.
    async fn ready_target(&self, lane: bool, deadline: Instant) -> Option<AgentMoves> {
        tokio::time::timeout_at(deadline, async {
            let mut reader = self.reader.clone();
            while lane && self.agents.get().is_none()
                && reader.view().agent_moves_starting()
            {
                reader.changed().await.map_err(|_| kuvo_engine::MoveEngineError::Unavailable)?;
            }
            self.target(lane)
        })
        .await
        .ok()
        .and_then(Result::ok)
    }

    /// Why a conversation can't come here now: its coding agents (or, for an older offer, the
    /// engine) aren't running.
    fn not_running(&self, view: &View, lane: bool) -> String {
        if lane {
            let place = local_place(self.run_dir(), view);
            format!("The coding agents on {place} aren’t running. Try again once they are.")
        } else {
            self.no_engine(view)
        }
    }

    fn no_engine(&self, view: &View) -> String {
        format!(
            "The engine on {} isn’t running. Try again once it is.",
            local_place(self.run_dir(), view)
        )
    }
}

// A failed project check echoes just the position in the source's check. Only
// the source knows which selected session a side chat belongs to.
fn refused_check(
    given: &Value,
    index: usize,
    refused: Option<String>,
    unavailable: impl FnOnce() -> String,
) -> Result<Value, String> {
    let message = refused.ok_or_else(unavailable)?;
    if given["project"] != true {
        return Err(message);
    }
    Ok(json!({"ok":false, "message":message, "index":index}))
}

fn settings_refusal(message: impl Into<String>) -> Refusal {
    Refusal::json(StatusCode::CONFLICT, json!({"reason":"settings", "message":message.into()}))
}

fn session_refusal(field: &str, message: impl Into<String>) -> Refusal {
    Refusal::json(StatusCode::CONFLICT, json!({"reason":"session", "field":field, "message":message.into()}))
}

fn side_accounts_match(view: &View, key: ComputerKey, row: &Journal) -> bool {
    let root = row.extra.get("model").and_then(|m| m["providerID"].as_str());
    let accounts = view.lists.get(&key).and_then(|copy| copy.value.accounts.as_ref());
    row.extra.get("sides").and_then(Value::as_array).into_iter().flatten()
        .filter_map(|side| side["model"]["providerID"].as_str())
        .filter(|provider| Some(*provider) != root)
        .all(|provider| accounts.is_some_and(|accounts| accounts.rows.iter().any(|row|
            row["id"] == provider && row["state"] == "signedIn" && row["metadata"]["unchecked"] != true)))
}

fn check_lane(check: &mut Value, waits: bool) {
    check["lane"] = true.into();
    if waits {
        check["signInWaits"] = true.into();
    }
}

type Model = kuvo_agents::session_store::carry::ModelSelection;

fn model(row: &Value) -> Option<Model> {
    serde_json::from_value(row.get("model")?.clone()).ok()
}

fn local_place(run: &Path, view: &View) -> String {
    if listing::is_mac(run) {
        return "this Mac".into();
    }
    let name = listing::plain_name(&view.roster.name);
    if name.is_empty() {
        "this machine".into()
    } else {
        name
    }
}

fn preparation_timeout(run: &Path, row: &Journal) -> String {
    let place = if listing::is_mac(run) {
        "this Mac"
    } else {
        "this machine"
    };
    format!(
        "{} took too long to get ready to move on {place}, so it stayed here. Try again in a moment.",
        row.display_name()
    )
}

async fn snapshot(
    engine: &AgentMoves,
    row: &Journal,
) -> io::Result<std::collections::BTreeMap<String, Value>> {
    let tool = row.reservation.as_ref().and_then(|r| r.tool.as_ref());
    let destination = tool.map(|tool| tool.destination.as_str())
        .or_else(|| row.extra.get("toolDestination").and_then(Value::as_str))
        .or_else(|| row.reservation.as_ref().map(|_| ""));
    let next = destination.map(|destination| kuvo_engine::MoveNext {
        movement: &row.id,
        at: row.started.try_into().unwrap_or_default(),
        destination,
        turns: row.extra.get("turns"),
        waiting: row.reservation.as_ref().map(|r| &r.waiting),
        then: tool.and_then(|tool| tool.then.as_deref()).or_else(|| row.extra.get("then").and_then(Value::as_str)),
        answers_you: row.kind == Some(Kind::Bot) && tool.map_or_else(
            || row.extra.contains_key("toolDestination") && !row.extra.contains_key("pauseForMove"),
            |tool| tool.own,
        ),
    });
    let queues = engine.sessions
        .queue_snapshot(&row.sessions, next)
        .await
        .map_err(|error| match error {
            kuvo_engine::MoveEngineError::UnreadableQueue(_) => io::Error::other(format!(
                "A message waiting for {} couldn’t be read. The move stopped. Check the queue before trying again.", row.display_name(),
            )),
            kuvo_engine::MoveEngineError::WaitingQueue => io::Error::other(format!(
                "{} still has messages on their way. Try again in a moment.", row.display_name(),
            )),
            other => io::Error::other(other),
        })?;
    Ok(queues)
}

fn without_clocks(queues: &std::collections::BTreeMap<String, Value>) -> io::Result<Value> {
    let mut value = serde_json::to_value(queues)?;
    if let Value::Object(rows) = &mut value {
        for queue in rows.values_mut() {
            if let Some(waiting) = queue["waiting"].as_array_mut() {
                for item in waiting {
                    if let Some(shown) = item["shown"].as_object_mut() {
                        shown.remove("at");
                    }
                }
            }
        }
    }
    Ok(value)
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
struct SessionFailure {
    index: usize,
    message: String,
}

impl Journal {
    pub(super) fn session_error(&self, id: &str, error: impl std::fmt::Display) -> io::Error {
        match self.sessions.iter().position(|session| session == id) {
            Some(index) => io::Error::other(SessionFailure { index, message: error.to_string() }),
            None => io::Error::other(error.to_string()),
        }
    }

    pub(super) async fn check_waits(&self, agents: &AgentMoves, accepts: bool) -> io::Result<()> {
        if !self.extra.contains_key("trip") {
            return agents.sessions.check_waits(&self.sessions, accepts).await.map_err(io::Error::other);
        }
        for id in &self.sessions {
            agents.sessions.check_waits(std::slice::from_ref(id), accepts).await
                .map_err(|error| self.session_error(id, error))?;
        }
        Ok(())
    }

    fn failure(&mut self, error: io::Error) -> String {
        if let Some(problem) = error.get_ref().and_then(|e| e.downcast_ref::<SessionFailure>()) {
            self.session_failure(problem.index, problem.message.clone())
        } else {
            error.to_string()
        }
    }

    fn session_failure(&mut self, index: usize, message: String) -> String {
        let Some(roots) = self.extra.get("trip").and_then(|trip| trip["sessions"].as_array()) else {
            return message;
        };
        if roots.len() < 2 || index >= self.sessions.len() {
            return message;
        }
        let selected = if index < roots.len() {
            index
        } else {
            let Some(root) = self.extra.get("sideRoots").and_then(|map| map[index - roots.len()].as_u64()) else {
                return message;
            };
            root as usize
        };
        let Some(field) = roots.get(selected).and_then(Value::as_str).map(str::to_owned) else { return message };
        self.extra.insert("failedSession".into(), field.into());
        let name = if selected == 0 {
            self.display_name()
        } else {
            self.extra["sides"][selected - 1]["name"].as_str().unwrap_or("One session")
        };
        if message.starts_with(name) { message } else { format!("{name} can’t move. {message}") }
    }

    fn display_name(&self) -> &str {
        self.name.as_deref().unwrap_or("It")
    }

    fn import_receipt(&self) -> io::Result<String> {
        let generation = self
            .bundle
            .generation
            .ok_or_else(|| io::Error::other("The move has no bundle generation"))?;
        let hash = self
            .bundle
            .hash
            .as_deref()
            .ok_or_else(|| io::Error::other("The move has no bundle digest"))?;
        Ok(format!("{}:{generation}:{hash}", self.id))
    }
}

pub(super) async fn chat(engine: &Engine, run: &Path, id: &str) -> Result<Value, Refusal> {
    if !session_id(id) {
        return Err(gone());
    }
    let session = engine
        .letter_lookup(id)
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(gone)?;
    check_chat(run, session, false)
}
fn check_chat(run: &Path, session: Value, native: bool) -> Result<Value, Refusal> {
    let home = run.parent().expect("the run folder is in the home");
    let chats = chats_dir(home);
    let directory = session
        .pointer("/location/directory")
        .or_else(|| session.get("directory"))
        .and_then(Value::as_str)
        .map(Path::new);
    let is_chat = directory.is_some_and(|folder| same_path(folder, &chats))
        || session
            .pointer("/metadata/kuvo/chat")
            .and_then(Value::as_str)
            .is_some_and(|folder| same_path(Path::new(folder), &chats));
    if session["parentID"].as_str().is_some() {
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            "This session moves with the conversation that started it.",
        ));
    }
    if session
        .pointer("/metadata/kuvo/sideOf")
        .and_then(Value::as_str)
        .is_some_and(|main| !main.is_empty())
    {
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            "It’s a side chat: it moves with the conversation it’s beside.",
        ));
    }
    if !is_chat
        && (!native
            || directory.is_none_or(|p| !p.is_absolute())
            || session.pointer("/metadata/kuvo/bot").is_some())
    {
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            "This session works in a project. It can’t move without its files.",
        ));
    }
    Ok(session)
}

fn chats_dir(home: &Path) -> PathBuf {
    std::env::var_os("KUVO_CHATS")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            if kuvo_os::mac_box::started_by_mac_app()
                && let Some(support) = home.parent()
            {
                return support.join("Chats");
            }
            home.join("chats")
        })
}

pub(super) fn chat_name(session: &Value) -> String {
    let title = session["title"].as_str().unwrap_or_default().trim();
    if title.is_empty() {
        "This chat".into()
    } else {
        format!("“{title}”")
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    a == b
        || a.canonicalize()
            .is_ok_and(|a| b.canonicalize().is_ok_and(|b| b == a))
}

pub(super) fn session_id(id: &str) -> bool {
    id.strip_prefix("ses_").is_some_and(|suffix| {
        (1..=120).contains(&suffix.len())
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    })
}

fn index(given: &Value) -> Option<u32> {
    let value = given["i"].as_f64()?;
    (value >= 0.0 && value <= f64::from(u32::MAX) && value.fract() == 0.0).then_some(value as u32)
}

fn too_large(name: &str) -> String {
    format!(
        "{name} is more than 1 GB, too big to move to another computer, so it stays where it is."
    )
}

fn old_copy(name: &str, place: &str) -> String {
    format!(
        "An earlier copy of {name} on {place} couldn’t be let go of yet. Try again in a moment."
    )
}

/// Waiting to send the first question does not hold the conversation.
/// Its preparation deadline still applies when the relay is disconnected.
/// Only an actual question starts the shorter wait for a reply.
fn check_until(row: &Journal) -> Millis {
    let deadline = row
        .started
        .saturating_add(PREPARE_AT_MOST.as_millis() as Millis);
    row.extra
        .get("checkSent")
        .and_then(Value::as_i64)
        .map_or(deadline, |sent| {
            deadline.min(sent.saturating_add(CHECK_WAIT))
        })
}

fn resume_until(row: &Journal) -> Millis {
    let stamp = |key| row.extra.get(key).and_then(Value::as_i64);
    if row.step.as_deref() == Some("check") {
        return check_until(row);
    }
    let last = stamp("progressAt").into_iter().chain(stamp("sentAt")).chain(stamp("holdSince")).max().unwrap_or(row.started);
    last.saturating_add(QUIET_BEFORE_SWITCH.as_millis() as Millis)
}

fn waiting_basis(row: &Journal) -> Option<(Millis, Duration)> {
    if !row.live() {
        return None;
    }
    let stamp = |key| row.extra.get(key).and_then(Value::as_i64);
    let (asked, delay) = match row.role {
        Role::To if row.dropping || row.set_up_since.is_some() => return None,
        Role::To if row.complete => (
            Some(row.set_up_at.unwrap_or(row.started)),
            WAITING_FOR_SWITCH,
        ),
        Role::To => (Some(row.started), WAITING_AFTER),
        Role::From => {
            let asked = match row.step.as_deref() {
                Some("switch") => stamp("switchSince"),
                Some("drop") if row.stage == Stage::Switching => stamp("switchSince"),
                Some("parts" | "arrive") => stamp("sentAt"),
                Some("offer") if stamp("tries").is_some_and(|tries| tries > 0) => stamp("sentAt"),
                _ => None,
            };
            (asked, WAITING_AFTER)
        }
    };
    asked.map(|asked| (asked, delay))
}

fn waiting_on_peer(row: &Journal, now: Millis, sent: Option<Duration>, heard: Duration) -> bool {
    let Some((asked, delay)) = waiting_basis(row) else {
        return false;
    };
    heard > delay
        && sent.map_or_else(
            || asked > now || now.saturating_sub(asked) > delay.as_millis() as Millis,
            |sent| sent > delay,
        )
}

/// Both the last heard and the sent/asked age must cross their boundary: nothing is left of it
/// once they have. A row shown as waiting needs no timer until new mail arrives.
fn waiting_delay(
    row: &Journal,
    now: Millis,
    sent: Option<Duration>,
    heard: Duration,
) -> Option<Duration> {
    let (asked, delay) = waiting_basis(row)?;
    let due = delay + Duration::from_millis(1);
    let since_ask = sent.unwrap_or_else(|| {
        if asked > now {
            due
        } else {
            Duration::from_millis(now.saturating_sub(asked) as u64)
        }
    });
    Some(due.saturating_sub(heard).max(due.saturating_sub(since_ask)))
}

fn earlier(next: &mut Option<Instant>, at: Instant) {
    *next = Some(next.map_or(at, |before| before.min(at)));
}

async fn wait_round(at: Option<Instant>) {
    match at {
        Some(at) => timer_fires::sleep_until(Timer::MoveRound, at).await,
        None => std::future::pending().await,
    }
}

async fn move_files_changed(root: &Path, watcher: &mut Option<kuvo_os::watch::Subscription>) {
    use kuvo_os::watch::Notice;
    if let Some(watcher) = watcher {
        while let Some(notice) = watcher.recv().await {
            match notice {
                Notice::Changed { paths } => {
                    if paths.iter().any(|path| {
                        if path.as_os_str().is_empty() {
                            return true;
                        }
                        if path == Path::new("left.json") {
                            return true;
                        }
                        if path
                            .extension()
                            .is_some_and(|extension| extension == "json")
                        {
                            return path
                                .file_stem()
                                .and_then(|stem| stem.to_str())
                                .is_some_and(|id| move_id(id).is_some());
                        }
                        // An otherwise unowned bundle gets an orphan deadline. Ignore the
                        // ordinary file writes inside a bundle which still has its journal.
                        path.components().count() == 1
                            && path.to_str().is_some_and(|id| {
                                move_id(id).is_some() && !root.join(format!("{id}.json")).exists()
                            })
                    }) {
                        return;
                    }
                }
                Notice::Rescan | Notice::Failed(_) => return,
            }
        }
    }
    std::future::pending::<()>().await;
}

fn new_chat_journal(
    id: String,
    thing: String,
    name: String,
    from: String,
    to: String,
    role: Role,
    started: Millis,
) -> Journal {
    Journal {
        reservation: None,
        id,
        thing,
        name: Some(name),
        kind: Some(Kind::Chat),
        peer: match role {
            Role::From => to.clone(),
            Role::To => from.clone(),
        },
        from: Some(from),
        to: Some(to),
        role,
        stage: match role {
            Role::From => Stage::Holding,
            Role::To => Stage::Copying,
        },
        sessions: Vec::new(),
        started,
        step: None,
        failed: None,
        dropping: false,
        complete: false,
        cleanup_pending: None,
        note: None,
        sent: None,
        size: None,
        activation: None,
        set_up_since: None,
        set_up_at: None,
        verify_payloads: false,
        lane: false,
        digest: None,
        left_of: Vec::new(),
        payloads: None,
        bundle: Bundle::default(),
        extra: Map::from_iter([
            ("wasPaused".into(), false.into()),
            ("tries".into(), 0.into()),
        ]),
    }
}

async fn send(relay: &RelayHandle, view: &View, key: ComputerKey, message: Envelope) -> bool {
    if let Some(to) = view.roster.member(&key).and_then(|member| member.host()) {
        return relay.sender.mail(to, message).await.is_ok();
    }
    false
}

fn packet(id: &str, bundle: &Bundle, op: &str, extra: Value, now: Millis) -> Envelope {
    let mut movement = extra.as_object().cloned().unwrap_or_default();
    movement.insert("op".into(), op.into());
    movement.insert("id".into(), id.into());
    if let Some(generation) = bundle.generation {
        movement.insert("generation".into(), generation.into());
    }
    if let Some(hash) = bundle.hash.as_deref() {
        movement.insert("hash".into(), hash.into());
    }
    Envelope(Map::from_iter([
        ("at".into(), now.into()),
        ("move".into(), movement.into()),
    ]))
}

fn unavailable() -> Refusal {
    Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "This computer isn’t connected.",
    )
}

fn gone() -> Refusal {
    Refusal::new(StatusCode::NOT_FOUND, "It isn’t on this computer any more.")
}

fn remove_orphaned_bundles(
    run: &Path,
    seen: &mut HashMap<String, Instant>,
    now: Instant,
) -> io::Result<()> {
    let moves = run.join("moves");
    let entries = match std::fs::read_dir(&moves) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            seen.clear();
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    let mut absent = HashSet::new();
    for entry in entries {
        let entry = entry?;
        let Ok(id) = entry.file_name().into_string() else {
            continue;
        };
        if move_id(&id).is_none()
            || !entry.file_type()?.is_dir()
            || moves.join(format!("{id}.json")).try_exists()?
        {
            continue;
        }
        let since = seen.entry(id.clone()).or_insert(now);
        if now.duration_since(*since) > ORPHAN_AFTER {
            *since = now;
            files::remove_tree_synced(&entry.path())?;
        } else {
            absent.insert(id);
        }
    }
    seen.retain(|id, _| absent.contains(id));
    Ok(())
}

fn retry_state_ready(
    retries: &mut HashMap<String, RetryState>,
    row: &Journal,
    every: Millis,
    wall: Millis,
    ticks: Instant,
) -> bool {
    let interval = Duration::from_millis(every as u64);
    let state = retries.entry(row.id.clone()).or_insert_with(|| {
        let Some(stamp) = row
            .extra
            .get("againAt")
            .or_else(|| row.extra.get("sentAt"))
            .and_then(Value::as_i64)
        else {
            return RetryState::Unsent;
        };
        let elapsed = Duration::from_millis(wall.saturating_sub(stamp).clamp(0, every) as u64);
        RetryState::Sent(RetryClock {
            wall: stamp,
            since: ticks.checked_sub(elapsed).unwrap_or(ticks),
        })
    });
    match *state {
        RetryState::Unsent => true,
        RetryState::Sent(clock) => {
            clock.wall > wall || ticks.duration_since(clock.since) >= interval
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_queued_departure_cannot_fail_a_check_on_the_new_connection() {
        let before = Instant::now();
        let since = before + Duration::from_millis(1);
        let sent = RetryState::Sent(RetryClock { wall: 0, since });
        let peer = [1; 32];
        assert!(!lost_check(peer, Some(&sent), Some((peer, before))));
        assert!(!lost_check(peer, Some(&sent), Some(([2; 32], since))));
        assert!(!lost_check(peer, Some(&RetryState::Unsent), Some((peer, since))));
        assert!(lost_check(peer, Some(&sent), Some((peer, since))));
    }

    #[test]
    fn a_project_names_the_trip_once_and_never_repeats_its_family_in_each_part() {
        let id = "mov_0123456789abcdef";
        let pass = format!("5:{}", "0".repeat(64));
        let with = json!({"id":id, "pass":pass}).to_string().len();
        assert_eq!(with - json!({"id":id}).to_string().len(), 76);
        let bundle = Bundle { generation: Some(1), hash: Some(encode(&[0; 32])) };
        let bytes = |op, extra| serde_json::to_vec(&packet(id, &bundle, op, extra, 1_800_000_000_000).0).unwrap().len();
        let drop = bytes("drop", json!({"project":true}));
        assert_eq!(drop - bytes("drop", json!({})), 15);
        assert!(drop < 180);
        let size = BundleSize::new(MAX_BUNDLE_BYTES, bundle.hash.as_deref().unwrap()).unwrap();
        let part = super::super::transfer::Part {
            index: size.count() - 2, count: size.count(), encoded: encode(&vec![0; PART_BYTES as usize]),
        };
        assert_eq!(PART_BYTES, 30_000);
        assert!(bytes("part", json!(part)) < 40_200);
    }

    #[test]
    fn a_refusal_returns_one_position_even_for_thousands_of_conversations() {
        let message = "The agent is missing.";
        let bytes = |v: Value| serde_json::to_vec(&v).unwrap().len();
        let plain = bytes(json!({"ok":false,"message":message}));
        for index in [0, 2_000] {
            let answer = refused_check(&json!({"project":true}), index, Some(message.into()), || unreachable!()).unwrap();
            assert_eq!(bytes(answer) - plain, 9 + index.to_string().len());
        }
        assert_eq!(refused_check(&json!({}), 0, Some(message.into()), || unreachable!()).unwrap_err(), message);
    }

    #[test]
    fn sign_in_costs_one_flag_and_one_answer_even_with_many_side_chats() {
        use kuvo_engine::signed::{Account, First, Need, Side, Why};
        let model = json!({"providerID":"codex-cli", "id":"example"});
        let bytes = |value: &Value| serde_json::to_vec(value).unwrap().len();
        for count in [0, 2000] {
            let sides: Vec<_> = (0..count).map(|n| json!({"id":format!("ses_{n}"),"model":model})).collect();
            let mut check = json!({"kind":"bot","name":"Mira","model":model,"sides":sides});
            check_lane(&mut check, false);
            assert!(check.get("signInWaits").is_none());
            let before = bytes(&check);
            check_lane(&mut check, true);
            assert_eq!(bytes(&check) - before, 19);
        }
        let need = Need {
            account: Account { id: "codex-cli".into(), name: "Codex".into(), short_name: "Codex".into(), label: None },
            first: First::SignIn,
            side: Side::Agents,
            why: Why::Never,
        };
        let mut checked = json!({"ok":true});
        let before = bytes(&checked);
        checked["needs"] = need.shown(false, None, None);
        assert_eq!(bytes(&checked) - before, 174);
    }

    #[test]
    fn carried_records_use_the_portable_session_path_on_every_platform() {
        let home = tempfile::tempdir().unwrap();
        let id = "ses_nativeRead";
        let root = home.path().join("sessions").join(id);
        files::write_atomic(
            &root.join("session.json"),
            serde_json::to_vec(&json!({"id":id})).unwrap().as_slice(),
        )
        .unwrap();
        files::write_atomic(&root.join("messages.json"), b"[]").unwrap();
        let rows = carry_records(home.path(), &[id.into()]).unwrap();
        assert_eq!(rows, vec![json!({"info":{"id":id},"messages":[]})]);
    }

    #[test]
    fn a_waiting_badge_has_one_deadline_until_new_mail() {
        let row = new_chat_journal(
            "mov_waiting01".into(),
            "ses_waiting01".into(),
            "Chat".into(),
            "from".into(),
            "to".into(),
            Role::To,
            1_000,
        );
        assert_eq!(
            waiting_delay(&row, 21_000, None, Duration::from_secs(10)),
            Some(Duration::from_millis(80_001))
        );
        assert!(waiting_on_peer(
            &row,
            101_001,
            None,
            Duration::from_secs(91)
        ));
        // Come to wait since the last look, before it's shown: it's looked at again at once.
        assert_eq!(
            waiting_delay(&row, 101_001, None, Duration::from_secs(91)),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn unsent_steps_retry_immediately_on_reconnect_while_sent_steps_suppress_duplicates() {
        let mut retries = HashMap::new();
        let mut row = new_chat_journal(
            "mov_retry01".into(),
            "ses_retry01".into(),
            "Chat".into(),
            "from".into(),
            "to".into(),
            Role::From,
            10_000,
        );
        let t0 = Instant::now();

        // A freshly created step with no sentAt/againAt is immediately ready.
        assert!(retry_state_ready(
            &mut retries,
            &row,
            STEP_AGAIN,
            10_000,
            t0
        ));
        assert_eq!(retries.get(&row.id), Some(&RetryState::Unsent));

        // If pack() saved sentAt before a failed offline send, marking Unsent keeps it
        // immediately ready on reconnect instead of arming the 60s cooldown.
        row.extra.insert("sentAt".into(), 10_500.into());
        retries.insert(row.id.clone(), RetryState::Unsent);
        assert!(retry_state_ready(
            &mut retries,
            &row,
            STEP_AGAIN,
            12_000,
            t0 + Duration::from_secs(2),
        ));

        // Once the relay socket accepts the send, reconnecting within STEP_AGAIN must not
        // send a duplicate offer/check/switch.
        retries.insert(
            row.id.clone(),
            RetryState::Sent(RetryClock {
                wall: 12_000,
                since: t0 + Duration::from_secs(2),
            }),
        );
        assert!(!retry_state_ready(
            &mut retries,
            &row,
            STEP_AGAIN,
            14_000,
            t0 + Duration::from_secs(4),
        ));
        // After STEP_AGAIN elapses, the next scheduled retry becomes due.
        assert!(retry_state_ready(
            &mut retries,
            &row,
            STEP_AGAIN,
            72_000,
            t0 + Duration::from_secs(62),
        ));
        // A backward wall-clock jump also prompts a retry.
        assert!(retry_state_ready(
            &mut retries,
            &row,
            STEP_AGAIN,
            11_999,
            t0 + Duration::from_secs(3),
        ));
    }

    #[test]
    fn an_orphaned_bundle_is_removed_only_after_the_grace_period() {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        let moves = run.join("moves");
        let orphan = moves.join("mov_orphan");
        let active = moves.join("mov_active");
        let other = moves.join("other");
        for bundle in [&orphan, &active, &other] {
            files::write_atomic(&bundle.join("bundle.tgz"), b"a staged copy").unwrap();
        }
        files::write_atomic(&moves.join("mov_active.json"), b"{}").unwrap();
        let mut seen = HashMap::new();
        let now = Instant::now();
        for offset in [Duration::ZERO, ORPHAN_AFTER] {
            remove_orphaned_bundles(&run, &mut seen, now + offset).unwrap();
            assert!(orphan.is_dir());
        }
        remove_orphaned_bundles(&run, &mut seen, now + ORPHAN_AFTER + Duration::from_secs(1))
            .unwrap();
        assert!(!orphan.exists());
        assert!(active.join("bundle.tgz").is_file());
        assert!(other.join("bundle.tgz").is_file());
    }
}

fn carry_records(folder: &Path, ids: &[String]) -> io::Result<Vec<Value>> {
    let mut records = Vec::new();
    for id in ids {
        let root = session_files::checked_path(folder, &format!("sessions/{id}"))?;
        let info: Value =
            serde_json::from_reader(files::open_payload(&root.join("session.json"))?)?;
        let messages: Vec<Value> =
            serde_json::from_reader(files::open_payload(&root.join("messages.json"))?)?;
        if info["id"] != *id {
            return Err(io::Error::other("Its conversation didn't come whole."));
        }
        records.push(json!({"info":info,"messages":messages}));
    }
    Ok(records)
}

fn stopped(row: &Journal, id: &str) -> Option<String> {
    let commands = row.extra.get("stops")?.get(id)?.as_array()?;
    Some(format!(" Commands stopped on departure were {}.", json!(commands)))
}

fn root_of(row: &Journal) -> &str {
    row.sessions
        .first()
        .map(String::as_str)
        .unwrap_or(&row.thing)
}
pub(super) fn movable_id(kind: Kind, id: &str) -> bool {
    match kind {
        Kind::Chat => session_id(id),
        Kind::Bot => id.strip_prefix("bot_").is_some_and(|suffix| {
            !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
        }),
        Kind::Group => false,
    }
}
pub(super) fn in_project(name: &str) -> String {
    format!(
        "{name} works in one of your projects, which stays where it is. Only a bot with a folder of its own can move."
    )
}

/// One local subject lookup for both the offer and the confirmation page.
pub(super) struct Subject {
    pub root: String,
    pub name: String,
    pub lane: bool,
    pub model: Option<Model>,
    /// Its side chats (`kuvo.sideOf`), which go with it, in the order they were started.
    pub sides: Vec<SideChat>,
    /// The name of a bot that works in a project, so it can't move.
    pub in_project: Option<String>,
    pub folder: Option<PathBuf>,
    pub folder_refusal: Option<super::wake_archive::Odd>,
}
/// A side chat going with the conversation it's beside: how its words name it, and its model.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct SideChat {
    pub id: String,
    pub name: String,
    pub model: Option<Model>,
}

/// "Its side chat “Why 23505?”", or "One of its side chats" before it has a title.
fn side_name(header: &Value) -> String {
    let title = listing::plain_name(header["title"].as_str().unwrap_or_default());
    if title.is_empty() || title == "New session" || title == "Side chat" {
        "One of its side chats".into()
    } else {
        format!("Its side chat “{title}”")
    }
}

/// Why a conversation with side chats can't go to `place`, a computer whose Kuvo can't take them.
pub(super) fn sides_need_update(place: &str, what: &str) -> String {
    format!("{place} needs a newer version of Kuvo to take side chats. It updates by itself: move {what} once it has.")
}

async fn subject(
    engine: &Engine,
    agents: Option<&AgentMoves>,
    run: &Path,
    kind: Kind,
    id: &str,
) -> Result<Subject, Refusal> {
    if !movable_id(kind, id) {
        return Err(gone());
    }
    let bot = if kind == Kind::Bot {
        Some(
            agents
                .ok_or_else(unavailable)?
                .bots
                .inspect(id)
                .ok_or_else(gone)?,
        )
    } else {
        None
    };
    let root = bot
        .as_ref()
        .map(|bot| bot.root.clone())
        .unwrap_or_else(|| id.into());
    if !session_id(&root) {
        return Err(gone());
    }
    let in_project = bot
        .as_ref()
        .filter(|bot| bot.project)
        .map(|bot| bot.name.clone());
    let header = match agents {
        Some(agents) => agents
            .sessions
            .lookup(&root)
            .await
            .map_err(|_| unavailable())?,
        None => None,
    };
    let lane = header.is_some();
    let header = match (header, kind) {
        (Some(header), Kind::Chat) => check_chat(run, header, true)?,
        (Some(header), Kind::Bot) => header,
        (None, Kind::Chat) => chat(engine, run, &root).await?,
        (None, Kind::Bot) => engine
            .letter_lookup(&root)
            .await
            .map_err(|_| unavailable())?
            .ok_or_else(gone)?,
        (_, Kind::Group) => return Err(gone()),
    };
    let name = bot
        .as_ref()
        .map(|bot| bot.name.clone())
        .unwrap_or_else(|| chat_name(&header));
    let folder_refusal = if bot.is_some() && in_project.is_none() {
        let folder = wake_folder::at(run, kind, id).map_err(|_| unavailable())?;
        tokio::task::spawn_blocking(move || super::wake_archive::first_odd(&folder))
            .await
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())?
    } else {
        None
    };
    let model = bot.and_then(|bot| bot.model).or_else(|| model(&header));
    let mut sides = Vec::new();
    if let Some(agents) = agents.filter(|_| lane) {
        for id in agents.carrying.sides(&root).await.map_err(|_| unavailable())? {
            let Some(header) = agents.sessions.lookup(&id).await.map_err(|_| unavailable())? else {
                continue;
            };
            sides.push(SideChat { model: self::model(&header), name: side_name(&header), id });
        }
    }
    let folder = if kind == Kind::Chat && lane {
        let chats = chats_dir(run.parent().ok_or_else(unavailable)?);
        header
            .pointer("/location/directory")
            .or_else(|| header.get("directory"))
            .and_then(Value::as_str)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute() && !same_path(p, &chats))
    } else {
        None
    };
    Ok(Subject {
        folder,
        root,
        name,
        lane,
        model,
        sides,
        in_project,
        folder_refusal,
    })
}

/// Keeping a conversation's move failed: counted by its fixed code only.
fn moving_failed() {
    use kuvo_telemetry::catalog::{Code, Operation};
    kuvo_telemetry::classify::failed(Operation::SessionMove, Code::Other);
}
