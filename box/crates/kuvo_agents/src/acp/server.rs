//! The account's agent processes, shared by its conversations: one per launch key (the same mode,
//! skills, program and sign-in), each under a holder, carrying every session opened in it. What a
//! process says goes to the conversation whose session it names. One that's outdated (a new
//! program, a stop it can't go on from) takes no new sessions and stops once nothing uses it; one
//! nothing has used for a while stops.

use kuvo_os::timer_fires::{self, Timer};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    path::PathBuf,
    sync::{
        Arc, Mutex as Plain,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use kuvo_store::home::Home;
use serde_json::{Map, Value, json};
use tokio::{
    sync::{Mutex, Notify, mpsc, watch},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

use crate::{
    hold::{Controller, Directory, Metadata},
    rpc::{Asked, Framing, Incoming, Options, Rpc, RpcError},
};

use super::{
    flavour::{Flavour, Launch, Line},
    wire::{Capabilities, SessionUpdate, initialize},
};

use crate::process_users::{RELEASE_GRACE, Use, Users};
pub(super) const AUTHENTICATE: Duration = Duration::from_secs(300);
/// How long a stopped process, or a start under way, is waited for to end.
const ENDS: Duration = Duration::from_secs(10);
/// A process that asks for a new sign-in sooner than this after it started has lost its sign-in.
pub(super) const SIGN_IN_GRACE: Duration = Duration::from_secs(60);
/// The most updates kept for sessions being opened, before they're known.
const STAGED: usize = 1024;

/// Why a process ended.
#[derive(Clone, Debug, Default)]
pub(super) struct Exit {
    /// What it last wrote on stderr, or what stopped it.
    pub said: String,
    /// It asked for a new sign-in.
    pub asks_sign_in: bool,
    /// Sooner than [`SIGN_IN_GRACE`] after it started.
    pub young: bool,
    /// It ended by itself (not stopped here, nor for a sign-in).
    pub by_itself: bool,
    /// The connection ended without proof that the process ended.
    pub connection_lost: bool,
}

/// What made a process stop that the filter saw.
#[derive(Default)]
struct Stopping {
    asks_sign_in: bool,
}

/// An agent process, as it runs now.
pub(super) struct Process {
    pub id: u64,
    holder_id: String,
    pub key: String,
    pub rpc: Rpc,
    capabilities: std::sync::OnceLock<Capabilities>,
    /// Who it was signed in as as it started.
    pub credential: Option<String>,
    /// Its own folder, removed as it ends.
    temporary: Option<PathBuf>,
    started: Instant,
    release_at: Plain<Option<Instant>>,
    users: Users,
    idle_changes: watch::Sender<u64>,
    /// Takes no new sessions, and stops once nothing uses it.
    outdated: AtomicBool,
    stopping: Arc<Plain<Stopping>>,
    /// Its holder's record of turns under way by ACP session, and of each session open in it.
    turns: Plain<Map<String, Value>>,
    notes: Mutex<()>,
    routes_dirty: AtomicBool,
    // session/cancel is one-way. Only the prompt's answer proves the
    // cancelled parent can no longer start another child.
    cancelling: Plain<Vec<Value>>,
    // Replies can reach dispatch before the actor knows its request number.
    // Keep them through release, even while an actor is still attaching.
    answered: Plain<HashSet<Value>>,
    sessions: Plain<Map<String, Value>>,
    /// Sessions being opened in it: updates for one not yet known wait for it.
    opening: Plain<Staging>,
    /// A retired address stays closed. Explicit proof can still resolve an ambiguity.
    children: Plain<HashMap<String, ChildRoute>>,
    unclaimed: Plain<Unclaimed>,
}

#[derive(Clone, Debug, PartialEq)]
enum ChildRoute {
    Parent(String),
    Ambiguous,
    Retired,
}

#[derive(Default)]
struct Unclaimed {
    events: Vec<(String, Event)>,
    bytes: usize,
}

#[derive(Default)]
struct Staging {
    opening: usize,
    updates: VecDeque<(SessionUpdate, u64)>,
}

impl Process {
    pub(crate) fn close_children(&self, parent: &str) {
        for owner in lock(&self.children).values_mut() {
            if matches!(owner, ChildRoute::Parent(id) if id == parent) {
                *owner = ChildRoute::Retired;
            }
        }
    }

    pub fn closed(&self) -> bool {
        self.rpc.is_closed()
    }

    /// The name of what it asked on line `sequence`: the same when its holder says that line
    /// again to a next resident, and never another ask's. Its own number for a request, or the
    /// ID of the call it's about, can't tell: a new process may give either to something else.
    pub fn ask_name(&self, sequence: u64) -> String {
        format!("acp-{}-{sequence}", self.holder_id)
    }

    pub fn capabilities(&self) -> Capabilities {
        self.capabilities.get().cloned().unwrap_or_default()
    }

    pub(super) fn using(&self) -> Use {
        let used = self.users.acquire(&self.idle_changes);
        *lock(&self.release_at) = None;
        used
    }

    /// Its sessions or work changed.
    pub fn touch(&self) {
        self.idle_changes
            .send_modify(|change| *change = change.wrapping_add(1));
    }

    pub fn outdated(&self) -> bool {
        self.outdated.load(Ordering::Relaxed)
    }

    /// Takes no new sessions; stops once nothing uses it.
    pub fn retire(&self) {
        self.outdated.store(true, Ordering::Relaxed);
        self.idle_changes
            .send_modify(|change| *change = change.wrapping_add(1));
    }

    fn with_children(&self, native: &str, mut note: Value) -> Value {
        let children: Vec<_> = lock(&self.children).iter()
            .filter(|(_, owner)| matches!(owner, ChildRoute::Parent(id) if id == native)).map(|(id, _)| id.clone()).collect();
        if !children.is_empty() { note["state"]["children"] = json!(children); }
        note
    }

    // Dispatch must keep draining RPC even while another prompt owns notes
    // and waits for its ID. Coalesce route changes behind that same writer.
    fn save_routes(self: &Arc<Self>) {
        if self.routes_dirty.swap(true, Ordering::AcqRel) { return; }
        let process = self.clone();
        tokio::spawn(async move {
            let _writer = process.notes.lock().await;
            process.routes_dirty.store(false, Ordering::Release);
            let turns = {
                let mut turns = lock(&process.turns);
                for (native, note) in turns.iter_mut() {
                    *note = process.with_children(native, note.take());
                }
                turns.clone()
            };
            process.record(turns).await;
        });
    }

    async fn record(&self, turns: Map<String, Value>) {
        let pending = lock(&self.cancelling).clone();
        self.rpc.note(Metadata::from_iter([
            ("turns".into(), Value::Object(turns)),
            ("cancelling".into(), Value::Array(pending)),
        ])).await;
    }

    fn answered_cancelled_prompt(self: &Arc<Self>, id: &Value, prompt: bool) -> bool {
        let mut pending = lock(&self.cancelling);
        let Some(at) = pending.iter().position(|request| request == id && !id.is_null()) else {
            if prompt { lock(&self.answered).insert(id.clone()); }
            return false;
        };
        pending.swap_remove(at);
        drop(pending);
        self.save_routes();
        true
    }

    pub async fn note_turn(&self, session: &str, note: Value) {
        let _notes = self.notes.lock().await;
        let turns = change(&self.turns, session, Some(self.with_children(session, note)));
        self.record(turns).await;
    }

    /// Transfer ownership before the route goes idle. Stop and even a native
    /// transcript can end our turn without answering the outstanding prompts.
    pub async fn end_turn(&self, session: &str, request: Option<&Value>) {
        let _notes = self.notes.lock().await;
        let turns = {
            let mut turns = lock(&self.turns);
            let note = turns.remove(session);
            let mut pending = lock(&self.cancelling);
            let mut answered = lock(&self.answered);
            // Compaction has a request but no saved turn. A legacy turn
            // without a number stays ambiguous for this process.
            let current = request.or_else(|| note.as_ref().map(|n| &n["request"]));
            let earlier = note.as_ref().and_then(|n| n["earlier"].as_array());
            for id in current.into_iter().chain(earlier.into_iter().flatten()) {
                if !answered.remove(id) && !pending.contains(id) { pending.push(id.clone()); }
            }
            turns.clone()
        };
        self.record(turns).await;
    }

    /// The holder must know which answer ends the turn from the first
    /// moment it can pass the prompt on. Serialize changes across sessions
    /// sharing this process until the RPC connection has assigned the ID.
    pub(super) async fn prompt(&self, session: &str, params: Value, note: Value) -> Result<u64, crate::rpc::Failure> {
        let _notes = self.notes.lock().await;
        let turns = change(&self.turns, session, Some(self.with_children(session, note)));
        let meta = Metadata::from_iter([("turns".into(), Value::Object(turns))]);
        let id = self.rpc.send_noted("session/prompt", Some(params), Some((session, meta))).await?;
        if let Some(note) = lock(&self.turns).get_mut(session) {
            note["request"] = json!(id);
        }
        Ok(id)
    }

    /// Keeps what `session` is in it (its conversation, what it offered, what it has going).
    pub(crate) async fn note_session(&self, session: &str, note: Option<Value>) {
        let _notes = self.notes.lock().await;
        if lock(&self.sessions).get(session) == note.as_ref() {
            return;
        }
        if note.is_none() {
            lock(&self.children).insert(session.into(), ChildRoute::Retired);
        }
        let sessions = change(&self.sessions, session, note);
        self.rpc
            .note(Metadata::from_iter([(
                "sessions".into(),
                Value::Object(sessions),
            )]))
            .await;
    }

    pub fn session_note(&self, session: &str) -> Option<Value> {
        lock(&self.sessions).get(session).cloned()
    }

    pub(crate) fn turn_note(&self, session: &str) -> Option<Value> {
        lock(&self.turns).get(session).cloned()
    }

    /// Where the earliest turn under way in it began: what the next resident replays from.
    pub fn earliest_turn(&self) -> Option<u64> {
        lock(&self.turns)
            .values()
            .filter_map(|note| note["from"].as_u64())
            .min()
    }

    /// A session is being opened: updates for sessions not known yet wait, until `opened`.
    pub fn opening(&self) {
        lock(&self.opening).opening += 1;
    }

    pub fn young(&self) -> bool {
        self.started.elapsed() < SIGN_IN_GRACE
    }
}

fn change(map: &Plain<Map<String, Value>>, key: &str, value: Option<Value>) -> Map<String, Value> {
    let mut map = lock(map);
    match value {
        Some(value) => map.insert(key.to_owned(), value),
        None => map.remove(key),
    };
    map.clone()
}

/// What a conversation hears from the process it's in.
pub(super) enum Event {
    Gap,
    Update {
        process: u64,
        update: SessionUpdate,
        sequence: u64,
    },
    Request {
        process: Arc<Process>,
        id: Value,
        method: String,
        params: Value,
        /// Its holder's number for the line it came on.
        sequence: u64,
    },
    /// An answer to a request an earlier resident sent: a prompt it took up ends with it.
    Answer {
        process: u64,
        id: Value,
        answer: Result<Value, RpcError>,
    },
    Stopped {
        process: u64,
        exit: Exit,
    },
}

/// A conversation, as what its processes say finds it.
pub(super) struct Route {
    /// Its session in the agent.
    pub native: Option<String>,
    pub process: Option<u64>,
    /// In a turn, or keeping work going: its process isn't to stop meanwhile.
    pub busy: Arc<AtomicBool>,
    pub events: mpsc::UnboundedSender<Event>,
}

#[derive(Default)]
struct Slots {
    processes: Vec<Arc<Process>>,
}

pub(super) struct Shared {
    pub flavour: Arc<dyn Flavour>,
    pub home: Home,
    pub holder_binary: PathBuf,
    pub provider: String,
    slots: Mutex<Slots>,
    /// One start at a time: the others wait for it, and may share it.
    starting: Mutex<()>,
    pub(super) mail: crate::mailbox::Mailboxes<Process, Event>,
    routes: Plain<HashMap<String, Route>>,
    next: AtomicU64,
    /// Shut down (or let go of) this many times: a start under way then fails, and stops its own.
    shutdowns: watch::Sender<u64>,
    idle_check: AtomicBool,
    idle_changes: watch::Sender<u64>,
}

impl Shared {
    pub fn new(
        flavour: Arc<dyn Flavour>,
        home: Home,
        holder_binary: PathBuf,
        provider: String,
    ) -> Arc<Self> {
        Arc::new(Self {
            flavour,
            home,
            holder_binary,
            provider,
            slots: Mutex::default(),
            starting: Mutex::new(()),
            mail: Default::default(),
            routes: Plain::default(),
            next: AtomicU64::new(0),
            shutdowns: watch::Sender::new(0),
            idle_check: AtomicBool::new(false),
            idle_changes: watch::Sender::new(0),
        })
    }

    pub fn name(&self) -> &'static str {
        self.flavour.name()
    }

    pub fn routes(&self) -> std::sync::MutexGuard<'_, HashMap<String, Route>> {
        lock(&self.routes)
    }

    fn used(&self, process: &Process) -> bool {
        process.users.any()
            || self.mail.pending(process.id)
            || self.routes().values().any(|route| route.process == Some(process.id))
    }

    pub(super) fn note_activity(&self) {
        self.idle_changes
            .send_modify(|change| *change = change.wrapping_add(1));
    }

    /// Whether a turn or kept work uses `process`.
    fn busy(&self, process: u64) -> bool {
        self.routes()
            .values()
            .any(|route| route.process == Some(process) && route.busy.load(Ordering::Relaxed))
    }

    /// Its session `native` is known in `process` from now on, for `session`: what it said of it
    /// before it was known comes back (`keep`: as it came; otherwise, a load's replay, dropped).
    pub fn opened(
        &self,
        process: &Process,
        session: &str,
        native: Option<&str>,
        keep: bool,
    ) -> Vec<(SessionUpdate, u64)> {
        let mut routes = self.routes();
        if let Some(route) = routes.get_mut(session) {
            route.native = native.map(str::to_owned);
            route.process = Some(process.id);
        }
        let mut staging = lock(&process.opening);
        staging.opening = staging.opening.saturating_sub(1);
        let mut taken = Vec::new();
        if let Some(native) = native {
            let mut rest = VecDeque::new();
            for (update, sequence) in staging.updates.drain(..) {
                if update.session.as_deref() == Some(native) {
                    taken.push((update, sequence));
                } else {
                    rest.push_back((update, sequence));
                }
            }
            staging.updates = rest;
        }
        if staging.opening == 0 {
            staging.updates.clear();
        }
        drop(staging);
        drop(routes);
        process.touch();
        if keep { taken } else { Vec::new() }
    }

    /// The process conversations started with this launch key share: a live one that takes
    /// sessions, or one started now.
    pub async fn process(
        self: &Arc<Self>,
        key: &str,
        launch: impl FnOnce() -> io::Result<Launch> + Send + 'static,
        cancel: &CancellationToken,
    ) -> io::Result<(Arc<Process>, Use)> {
        let shutdowns = *self.shutdowns.borrow();
        let _starting = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(stopped(self.name())),
            lock = self.starting.lock() => lock,
        };
        if *self.shutdowns.borrow() != shutdowns {
            return Err(stopped(self.name()));
        }
        {
            let mut slots = self.slots.lock().await;
            slots.processes.retain(|process| !process.closed());
            if let Some(process) = slots
                .processes
                .iter()
                .find(|process| process.key == key && !process.outdated())
            {
                return Ok((process.clone(), process.using()));
            }
        }
        self.watch_idle();
        let launch = tokio::task::spawn_blocking(launch)
            .await
            .map_err(io::Error::other)??;
        let process = self.start(key, launch, shutdowns, cancel).await?;
        let mut slots = self.slots.lock().await;
        if *self.shutdowns.borrow() != shutdowns {
            drop(slots);
            process.rpc.stop().await;
            return Err(stopped(self.name()));
        }
        let used = process.using();
        slots.processes.push(process.clone());
        Ok((process, used))
    }

    /// The processes running now.
    pub async fn running(&self) -> Vec<Arc<Process>> {
        let slots = self.slots.lock().await;
        slots
            .processes
            .iter()
            .filter(|process| !process.closed())
            .cloned()
            .collect()
    }

    async fn start(
        self: &Arc<Self>,
        key: &str,
        launch: Launch,
        shutdowns: u64,
        cancel: &CancellationToken,
    ) -> io::Result<Arc<Process>> {
        let mut halted = self.shutdowns.subscribe();
        let Launch {
            mut start,
            temporary,
            credential,
        } = launch;
        let mut meta = json!({
            "kind": self.flavour.kind().name(), "provider": self.provider, "key": key,
            "turns": {}, "sessions": {}, "initialized": false,
        });
        if let Some(version) = self.flavour.version() {
            meta["version"] = version.into();
        }
        if let Some(temporary) = &temporary {
            meta["temporary"] = temporary.to_string_lossy().into_owned().into();
        }
        if let Some(credential) = &credential {
            meta["credential"] = credential.clone().into();
        }
        start
            .meta
            .extend(meta.as_object().cloned().unwrap_or_default());
        let staged = match self.flavour.program() {
            Some(definition) => super::local::from_kuvos_copy(&self.home, self.flavour.kind(), definition, &mut start).await?,
            None => None,
        };
        let controller = match Directory::for_home(&self.home)
            .start_cancellable(&self.holder_binary, start, async {
                tokio::select! {
                    () = cancel.cancelled() => {},
                    _ = halted.wait_for(|now| *now != shutdowns) => {},
                }
            })
            .await
        {
            Ok(controller) => {
                drop(staged);
                controller
            }
            Err(error) => {
                drop(staged);
                remove(temporary);
                return Err(error);
            }
        };
        let process = self.serve(
            controller,
            key.to_owned(),
            credential,
            temporary,
            None,
            1 << 30,
            Map::new(),
            Map::new(),
        );
        let said = initialize(self.flavour.file_system());
        let initialize = process
            .rpc
            .starting("initialize", said);
        let initialized = tokio::select! {
            initialized = initialize => initialized.map_err(|failure| self.failed(&process, failure)),
            () = cancel.cancelled() => Err(stopped(self.name())),
            _ = halted.wait_for(|now| *now != shutdowns) => Err(stopped(self.name())),
        };
        match initialized {
            Ok(init) => {
                let _ = process.capabilities.set(Capabilities::read(&init));
            }
            Err(error) => {
                process.rpc.abort_start().await;
                return Err(error);
            }
        }
        if self.flavour.authenticates_first()
            && let Err(error) = self.authenticate(&process).await
        {
            process.rpc.stop().await;
            return Err(error);
        }
        process
            .rpc
            .note(Metadata::from_iter([
                ("initialized".into(), Value::Bool(true)),
                ("capabilities".into(), process.capabilities().to_value()),
            ]))
            .await;
        Ok(process)
    }

    /// Asks it to sign in the way it does. Its refusal that says the sign-in is gone ends it here.
    pub async fn authenticate(&self, process: &Process) -> io::Result<()> {
        let Some(method) = self.flavour.auth_method(&process.capabilities()) else {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} isn't signed in. Sign in again in Settings › Accounts.",
                    self.name()
                ),
            ));
        };
        match process
            .rpc
            .request(
                "authenticate",
                Some(json!({"methodId": method})),
                Some(AUTHENTICATE),
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(crate::rpc::Failure::Refused(error)) if self.flavour.sign_in_refused(&error) => {
                self.flavour.sign_in_ended();
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "{} needs you to sign in again: Settings › Accounts.",
                        self.name()
                    ),
                ))
            }
            Err(failure) => Err(self.failed(process, failure)),
        }
    }

    /// Why a request found no answer, in the words that stopped it when a line did.
    pub fn failed(&self, process: &Process, failure: crate::rpc::Failure) -> io::Error {
        let stopping = lock(&process.stopping);
        if stopping.asks_sign_in {
            return io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} needs you to sign in again: Settings › Accounts.",
                    self.name()
                ),
            );
        }
        if matches!(failure, crate::rpc::Failure::Closed(_)) && process.rpc.confirmed_gone() {
            crate::session::process_lost(io::Error::from(failure))
        } else {
            failure.into()
        }
    }

    /// A process an earlier resident left held, this resident's own again as it is. One running an
    /// older staged version is marked outdated so its running turns finish while new turns launch
    /// the current version.
    pub async fn adopt(
        self: &Arc<Self>,
        controller: Controller,
        program_path: &std::path::Path,
        legacy_holder: bool,
    ) -> io::Result<Arc<Process>> {
        let meta = controller.welcome.meta.clone();
        let first = controller
            .welcome
            .generation
            .saturating_mul(1 << 24)
            .saturating_add(1 << 30);
        let key = meta
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let credential = meta
            .get("credential")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let capabilities = meta.get("capabilities").map(Capabilities::read);
        let temporary = meta
            .get("temporary")
            .and_then(Value::as_str)
            .map(PathBuf::from);
        let object = |name: &str| {
            meta.get(name)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default()
        };
        // Older holders only have the native child in the parent's tool row.
        let mut turns = object("turns");
        let store = crate::session_store::SessionStore::new(self.home.root().join("agents/sessions"));
        for note in turns.values_mut() {
            if note["state"]["children"].is_array() { continue; }
            let (Some(session), Some(turn)) = (note["session"].as_str(), note["turn"].as_str()) else { continue };
            if let Ok(Some(open)) = store.open_turn_for(session, turn).await {
                let children: Vec<_> = open.rows.iter().flat_map(|row| row["content"].as_array().into_iter().flatten())
                    .filter(|part| part["type"] == "tool" && part["name"] == "subagent")
                    .filter_map(|part| part["id"].as_str()?.strip_prefix("acp-subagent:")).collect();
                if !children.is_empty() { note["state"]["children"] = json!(children); }
            }
        }
        let process = self.serve(
            controller,
            key,
            credential,
            temporary,
            capabilities,
            first,
            turns,
            object("sessions"),
        );
        // COMPAT(2027-03-11): Take up the older ACP holder record. Goes once no supported old holder can remain or be resumed.
        if legacy_holder
            || crate::program_updates::store::is_outdated_executable(
                self.home.root(),
                self.flavour.kind().name(),
                program_path,
            )
        {
            process.retire();
        }
        self.slots.lock().await.processes.push(process.clone());
        self.watch_idle();
        self.note_activity();
        Ok(process)
    }

    /// One an earlier resident left as it started, never initialized: of no use.
    pub async fn discard(&self, controller: Controller) {
        let (rpc, _incoming) = Rpc::over(
            controller,
            Options {
                framing: Framing::JsonRpc2,
                first_id: 1,
                filter: None,
            },
        );
        rpc.stop().await;
        rpc.ended(ENDS).await;
    }

    #[allow(clippy::too_many_arguments)]
    fn serve(
        self: &Arc<Self>,
        controller: Controller,
        key: String,
        credential: Option<String>,
        temporary: Option<PathBuf>,
        capabilities: Option<Capabilities>,
        first_id: u64,
        turns: Map<String, Value>,
        sessions: Map<String, Value>,
    ) -> Arc<Process> {
        let stopping = Arc::new(Plain::new(Stopping::default()));
        let stop = Arc::new(Notify::new());
        let filter = {
            let flavour = self.flavour.clone();
            let stopping = stopping.clone();
            let stop = stop.clone();
            Box::new(move |line: &str| match flavour.line(line) {
                Line::Protocol => true,
                Line::AsksSignIn => {
                    lock(&stopping).asks_sign_in = true;
                    stop.notify_one();
                    false
                }
            })
        };
        let cancelling = controller.welcome.meta.get("cancelling")
            .and_then(Value::as_array).cloned().unwrap_or_default();
        let holder_id = controller.holder_id.clone();
        let (rpc, mut incoming, start) = Rpc::before_reading(
            controller,
            Options {
                framing: Framing::JsonRpc2,
                first_id,
                filter: Some(filter),
            },
        );
        let mut requests = crate::mailbox::requests(&turns);
        let mut children = HashMap::new();
        for (parent, note) in &turns {
            for child in note["state"]["children"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                let owner = children.entry(child.to_owned()).or_insert_with(|| ChildRoute::Parent(parent.clone()));
                if !matches!(owner, ChildRoute::Parent(id) if id == parent) { *owner = ChildRoute::Ambiguous; }
            }
        }
        let process = Arc::new(Process {
            id: self.next.fetch_add(1, Ordering::Relaxed) + 1,
            holder_id,
            key,
            rpc,
            capabilities: capabilities
                .map(std::sync::OnceLock::from)
                .unwrap_or_default(),
            credential,
            temporary,
            started: Instant::now(),
            release_at: Plain::new(None),
            users: Users::default(),
            idle_changes: self.idle_changes.clone(),
            outdated: AtomicBool::new(false),
            stopping,
            turns: Plain::new(turns),
            notes: Mutex::new(()),
            routes_dirty: AtomicBool::new(false),
            cancelling: Plain::new(cancelling),
            answered: Plain::default(),
            sessions: Plain::new(sessions),
            opening: Plain::default(),
            children: Plain::new(children),
            unclaimed: Plain::default(),
        });
        self.mail.reserve_turns(process.id, &process, &lock(&process.turns));
        self.mail.reserve_turns(process.id, &process, &lock(&process.sessions));
        start();
        let shared = Arc::downgrade(self);
        let own = Arc::downgrade(&process);
        tokio::spawn(async move {
            loop {
                let message = tokio::select! {
                    message = incoming.recv() => message,
                    () = stop.notified() => {
                        if let Some(process) = own.upgrade() {
                            tokio::spawn(async move { process.rpc.stop().await; });
                        }
                        continue;
                    }
                };
                let (Some(message), Some(shared), Some(process)) =
                    (message, shared.upgrade(), own.upgrade())
                else {
                    return;
                };
                let native = match &message {
                    Incoming::Stray { id, .. } => requests.remove(id),
                    Incoming::Notification { params, .. } | Incoming::Request { params, .. } =>
                        params["sessionId"].as_str().or_else(|| params["params"]["sessionId"].as_str()).map(str::to_owned),
                    _ => None,
                };
                shared.dispatch(&process, native.as_deref(), message).await;
            }
        });
        process
    }

    pub(super) fn listen(&self, id: u64, session: &str) {
        if let Some(route) = self.routes().get(session) {
            let process = self.mail.process(session);
            self.mail.attach(id, session, &route.events);
            if let Some(p) = process { self.close_unclaimed(&p); }
        }
        self.note_activity();
    }

    pub(super) async fn discard_mail(&self, process: &Process, native: &str, session: &str) {
        let dropped = {
            let mut routes = self.routes();
            if let Some(route) = routes.get_mut(session).filter(|r| r.process == Some(process.id)) {
                route.process = None;
            }
            // This is a known root, never a previously unseen child of a neighbour.
            lock(&process.children).insert(native.into(), ChildRoute::Retired);
            process.close_children(native);
            let dropped = self.mail.take(process.id, session);
            self.close_unclaimed(process);
            dropped
        };
        for event in dropped { Self::decline(event).await; }
        self.note_activity();
    }

    async fn decline(event: Event) {
        if let Event::Request { process, id, method, sequence, .. } = event {
            process.rpc.answer(Asked { id, sequence }, unrouted(&method)).await;
        }
    }

    // Under the same lock as attach. Once the last saved route is open,
    // a child still without an owner cannot belong to a future neighbour.
    fn close_unclaimed(&self, process: &Process) {
        if self.mail.pending(process.id) { return; }
        let mut children = lock(&process.children);
        for (id, event) in std::mem::take(&mut *lock(&process.unclaimed)).events {
            children.entry(id).or_insert(ChildRoute::Ambiguous);
            if matches!(event, Event::Request { .. }) { tokio::spawn(Self::decline(event)); }
        }
    }

    fn send(&self, process: &Process, routes: &HashMap<String, Route>, native: Option<&str>, event: Event) -> Option<Event> {
        let event = if let Some(native) = native {
            self.mail.post_output(process.id, native, event, |e| match e {
                Event::Update { update, .. } => Some(update.bytes()),
                _ => None,
            }, |e| match e {
                Event::Update { update, .. } => update.keep_end(),
                _ => false,
            }, Event::Gap)?
        } else { event };
        let Some(sender) = route_in(routes, process, native) else { return Some(event) };
        sender.send(event).err().map(|failed| failed.0)
    }

    /// Choose the owner before looking for a reader. A saved route is as
    /// much a candidate as a running one, regardless of attachment order.
    fn route_event(&self, process: &Process, native: Option<&str>, params: &Value, event: Event)
        -> (Option<Event>, Option<String>) {
        let routes = self.routes();
        let Some(native) = native else {
            let turns = lock(&process.turns);
            if !lock(&process.cancelling).is_empty() || self.mail.pending(process.id) && turns.len() != 1 { return (Some(event), None); }
            let only = (turns.len() == 1).then(|| turns.keys().next().unwrap().clone());
            drop(turns);
            return (self.send(process, &routes, only.as_deref(), event), None);
        };
        let here = |r: &&Route| r.process == Some(process.id);
        let known = |id: &str| routes.values().filter(here).any(|r| r.native.as_deref() == Some(id))
            || lock(&process.turns).contains_key(id) || lock(&process.sessions).contains_key(id);
        if known(native) {
            return (self.send(process, &routes, Some(native), event), None);
        }
        let named = [params, &params["_meta"], &params["update"], &params["update"]["_meta"]].into_iter()
            .find_map(|data| data["parentSessionId"].as_str().or_else(|| data["parentSessionID"].as_str()));
        match lock(&process.children).get(native).cloned() {
            Some(ChildRoute::Parent(parent)) => return (self.send(process, &routes, Some(&parent), event), None),
            Some(ChildRoute::Retired) => return (Some(event), None),
            Some(ChildRoute::Ambiguous) if named.is_none() => return (Some(event), None),
            _ => {}
        }
        let selected = if let Some(parent) = named {
            known(parent).then(|| parent.to_owned())
        } else {
            // Only an unknown address could belong to the session opening.
            let mut opening = lock(&process.opening);
            if opening.opening > 0 {
                return match event {
                    Event::Update { update, sequence, .. } => {
                        if opening.updates.len() < STAGED { opening.updates.push_back((update, sequence)); }
                        (None, None)
                    }
                    other => (Some(other), None),
                };
            }
            drop(opening);
            // Titles and usage can precede a child's first actual output.
            if matches!(&event, Event::Update { update, .. } if update.replay || !matches!(update.update,
                super::wire::Update::UserChunk(_) | super::wire::Update::Chunk { .. } | super::wire::Update::Tool(_))) {
                return (Some(event), None);
            }
            let mut parents: HashSet<_> = lock(&process.turns).keys().cloned().collect();
            parents.extend(routes.values().filter(here).filter(|r| r.busy.load(Ordering::Acquire))
                .filter_map(|r| r.native.clone()));
            if parents.len() <= 1 && lock(&process.cancelling).is_empty()
                && !lock(&process.unclaimed).events.iter().any(|(id, _)| id == native) {
                if parents.is_empty() || !matches!(event, Event::Update { .. }) { return (Some(event), None); }
                parents.into_iter().next()
            } else { None }
        };
        let mut waiting = lock(&process.unclaimed);
        let Some(parent) = selected else {
            if self.mail.pending(process.id) && waiting.events.len() < STAGED {
                waiting.bytes = waiting.bytes.saturating_add(params.to_string().len());
                if waiting.bytes <= 32 << 20 {
                    waiting.events.push((native.into(), event));
                    return (None, None);
                }
            }
            lock(&process.children).insert(native.into(), ChildRoute::Ambiguous);
            return (Some(event), None);
        };
        lock(&process.children).insert(native.into(), ChildRoute::Parent(parent.clone()));
        for (_, earlier) in waiting.events.extract_if(.., |(id, _)| id == native) {
            if let Some(event) = self.send(process, &routes, Some(&parent), earlier) { tokio::spawn(Self::decline(event)); }
        }
        (self.send(process, &routes, Some(&parent), event), Some(parent))
    }

    async fn dispatch(self: &Arc<Self>, process: &Arc<Process>, native: Option<&str>, message: Incoming) {
        match message {
            Incoming::Notification {
                method,
                params,
                sequence,
            } if method == "session/update" => {
                let update = SessionUpdate::read(&params);
                let event = Event::Update { process: process.id, update, sequence };
                let (_, parent) = self.route_event(process, native, &params, event);
                if parent.is_some() { process.save_routes(); }
            }
            Incoming::Notification { .. } => {}
            Incoming::Request {
                id,
                method,
                params,
                sequence,
            } => {
                let event = Event::Request { process: process.clone(), id, method, params: params.clone(), sequence };
                let (missed, parent) = self.route_event(process, native, &params, event);
                if parent.is_some() { process.save_routes(); }
                if let Some(event) = missed { tokio::spawn(Self::decline(event)); }
            }
            Incoming::Answer { id, answer, .. } => {
                let routes = self.routes();
                if process.answered_cancelled_prompt(&Value::from(id), true) { return; }
                for route in routes.values()
                    .filter(|route| route.process == Some(process.id))
                {
                    let _ = route.events.send(Event::Answer {
                        process: process.id,
                        id: id.into(),
                        answer: answer.clone(),
                    });
                }
            }
            Incoming::Stray { id, answer } => {
                let routes = self.routes();
                if !process.answered_cancelled_prompt(&id, native.is_some()) && native.is_some() {
                    self.send(process, &routes, native, Event::Answer { process: process.id, id, answer });
                }
            }
            Incoming::Exited { code, signal } => {
                self.slots
                    .lock()
                    .await
                    .processes
                    .retain(|running| running.id != process.id);
                self.note_activity();
                let gone = process.rpc.confirmed_gone_after_loss().await;
                let stopping = lock(&process.stopping);
                let stderr = process.rpc.stderr();
                let lines: Vec<_> = stderr.trim().lines().collect();
                let said = lines[lines.len().saturating_sub(3)..].join("\n");
                let connection_lost = code == -1 && signal.as_deref() == Some("lost")
                    && !gone;
                let exit = Exit {
                    said: if stopping.asks_sign_in {
                        format!(
                            "{} needs you to sign in again: Settings › Accounts.",
                            self.name()
                        )
                    } else if connection_lost {
                        format!("Lost the connection to {}. Its previous process may still be running, so the turn was not restarted.", self.name())
                    } else {
                        said
                    },
                    asks_sign_in: stopping.asks_sign_in,
                    young: process.young(),
                    by_itself: gone && !stopping.asks_sign_in,
                    connection_lost,
                };
                drop(stopping);
                if exit.asks_sign_in && exit.young {
                    self.flavour.sign_in_ended();
                }
                let routes = self.routes();
                let stopped = || Event::Stopped { process: process.id, exit: exit.clone() };
                let waiting = self.mail.broadcast(process.id, stopped);
                for (session, route) in routes.iter() {
                    if route.process == Some(process.id) && !waiting.contains(session) {
                        let _ = route.events.send(stopped());
                    }
                }
                remove(process.temporary.clone());
            }
        }
    }

    /// Stop idle and outdated processes at their real deadlines or on a route/turn change.
    fn watch_idle(self: &Arc<Self>) {
        if self.idle_check.swap(true, Ordering::Relaxed) {
            return;
        }
        let shared = Arc::downgrade(self);
        let mut changes = self.idle_changes.subscribe();
        tokio::spawn(async move {
            loop {
                let Some(here) = shared.upgrade() else {
                    return;
                };
                here.stop_quiet().await;
                let next = {
                    let slots = here.slots.lock().await;
                    slots.processes.iter().filter_map(|process| *lock(&process.release_at)).min()
                };
                drop(here);
                tokio::select! {
                    changed = changes.changed() => if changed.is_err() { return; },
                    _ = async { match next {
                        Some(at) => timer_fires::sleep_until(Timer::AcpServerExpiry, at).await,
                        None => std::future::pending().await,
                    } } => {},
                }
            }
        });
    }

    /// Stops outdated processes once their work ends, and released processes after a short grace.
    pub(crate) async fn stop_quiet(&self) {
        let mut slots = self.slots.lock().await;
        let mut stopping = Vec::new();
        for process in &slots.processes {
            let mut release = lock(&process.release_at);
            if process.outdated() {
                *release = None;
                if !self.busy(process.id)
                    && !process.users.any()
                    && !self.mail.pending(process.id)
                {
                    stopping.push(process.clone());
                }
            } else if self.used(process) {
                *release = None;
            } else if *release.get_or_insert_with(|| Instant::now() + RELEASE_GRACE)
                <= Instant::now()
            {
                stopping.push(process.clone());
            }
        }
        slots
            .processes
            .retain(|process| !stopping.iter().any(|stop| stop.id == process.id));
        drop(slots);
        for process in stopping {
            eprintln!(
                "Stopping {}: {}",
                self.name(),
                if process.outdated() {
                    "outdated"
                } else {
                    "idle"
                }
            );
            process.rpc.stop().await;
        }
    }

    /// Every process now: none takes new sessions, each stops once quiet.
    pub(crate) async fn retire_all(&self) {
        for process in self.running().await {
            process.retire();
        }
        self.stop_quiet().await;
    }

    /// A start under way fails, and stops what it started.
    pub fn halt(&self) {
        self.shutdowns.send_modify(|count| *count += 1);
    }

    /// Stops every process (and one starting: its start then fails).
    pub async fn shutdown(&self) {
        self.halt();
        let _ = tokio::time::timeout(ENDS, self.starting.lock()).await;
        let processes = std::mem::take(&mut self.slots.lock().await.processes);
        self.note_activity();
        for process in processes {
            eprintln!("Stopping {}: shutdown", self.name());
            process.rpc.stop().await;
            process.rpc.ended(ENDS).await;
        }
    }

    /// Lets go of every process for the next resident, as they are.
    pub async fn detach(&self) {
        self.halt();
        self.slots.lock().await.processes.clear();
        self.note_activity();
    }

    /// A turn taken up that no conversation here goes on with: cancelled in the agent, and the
    /// lines of the others come.
    pub async fn let_go(&self, session: &str) -> io::Result<()> {
        let processes = match self.mail.process(session) {
            Some(process) => vec![process],
            None => self.running().await,
        };
        for process in processes {
            let native = lock(&process.turns)
                .iter()
                .find(|(_, note)| note["session"] == session)
                .map(|(native, _)| native.clone());
            let Some(native) = native else { continue };
            self.discard_mail(&process, &native, session).await;
            process.end_turn(&native, None).await;
            process
                .rpc
                .notify("session/cancel", Some(json!({"sessionId": native})))
                .await;
        }
        Ok(())
    }
}

/// What the agent hears when no conversation takes its request.
fn unrouted(method: &str) -> Result<Value, RpcError> {
    match method {
        "session/request_permission" => Ok(json!({"outcome": {"outcome": "cancelled"}})),
        "elicitation/create" => Ok(json!({"action": "decline"})),
        _ => Err(RpcError::not_found(method)),
    }
}

/// The conversation `native` is in `process`, or (unnamed) the one conversation in it.
fn route_in(
    routes: &HashMap<String, Route>,
    process: &Process,
    native: Option<&str>,
) -> Option<mpsc::UnboundedSender<Event>> {
    let mut in_it = routes
        .values()
        .filter(|route| route.process == Some(process.id));
    match native {
        Some(native) => in_it
            .find(|route| route.native.as_deref() == Some(native))
            .map(|route| route.events.clone()),
        None => {
            let only = in_it.next()?;
            in_it.next().is_none().then(|| only.events.clone())
        }
    }
}

fn remove(folder: Option<PathBuf>) {
    if let Some(folder) = folder {
        let _ = std::fs::remove_dir_all(folder);
    }
}

pub(super) fn lock<T>(value: &Plain<T>) -> std::sync::MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|poison| poison.into_inner())
}

pub(super) fn stopped(name: &str) -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, format!("{name} stopped."))
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn acp_recovery_orders() {
    use crate::{hold::{Replay, stand_in::Wire}, recovery_cases::{orders, Step::*}};
    let scratch = tempfile::tempdir().unwrap();
    let home = Home::new(scratch.path().join("home")).unwrap();
    let flavour = super::antigravity::Antigravity::new(home.clone(), "agy".into(), None, "unused".into(), None);
    let shared = Shared::new(Arc::new(flavour), home, "unused".into(), "agy".into());
    for order in orders(&[Ask, Answer, Child, Finish]) {
        let (wire, agent) = Wire::start().await;
        let controller = wire.holders.adopt(&agent.record(), Replay::Idle).await.unwrap();
        let turns = json!({"a":{"session":"a","request":19,"earlier":[18],"from":0,"state":{"children":["saved-child"]}},"b":{"session":"b","from":0}});
        let process = shared.serve(controller, "key".into(), None, None, None, 100,
            turns.as_object().unwrap().clone(), Map::new());
        shared.slots.lock().await.processes.push(process.clone());
        let route = |native: &str| {
            let (events, read) = mpsc::unbounded_channel();
            shared.routes().insert(native.into(), Route {
                native: Some(native.into()), process: Some(process.id), events, busy: Arc::new(AtomicBool::new(true)),
            });
            read
        };
        let mut live = route("live");
        let question = |id: i32, name: &str| json!({"id":id,"method":"session/request_permission","params":{"sessionId":name}});
        agent.say(r#"{"method":"session/update","params":{"sessionId":"b","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"private"}}}}"#).await;
        agent.say(&question(6,"b").to_string()).await;
        agent.say(&question(8,"live").to_string()).await;
        assert!(matches!(tokio::time::timeout(Duration::from_secs(3), live.recv()).await, Ok(Some(Event::Request { id, .. })) if id==8));
        shared.let_go("b").await.unwrap();
        agent.say(&question(9,"live").to_string()).await;
        assert!(matches!(tokio::time::timeout(Duration::from_secs(3), live.recv()).await, Ok(Some(Event::Request { id, .. })) if id==9),
            "a closed session was mistaken for a child");
        // A's mailbox exists, but only B's neighbour has attached.
        let child = |id: &str| json!({"method":"session/update","params":{"sessionId":id,
            "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"private"}}}});
        agent.say(&child("unknown").to_string()).await;
        agent.say(&child("saved-child").to_string()).await;
        if order == [Ask, Answer, Child, Finish, Exit, Attach] {
            agent.say(&child("identified").to_string()).await;
            let mut proof = question(12, "identified");
            proof["params"]["parentSessionId"] = json!("a");
            agent.say(&proof.to_string()).await;
        }
        agent.say(&question(11, "live").to_string()).await;
        assert!(matches!(live.recv().await, Some(Event::Request { id, .. }) if id == 11), "another session got A's child");
        let mut a = route("a");
        for step in &order {
            let line = match step {
                Ask => question(7, "a"),
                Answer | Finish => json!({"id":if *step==Answer {18} else {19},"result":{"stopReason":"end_turn"}}),
                Attach => { shared.listen(process.id, "a"); continue; }
                Exit => {
                    shared.dispatch(&process, None, Incoming::Exited { code: 1, signal: None }).await;
                    continue;
                }
                Child => json!({"method":"session/update","params":{"sessionId":"saved-child",
                    "update":{"sessionUpdate":"tool_call_update","toolCallId":"call","status":"completed"}}}),
            };
            agent.say(&line.to_string()).await;
            agent.say(&question(10,"live").to_string()).await;
            assert!(matches!(tokio::time::timeout(Duration::from_secs(3), live.recv()).await,
                Ok(Some(Event::Request { id, .. })) if id == 10));
        }
        assert!(matches!(a.recv().await, Some(Event::Update { update, .. }) if update.session.as_deref()==Some("saved-child")));
        if order == [Ask, Answer, Child, Finish, Exit, Attach] {
            assert!(matches!(a.try_recv(), Ok(Event::Update { update, .. }) if update.session.as_deref()==Some("identified")));
            assert!(matches!(a.try_recv(), Ok(Event::Request { id, .. }) if id==12));
            tokio::time::timeout(Duration::from_secs(3), async {
                while process.routes_dirty.load(Ordering::Acquire) { tokio::task::yield_now().await; }
            }).await.expect("the child route was never saved");
            let _saved = process.notes.lock().await;
            let saved = process.turn_note("a").unwrap();
            assert!(saved["state"]["children"].as_array().unwrap().contains(&json!("identified")));
        }
        assert_eq!(lock(&process.children).get("unknown"), Some(&ChildRoute::Ambiguous));
        for expected in order.iter().filter(|s| **s != Attach) {
            let seen = match tokio::time::timeout(Duration::from_secs(3), a.recv()).await {
                Ok(Some(Event::Update { update, .. })) if update.session.as_deref()==Some("saved-child") => Child,
                Ok(Some(Event::Request { id, .. })) if id==7 => Ask,
                Ok(Some(Event::Answer { id, .. })) if id==18 => Answer,
                Ok(Some(Event::Answer { id, .. })) if id==19 => Finish,
                Ok(Some(Event::Stopped { .. })) => Exit,
                _ => panic!("missing or misdirected {expected:?} in {order:?}"),
            };
            assert_eq!(seen, *expected, "{order:?}");
        }
        assert!(a.try_recv().is_err());
        assert!(matches!(live.try_recv(), Ok(Event::Stopped { .. })));
        assert!(live.try_recv().is_err());
        agent.finish().await;
    }
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn completed_tools_share_the_replay_budget() {
    use crate::hold::{Replay, stand_in::Wire};
    let scratch = tempfile::tempdir().unwrap();
    let home = Home::new(scratch.path().join("home")).unwrap();
    let flavour = super::antigravity::Antigravity::new(home.clone(), "agy".into(), None, "unused".into(), None);
    let shared = Shared::new(Arc::new(flavour), home, "unused".into(), "agy".into());
    let (wire, agent) = Wire::start().await;
    let controller = wire.holders.adopt(&agent.record(), Replay::Idle).await.unwrap();
    let turns = json!({"a":{"session":"a","from":0}});
    let p = shared.serve(controller, "key".into(), None, None, None, 100, turns.as_object().unwrap().clone(), Map::new());
    shared.mail.post(p.id, "a", Event::Gap, |_| Some(32 << 20), Event::Gap);
    for status in ["completed", "failed"] {
        let params = json!({"sessionId":"a","update":{"sessionUpdate":"tool_call_update","toolCallId":"cmd",
            "status":status,"rawOutput":"large","content":[{"type":"text","text":"large"}]}});
        shared.dispatch(&p, Some("a"), Incoming::Notification { method: "session/update".into(), params, sequence: 1 }).await;
    }
    let mut events = shared.mail.take(p.id,"a").into_iter();
    assert!(matches!(events.next(), Some(Event::Gap)));
    for status in ["completed", "failed"] {
        let Some(Event::Update { update, .. }) = events.next() else { panic!("missing tool end") };
        let super::wire::Update::Tool(fields) = update.update else { panic!("wrong update") };
        assert_eq!(fields["status"], status);
        assert_eq!(fields["toolCallId"], "cmd");
        assert!(!fields.contains_key("rawOutput") && !fields.contains_key("content"));
    }
    assert!(events.next().is_none());
    agent.finish().await;
}

#[cfg(all(test, unix))]
async fn child_during_prompt(discard: bool) {
    use crate::hold::{Replay, stand_in::Wire};
    let scratch = tempfile::tempdir().unwrap();
    let home = Home::new(scratch.path().join("home")).unwrap();
    let flavour = super::antigravity::Antigravity::new(home.clone(), "agy".into(), None, "unused".into(), None);
    let shared = Shared::new(Arc::new(flavour), home, "unused".into(), "agy".into());
    let (wire, agent) = Wire::start().await;
    let controller = wire.holders.adopt(&agent.record(), Replay::Idle).await.unwrap();
    let turns = json!({"a":{"session":"a","request":19,"from":0,"state":{}},
        "b":{"session":"b","request":20,"from":0,"state":{}}});
    let process = shared.serve(controller, "key".into(), None, None, None, 100,
        turns.as_object().unwrap().clone(), Map::new());
    let attach = |native: &str| {
        let (events, read) = mpsc::unbounded_channel();
        shared.routes().insert(native.into(), Route {
            native: Some(native.into()), process: Some(process.id), events, busy: Arc::new(AtomicBool::new(true)),
        });
        shared.listen(process.id, native);
        read
    };
    let mut b = attach("b");
    let mut child = json!({"method":"session/update","params":{"sessionId":"child",
        "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"only for A"}}}});
    if discard {
        shared.let_go("a").await.unwrap();
        agent.say(&child.to_string()).await;
    } else {
        let mut a = attach("a");
        child["params"]["parentSessionId"] = json!("a");
        // B is between taking the note writer and being assigned its number.
        let writer = process.notes.lock().await;
        agent.say(&child.to_string()).await;
        assert!(matches!(a.recv().await, Some(Event::Update { .. })));
        let line = r#"{"method":"session/update","params":{"sessionId":"b","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"B"}}}}"#;
        for _ in 0..80 { agent.say(line).await; }
        tokio::time::timeout(Duration::from_secs(3), async {
            for _ in 0..80 { assert!(matches!(b.recv().await, Some(Event::Update { .. }))); }
            process.rpc.send_noted("session/prompt", None, None).await.unwrap()
        }).await.expect("a child blocked dispatch while the writer needed RPC");
        drop(writer);
    }
    agent.say(r#"{"id":17,"method":"session/request_permission","params":{"sessionId":"b"}}"#).await;
    assert!(matches!(tokio::time::timeout(Duration::from_secs(3), b.recv()).await,
        Ok(Some(Event::Request { id, .. })) if id == 17), "an unacknowledged cancellation sent A's child to B");
    if discard {
        agent.say(r#"{"id":19,"result":{"stopReason":"cancelled"}}"#).await;
        child["params"]["sessionId"] = json!("new-child");
        agent.say(&child.to_string()).await;
        assert!(matches!(tokio::time::timeout(Duration::from_secs(3), b.recv()).await,
            Ok(Some(Event::Update { update, .. })) if update.session.as_deref() == Some("new-child")));
    }
    agent.finish().await;
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn dispatch_does_not_wait_for_the_prompt_writer() {
    child_during_prompt(false).await;
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn a_cancelled_parent_can_still_have_an_unseen_child() {
    child_during_prompt(true).await;
}

#[cfg(all(test, unix))]
#[derive(Clone, Copy, PartialEq)]
enum ChildArrival { AfterStop, DuringOpen, AfterTitle }

#[cfg(all(test, unix))]
async fn late_child(arrival: ChildArrival) {
    use crate::hold::{Replay, stand_in::Wire};
    use ChildArrival::*;
    let scratch = tempfile::tempdir().unwrap();
    let home = Home::new(scratch.path().join("home")).unwrap();
    let flavour = super::antigravity::Antigravity::new(home.clone(), "agy".into(), None, "unused".into(), None);
    let shared = Shared::new(Arc::new(flavour), home, "unused".into(), "agy".into());
    let (wire, agent) = Wire::start().await;
    let controller = wire.holders.adopt(&agent.record(), Replay::Idle).await.unwrap();
    let turns = json!({"a":{"session":"a","request":19,"from":0,"state":{}}});
    let p = shared.serve(controller, "key".into(), None, None, None, 100, turns.as_object().unwrap().clone(), Map::new());
    let attach = |native: &str| {
        let (events, read) = mpsc::unbounded_channel();
        shared.routes().insert(native.into(), Route {
            native: Some(native.into()), process: Some(p.id), events, busy: Arc::new(AtomicBool::new(true)),
        });
        shared.listen(p.id, native);
        read
    };
    let mut a = attach("a");
    let mut b = None;
    let mut params = json!({"sessionId":"child","update":{"sessionUpdate":"agent_message_chunk",
        "content":{"type":"text","text":"only for A"}}});
    match arrival {
        AfterStop => {
            b = Some(attach("b"));
            p.retire();
            p.end_turn("a", None).await;
            shared.routes()["a"].busy.store(false, Ordering::Release);
        }
        DuringOpen => {
            p.opening();
            params["parentSessionId"] = json!("a");
            shared.dispatch(&p, Some("child"), Incoming::Request { id: json!(17), method:"session/request_permission".into(),
                params: json!({"sessionId":"child","_meta":{"parentSessionId":"a"}}), sequence:1 }).await;
            assert!(matches!(a.try_recv(), Ok(Event::Request { id, .. }) if id==17));
        }
        AfterTitle => {
            shared.dispatch(&p, Some("child"), Incoming::Notification { method:"session/update".into(),
                params:json!({"sessionId":"child","update":{"sessionUpdate":"session_info_update","title":"Title"}}), sequence:1 }).await;
        }
    }
    shared.dispatch(&p, Some("child"), Incoming::Notification { method:"session/update".into(), params, sequence:2 }).await;
    if let Some(mut b) = b {
        assert!(b.try_recv().is_err(), "A's unacknowledged stop gave its child to B");
        assert!(lock(&p.cancelling).contains(&json!(19)));
        shared.dispatch(&p, Some("a"), Incoming::Stray { id:json!(19), answer:Ok(json!({})) }).await;
        assert!(lock(&p.cancelling).is_empty());
    } else {
        assert!(matches!(a.try_recv(), Ok(Event::Update { sequence:2, .. })));
    }
    agent.finish().await;
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn a_timed_out_stop_keeps_the_pending_parent() { late_child(ChildArrival::AfterStop).await; }

#[cfg(all(test, unix))]
#[tokio::test]
async fn a_named_child_is_not_staged_while_another_session_opens() { late_child(ChildArrival::DuringOpen).await; }

#[cfg(all(test, unix))]
#[tokio::test]
async fn a_title_cannot_disown_the_child() { late_child(ChildArrival::AfterTitle).await; }
