//! The account's Codex app-server, shared by all its conversations: started the first time it's
//! needed and again after it stops, restarted once quiet when what it started with changed, and
//! stopped after a while with nothing on it. What it says goes to the thread it names.

use kuvo_os::timer_fires::{self, Timer};
use std::{
    collections::{BTreeSet, HashMap},
    io,
    path::PathBuf,
    sync::{
        Arc, Mutex as Plain,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use serde_json::{Value, json};
use tokio::{
    sync::{Mutex, mpsc},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

use crate::{
    hold::{Controller, Directory, Metadata},
    rpc::{Asked, Framing, Incoming, Options, Rpc, RpcError},
};

use super::{
    account::Account,
    program::{LaunchSettings, Program, fingerprint},
};

use crate::process_users::{RELEASE_GRACE, Use, Users};
const INITIALIZE: Duration = Duration::from_secs(30);
/// How long a stopped app-server, or a start under way, is waited for to end.
const ENDS: Duration = Duration::from_secs(10);

#[derive(Default)]
struct SkillRoots {
    current: Option<Vec<PathBuf>>,
    // A thread may still reference an earlier projection. Keep it until this server ends.
    kept: BTreeSet<PathBuf>,
}

/// An app-server, as it runs now.
pub(super) struct Server {
    pub id: u64,
    pub holder_id: String,
    pub holder_generation: u64,
    pub holder_process: Option<kuvo_os::process::ProcessIdentity>,
    pub rpc: Rpc,
    pub(super) resume_from: Option<u64>,
    pub(super) settled_questions: super::replay_questions::SettledQuestions,
    skill_roots: Mutex<SkillRoots>,
    /// What has a thread trust Kuvo's hook in it (`weigh`), once asked for. None where it has none.
    weighs: tokio::sync::OnceCell<Option<Value>>,
    // Set before releasing the slot so a pending user cannot take up this server again.
    stopping: AtomicBool,
    /// Who it's signed in as: it reads its sign-in as it starts, and keeps it.
    pub signed_in_as: Plain<Option<String>>,
    /// The "Summarize long conversations at" it started with.
    compaction: String,
    /// The turns under way in it, by Codex thread, as its holder keeps them for a next resident.
    turns: Plain<serde_json::Map<String, Value>>,
    // Serialize snapshots with their enqueue, so an old empty snapshot
    // cannot arrive after a concurrent turn's new replay checkpoint.
    notes: Mutex<()>,
    pending_replay: Plain<serde_json::Map<String, Value>>,
    children: Plain<HashMap<String, String>>,
    /// The conversations with commands left running in it, as its holder keeps them.
    background: Plain<serde_json::Map<String, Value>>,
}

impl Server {
    /// Extra roots belong to the app-server, not the launching CLI or its settings.
    /// Serialize changes from its conversations, and tell adopted servers again.
    pub(super) async fn use_skills(&self, root: Option<PathBuf>) -> io::Result<()> {
        let roots: Vec<_> = root.into_iter().collect();
        let mut previous = self.skill_roots.lock().await;
        if previous.current.as_ref() == Some(&roots) {
            return Ok(());
        }
        if let Some(folder) = roots.first().and_then(|root| root.parent()) {
            if previous.kept.insert(folder.to_owned()) {
                self.rpc.note(Metadata::from_iter([("codexSkills".into(), json!(previous.kept))])).await;
            }
        }
        match self.rpc
            .request(
                "skills/extraRoots/set",
                Some(json!({"extraRoots": roots})),
                Some(INITIALIZE),
            )
            .await
        {
            Ok(_) => previous.current = Some(roots),
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }

    /// What has a thread's steps weighed by the box before they're taken, where its Codex can.
    pub(super) async fn weighs(&self, folder: &std::path::Path) -> io::Result<Option<Value>> {
        self.weighs.get_or_try_init(|| async {
            match self.rpc.request("hooks/list", Some(json!({"cwds": [folder]})), Some(INITIALIZE)).await {
                Ok(listed) => Ok(super::weigh::trust(&listed)),
                // (One from before hooks.)
                Err(crate::rpc::Failure::Refused(_)) => Ok(None),
                Err(error) => Err(io::Error::from(error)),
            }
        }).await.cloned()
    }

    pub(super) fn child_of(&self, child: &str, parent: &str) {
        lock(&self.children).insert(child.into(), parent.into());
    }
    pub fn closed(&self) -> bool {
        self.stopping.load(Ordering::Acquire) || self.rpc.is_closed()
    }

    pub(super) fn answer_source(&self) -> String {
        format!("{}:{}", self.holder_id, self.holder_generation)
    }

    /// The name of what Codex asked on line `sequence`: the same when its holder says that line
    /// again to a next resident, and never another ask's. Codex's own number for a request (or its
    /// turn) can't tell: a new process may give it to something else, as may the same one.
    pub(super) fn ask_name(&self, sequence: u64) -> String {
        format!("codex-{}-{sequence}", self.holder_id)
    }

    pub(super) fn turn_note(&self, thread: &str) -> Option<Value> {
        lock(&self.turns).get(thread).cloned()
    }

    /// Keeps `thread`'s turn (none: it ended) in its holder's record, for a resident taking it up.
    pub async fn note_turn(&self, thread: &str, note: Option<Value>) {
        let _notes = self.notes.lock().await;
        self.rpc.note(self.turns_changed(thread, note)).await;
    }

    fn turns_changed(&self, thread: &str, note: Option<Value>) -> Metadata {
        let mut turns = lock(&self.turns);
        match note {
            Some(note) => turns.insert(thread.to_owned(), note),
            None => turns.remove(thread),
        };
        Metadata::from_iter([("turns".into(), Value::Object(turns.clone()))])
    }

    pub(super) async fn start_noted(
        &self, thread: &str, note: Value, method: &str, params: Value, timeout: Duration,
    ) -> Result<Value, crate::rpc::Failure> {
        let answer = {
            let _notes = self.notes.lock().await;
            let meta = self.turns_changed(thread, Some(note));
            let (id, answer) = self.rpc.queue_request(method, Some(params), Some(timeout), Some((thread, meta))).await?;
            if let Some(note) = lock(&self.turns).get_mut(thread) {
                note["request"] = json!(id);
            }
            answer
        };
        answer.await
    }

    /// Keeps whether `session` has commands left running in it in its holder's record.
    pub(crate) async fn note_background(&self, session: &str, snapshot: Option<Value>) {
        let _notes = self.notes.lock().await;
        let sessions = {
            let mut sessions = lock(&self.background);
            if sessions.get(session) == snapshot.as_ref() {
                return;
            }
            if let Some(snapshot) = snapshot {
                sessions.insert(session.to_owned(), snapshot);
            } else {
                sessions.remove(session);
            }
            sessions.clone()
        };
        let note = Metadata::from_iter([("backgroundSessions".into(), Value::Object(sessions))]);
        self.rpc.note(note).await;
    }

    /// Protect a child startup's output until its native turn is known and
    /// the real background checkpoint can be recorded.
    pub(super) async fn note_pending_replay(&self, native: &str, from: Option<u64>) {
        let _notes = self.notes.lock().await;
        let pending = {
            let mut pending = lock(&self.pending_replay);
            match from {
                Some(from) => pending.insert(native.into(), json!(from)),
                None => pending.remove(native),
            };
            pending.clone()
        };
        self.rpc
            .note(Metadata::from_iter([(
                "pendingReplay".into(),
                Value::Object(pending),
            )]))
            .await;
    }

    fn owner(&self, method: &str, params: &Value) -> Option<String> {
        let mut children = lock(&self.children);
        if method == "thread/started" {
            // Only a spawned thread has an owner here. Its start must also
            // reach that owner: it says whether the child takes messages.
            let thread = &params["thread"];
            let child = thread["id"].as_str()?;
            let parent = thread.pointer("/source/subAgent/thread_spawn/parent_thread_id")?.as_str()?;
            let root = children.get(parent).cloned().unwrap_or_else(|| parent.into());
            children.insert(child.into(), root.clone());
            return Some(root);
        }
        let native = params["threadId"].as_str().or_else(|| params["conversationId"].as_str())?;
        let root = children.get(native).cloned().unwrap_or_else(|| native.into());
        if matches!(method, "item/started" | "item/completed") {
            let item = &params["item"];
            if item["type"] == "collabAgentToolCall" && item["tool"] == "spawnAgent" {
                for child in item["receiverThreadIds"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    children.insert(child.into(), root.clone());
                }
            } else if item["type"] == "subAgentActivity" && item["kind"] == "started"
                && let Some(child) = item["agentThreadId"].as_str()
            {
                children.insert(child.into(), root.clone());
            }
        }
        Some(root)
    }

    /// Where the earliest turn under way in it began: what the next resident replays from.
    pub fn earliest_turn(&self) -> Option<u64> {
        let parent = lock(&self.turns)
            .values()
            .filter_map(|note| note["from"].as_u64())
            .min();
        let children = lock(&self.background)
            .values()
            .flat_map(super::thread::child_checkpoints)
            .map(|child| child.from)
            .min();
        parent.into_iter().chain(children).min()
    }

}

pub(super) enum Event {
    Gap,
    StartAnswer {
        server: u64,
        request: Value,
        answer: Result<Value, RpcError>,
    },
    Notification {
        server: u64,
        method: String,
        params: Value,
        sequence: u64,
    },
    PlanLimit {
        server: u64,
        sequence: u64,
        reading: crate::session::PlanLimitReading,
    },
    Request {
        server: Arc<Server>,
        id: Value,
        method: String,
        params: Value,
        /// Its holder's number for the line it came on.
        sequence: u64,
    },
    /// The app-server stopped: its threads must be loaded again, and a turn on it is over.
    Stopped { server: u64, gap: Option<String> },
}

/// A conversation's thread, as the app-server's words find it.
pub(super) struct Route {
    pub native: Option<String>,
    pub server: Option<u64>,
    /// In a turn, or keeping work going: its app-server isn't to stop meanwhile.
    pub busy: Arc<AtomicBool>,
    pub background: tokio::sync::watch::Sender<Option<crate::roster::TurnWait>>,
    pub events: mpsc::UnboundedSender<Event>,
}

#[derive(Default)]
struct Slot {
    server: Option<Arc<Server>>,
    /// Older app-servers finishing turns after a program update; each stops once quiet.
    retired: Vec<Arc<Server>>,
    /// Stopped this many times: one stopped while starting isn't kept.
    stops: u64,
    /// The one still running with what changed since it started.
    outdated: Option<(u64, BTreeSet<&'static str>)>,
    release_at: Option<Instant>,
}

pub(super) struct Shared {
    pub program: Program,
    slot: Mutex<Slot>,
    /// Takes the slot's lock to start: one start at a time, the others wait for it.
    starting: Mutex<()>,
    pub(super) mail: crate::mailbox::Mailboxes<Server, Event>,
    pub routes: Plain<HashMap<String, Route>>,
    pub account: Account,
    next: AtomicU64,
    /// Shut down (or let go of) this many times: a start under way then fails, and stops its own.
    shutdowns: tokio::sync::watch::Sender<u64>,
    users: Users,
    idle_check: AtomicBool,
    idle_changes: tokio::sync::watch::Sender<u64>,
}

impl Shared {
    pub fn new(program: Program) -> io::Result<Arc<Self>> {
        Ok(Arc::new(Self {
            program,
            slot: Mutex::default(),
            starting: Mutex::new(()),
            mail: Default::default(),
            routes: Plain::default(),
            account: Account::new()?,
            next: AtomicU64::new(0),
            shutdowns: tokio::sync::watch::Sender::new(0),
            users: Users::default(),
            idle_check: AtomicBool::new(false),
            idle_changes: tokio::sync::watch::Sender::new(0),
        }))
    }

    pub fn routes(&self) -> std::sync::MutexGuard<'_, HashMap<String, Route>> {
        self.routes
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub(super) fn using(&self) -> Use {
        // Serialize the start of a short-lived use with the quiet restart decision.
        let _routes = self.routes();
        self.users.acquire(&self.idle_changes)
    }

    pub(super) fn note_activity(&self) {
        self.idle_changes
            .send_modify(|change| *change = change.wrapping_add(1));
    }

    pub(super) fn set_busy(&self, busy: &AtomicBool, working: bool) {
        let _routes = self.routes();
        if busy.swap(working, Ordering::Relaxed) != working {
            self.note_activity();
        }
    }

    /// Only a thread moving to another app-server must wait. A terminal
    /// on the current server can keep running through another turn.
    pub(super) async fn waiting_before_turn(&self, session: &str) -> Option<crate::roster::TurnReadiness> {
        let (id, changes) = {
            let routes = self.routes();
            let route = routes.get(session)?;
            route.background.borrow().as_ref()?;
            (route.server?, route.background.subscribe())
        };
        let identity = self.program.server_sign_in().await;
        let slot = self.slot.lock().await;
        let retired = slot.retired.iter().any(|server| server.id == id && !server.closed());
        let changing = slot.server.as_ref().is_some_and(|server| {
            server.id == id && !server.closed() && *lock(&server.signed_in_as) != identity
        });
        (retired || changing).then_some(changes)
    }

    /// Quiet enough to stop, with the routes lock held through the decision.
    fn quiet(&self, server: &Server, routes: &HashMap<String, Route>) -> bool {
        !self.account.signing_in()
            && !self.mail.pending(server.id)
            && !routes
                .values()
                .any(|route| route.server == Some(server.id) && route.busy.load(Ordering::Relaxed))
    }

    /// The app-server, started the first time it's needed and again after it stops.
    pub async fn server(self: &Arc<Self>) -> io::Result<Arc<Server>> {
        self.server_cancellable(&CancellationToken::new()).await
    }

    pub(crate) async fn server_cancellable(
        self: &Arc<Self>,
        cancel: &CancellationToken,
    ) -> io::Result<Arc<Server>> {
        let shutdowns = *self.shutdowns.borrow();
        let _starting = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(stopped()),
            lock = self.starting.lock() => lock,
        };
        if *self.shutdowns.borrow() != shutdowns {
            return Err(stopped());
        }
        let compaction = self.program.compaction();
        let identity = self.program.server_sign_in().await;
        self.retire_active(|server| *lock(&server.signed_in_as) != identity)
            .await;
        let stops = {
            let mut slot = self.slot.lock().await;
            slot.release_at = None;
            if let Some(server) = slot.server.clone().filter(|server| !server.closed()) {
                if server.compaction != compaction {
                    mark(&mut slot, server.id, "compaction");
                }
            }
            drop(slot);
            self.restart_if_quiet(Some(&compaction)).await;
            let releasing = self.slot.lock().await.server.clone().filter(|server| {
                server.stopping.load(Ordering::Acquire) && !server.rpc.is_closed()
            });
            if let Some(server) = releasing {
                // Do not resume a rollout still owned by the old process.
                let ended = tokio::select! {
                    ended = server.rpc.ended(ENDS) => ended,
                    () = cancel.cancelled() => return Err(stopped()),
                };
                if !ended {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "Codex is still stopping.",
                    ));
                }
            }
            let slot = self.slot.lock().await;
            if let Some(server) = slot.server.clone().filter(|server| !server.closed()) {
                self.note_activity();
                return Ok(server);
            }
            slot.stops
        };
        self.watch_idle();
        let mut identity = identity;
        let mut retried = false;
        let server = loop {
            let server = self
                .start(&compaction, identity.clone(), shutdowns, cancel)
                .await?;
            let current = self.program.server_sign_in().await;
            if current == identity {
                break server;
            }
            // No conversation has this server yet. Its launch overlapped a
            // credential change, so don't admit it under either identity.
            server.rpc.stop().await;
            server.rpc.ended(ENDS).await;
            if cancel.is_cancelled() || *self.shutdowns.borrow() != shutdowns {
                return Err(stopped());
            }
            if retried {
                return Err(io::Error::other("Codex's sign-in changed while starting."));
            }
            retried = true;
            identity = current;
        };
        let mut slot = self.slot.lock().await;
        if slot.stops != stops || *self.shutdowns.borrow() != shutdowns {
            server.rpc.stop().await;
            return Err(stopped());
        }
        slot.server = Some(server.clone());
        slot.release_at = None;
        drop(slot);
        self.note_activity();
        self.refresh_catalog(server.clone());
        Ok(server)
    }

    /// The app-server now, if one runs.
    pub async fn current(&self) -> Option<Arc<Server>> {
        self.slot
            .lock()
            .await
            .server
            .clone()
            .filter(|server| !server.closed())
    }

    /// Every app-server running now (the active one plus any retired servers finishing turns).
    pub(crate) async fn all_running(&self) -> Vec<Arc<Server>> {
        let slot = self.slot.lock().await;
        slot.server
            .iter()
            .chain(slot.retired.iter())
            .filter(|server| !server.closed())
            .cloned()
            .collect()
    }

    /// A saved turn may be on a retired app-server; never start new work
    /// there, but recover its actual turn on that process until it finishes.
    pub(super) async fn for_turn(&self, native: &str, session: &str) -> Option<Arc<Server>> {
        if let Some(server) = self.mail.process(session)
            && lock(&server.turns).contains_key(native) {
            return Some(server);
        }
        self.all_running().await.into_iter().find(|server| {
            lock(&server.turns)
                .get(native)
                .is_some_and(|note| note["session"] == session)
        })
    }

    pub(super) async fn for_background(&self, session: &str) -> Option<Arc<Server>> {
        if let Some(server) = self.mail.process(session) { return Some(server); }
        self.all_running()
            .await
            .into_iter()
            .find(|server| lock(&server.background).contains_key(session))
    }

    async fn start(
        self: &Arc<Self>,
        compaction: &str,
        identity: Option<String>,
        shutdowns: u64,
        cancel: &CancellationToken,
    ) -> io::Result<Arc<Server>> {
        let mut halted = self.shutdowns.subscribe();
        let program = self.program.clone();
        let (mut launch, staged, version) = {
            let compaction = compaction.to_owned();
            tokio::task::spawn_blocking(move || program.launch(&compaction)).await??
        };
        self.program.with_hook(&mut launch, &staged, version).await;
        // Keep the evidence with the holder, not the resident. A later resident
        // must never assume the running process re-read auth.json during handover.
        launch.meta.insert(
            "signInIdentity".into(),
            json!(identity.as_deref().map(fingerprint)),
        );
        let controller = Directory::for_home(&self.program.home)
            .start_cancellable(&self.program.holder_binary, launch, async {
                tokio::select! {
                    () = cancel.cancelled() => {},
                    _ = halted.wait_for(|now| *now != shutdowns) => {},
                }
            })
            .await?;
        drop(staged);
        let server = self.serve(
            controller,
            compaction.to_owned(),
            identity,
            1,
            Default::default(),
            Default::default(),
        ).await;
        let initialize = server.rpc.starting(
            "initialize",
            json!({
                "clientInfo": {"name":"kuvo-code","title":"Kuvo","version":"1"},
                "capabilities": {"experimentalApi":true,"optOutNotificationMethods":["turn/diff/updated"]},
            }),
        );
        // Stopped while it starts: it isn't left running, nor kept for a next resident.
        let initialized = tokio::select! {
            initialized = initialize => initialized.map_err(io::Error::from),
            () = cancel.cancelled() => Err(stopped()),
            _ = halted.wait_for(|now| *now != shutdowns) => Err(stopped()),
        };
        if let Err(error) = initialized {
            // One that won't start isn't left running (the next ask starts another), nor its
            // holder: it's gone before this says so.
            server.rpc.abort_start().await;
            return Err(error);
        }
        server.rpc.notify("initialized", None).await;
        server
            .rpc
            .note(Metadata::from_iter([(
                "initialized".into(),
                Value::Bool(true),
            )]))
            .await;
        Ok(server)
    }

    /// An app-server an earlier resident left as it was starting, never initialized: of no use (Codex
    /// refuses a second time), so it's stopped, its holder with it.
    pub async fn discard(&self, controller: Controller) {
        let options = Options {
            framing: Framing::Bare,
            first_id: 1,
            filter: None,
        };
        let (rpc, _incoming) = Rpc::over(controller, options);
        eprintln!("Stopping Codex app-server: never initialized");
        rpc.stop().await;
        rpc.ended(ENDS).await;
    }

    /// An app-server an earlier resident left held, this resident's own again as it is
    /// (initialized already: Codex refuses a second time). One running an older staged version
    /// or with different launch settings keeps only its existing work. A new conversation must
    /// get today's permission hook even while an old one is waiting for an answer.
    pub async fn adopt(
        self: &Arc<Self>,
        controller: Controller,
        program_path: &std::path::Path,
        legacy_holder: bool,
    ) -> io::Result<Arc<Server>> {
        let meta = controller.welcome.meta.clone();
        // (Its own IDs past those any earlier resident sent it.)
        let first = controller
            .welcome
            .generation
            .saturating_mul(1_000_000_000)
            .max(1);
        let compaction = meta
            .get("compaction")
            .and_then(Value::as_str)
            .unwrap_or("400000")
            .to_owned();
        let identity = self.program.server_sign_in().await.filter(|identity| {
            // Holders from before this proof was recorded have no known identity.
            meta.get("signInIdentity").and_then(Value::as_str)
                == Some(fingerprint(identity).as_str())
        });
        let turns = meta
            .get("turns")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let settings_changed = LaunchSettings::recorded(&meta) != self.program.launch_settings();
        let settled_questions = if turns.is_empty() {
            Default::default()
        } else {
            // A gap in another conversation's older replay range need
            // not hide this turn's evidence: the scan requires each turn's
            // own start, not the account-wide earliest cursor.
            let notes = turns.clone();
            Directory::for_home(&self.program.home)
                .inspect_journal(&controller.holder_id, move |journal| {
                    super::replay_questions::SettledQuestions::read(&notes, journal)
                })
                .await
                .unwrap_or_default()
        };
        let server = self.serve(
            controller, compaction, identity, first, turns, settled_questions,
        ).await;
        // Also releases the replay reservation on a predecessor that
        // could otherwise stop draining its app-server when the journal fills.
        server.rpc.unpin().await;
        if meta.contains_key("pendingReplay") {
            // No startup RPC from the previous resident is still ours.
            server
                .rpc
                .note(Metadata::from_iter([("pendingReplay".into(), json!({}))]))
                .await;
        }
        // COMPAT(2027-03-11): Check whether a predecessor Codex holder may be reused. Goes once no supported old holder can remain or be resumed.
        let outdated = settings_changed || legacy_holder
            || crate::program_updates::store::is_outdated_executable(
                self.program.home.root(),
                "codex",
                program_path,
            );
        let mut slot = self.slot.lock().await;
        let has_active = slot
            .server
            .as_ref()
            .is_some_and(|running| !running.closed());
        if outdated || has_active {
            if settings_changed {
                eprintln!("Retiring Codex app-server: launch settings changed");
            }
            slot.retired.push(server.clone());
        } else {
            slot.server = Some(server.clone());
            slot.release_at = None;
        }
        drop(slot);
        if settings_changed && !has_active {
            self.account.forget_models();
        }
        if !outdated {
            self.refresh_catalog(server.clone());
        }
        self.watch_idle();
        self.note_activity();
        Ok(server)
    }

    /// A running app-server can keep the old catalog in memory. Have Codex
    /// refresh its cache before listing on a fresh server. Existing turns
    /// finish on the retired one. Never start a server after shutdown.
    pub(super) fn refresh_plan_models(self: &Arc<Self>) {
        let shared = self.clone();
        let stopped = self.shutdowns.subscribe();
        tokio::spawn(async move {
            let Some((mark, _)) = shared.program.plan_proof().await else { return };
            if let Err(error) = shared.program.refresh_catalog().await {
                eprintln!("Could not refresh Codex's model catalog: {error}");
            }
            if stopped.has_changed().unwrap_or(true)
                || shared.program.server_sign_in().await.as_ref() != Some(&mark)
            {
                return;
            }
            shared.retire_server().await;
            shared.account.clear_catalog(&shared).await;
            let _used = shared.using();
            if !stopped.has_changed().unwrap_or(true) {
                let _ = shared.server().await;
            }
        });
    }

    fn refresh_catalog(self: &Arc<Self>, server: Arc<Server>) {
        let shared = self.clone();
        let used = self.using();
        tokio::spawn(async move {
            let _used = used;
            let _ = shared.account.refresh_models(&shared, &server).await;
        });
    }

    async fn serve(
        self: &Arc<Self>,
        controller: Controller,
        compaction: String,
        identity: Option<String>,
        first_id: u64,
        turns: serde_json::Map<String, Value>,
        settled_questions: super::replay_questions::SettledQuestions,
    ) -> Arc<Server> {
        let background = controller
            .welcome
            .meta
            .get("backgroundSessions")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let holder_id = controller.holder_id.clone();
        let holder_generation = controller.welcome.generation;
        let holder_process = kuvo_os::process::ProcessIdentity::read(controller.welcome.pid).ok().flatten();
        let kept_skills: BTreeSet<PathBuf> = controller.welcome.meta.get("codexSkills").cloned()
            .and_then(|value| serde_json::from_value(value).ok()).unwrap_or_default();
        // A fresh (or pre-delivery) Rust holder has no extra roots. Otherwise
        // tell the adopted server again, including clearing its old roots.
        let current_roots = kept_skills.is_empty().then(Vec::new);
        let resume_from = controller.welcome.gap.then_some(controller.cursor);
        let (rpc, mut incoming, start) = Rpc::before_reading(
            controller,
            Options {
                framing: Framing::Bare,
                first_id,
                filter: None,
            },
        );
        let mut requests = crate::mailbox::requests(&turns);
        let mut roots: HashMap<_, _> = turns.iter().filter_map(|(native, note)| {
            Some((note["session"].as_str()?.to_owned(), native.clone()))
        }).collect();
        for session in background.keys() {
            roots.entry(session.clone()).or_insert_with(|| session.clone());
        }
        // A direct follow-up can arrive before its parent's first replayed
        // line. The child may be known only in the portable agent slot.
        let mut children = HashMap::new();
        if !roots.is_empty() {
            let store = crate::session_store::SessionStore::new(self.program.home.root().join("agents/sessions"));
            for (session, native) in &mut roots {
                if let Ok(Some(state)) = store.saved_state(session, &self.program.provider).await {
                    if !turns.contains_key(native) && let Some(thread) = state.get("codexThread").and_then(Value::as_str) {
                        *native = thread.into();
                    }
                    if let Some(known) = state.get("codexSubagents").and_then(Value::as_object) {
                        children.extend(known.keys().map(|child| (child.clone(), native.clone())));
                    }
                }
                if let Some(saved) = background.get(session) {
                    children.extend(super::thread::child_checkpoints(saved).into_iter().map(|c| (c.native, native.clone())));
                }
            }
        }
        let server = Arc::new(Server {
            id: self.next.fetch_add(1, Ordering::Relaxed) + 1,
            holder_id,
            holder_generation,
            holder_process,
            rpc,
            resume_from,
            settled_questions,
            weighs: tokio::sync::OnceCell::new(),
            skill_roots: Mutex::new(SkillRoots {
                current: current_roots,
                kept: kept_skills,
            }),
            stopping: AtomicBool::new(false),
            signed_in_as: Plain::new(identity),
            compaction,
            turns: Plain::new(turns),
            notes: Mutex::new(()),
            pending_replay: Plain::default(),
            children: Plain::new(children),
            background: Plain::new(background),
        });
        for (session, native) in roots {
            self.mail.reserve(server.id, &server, &native, &session);
        }
        // Sign-in and plan changes must stay in order, but can read files
        // and ask this very RPC connection for models. Keep draining it.
        let (accounts, mut changes) = mpsc::unbounded_channel::<(Incoming, Use)>();
        let account = Arc::downgrade(self);
        let source = server.clone();
        tokio::spawn(async move {
            while let Some((change, _used)) = changes.recv().await {
                let Some(shared) = account.upgrade() else { return };
                let Incoming::Notification { method, params, .. } = change else { continue };
                shared.account.heard(&shared, &source, &method, &params).await;
            }
        });
        start();
        let shared = Arc::downgrade(self);
        let own = server.clone();
        tokio::spawn(async move {
            while let Some(message) = incoming.recv().await {
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                if let Incoming::Notification { method, params, sequence } = &message
                    && method.starts_with("account/")
                {
                    if method == "account/rateLimits/updated" {
                        shared.plan_reading(&own, *sequence, &params["rateLimits"]);
                    }
                    let _ = accounts.send((message, shared.using()));
                    continue;
                }
                let thread = match &message {
                    Incoming::Stray { id, .. } => requests.remove(id),
                    Incoming::Notification { method, params, .. } | Incoming::Request { method, params, .. } =>
                        own.owner(method, params).or_else(|| {
                            let id = params.get("requestId")?;
                            shared.mail.question(own.id, |e| matches!(e, Event::Request { id: q, .. } if q == id))
                        }),
                    _ => None,
                };
                shared.dispatch(&own, thread, message).await;
            }
        });
        server
    }

    // A later turn/completed must not overtake this reading while the account
    // worker is busy. The usage service checks the server's sign-in against
    // the current credentials before accepting it, off the RPC reader.
    fn plan_reading(&self, server: &Server, sequence: u64, snapshot: &Value) {
        let Some(mark) = lock(&server.signed_in_as).clone() else { return };
        let windows = super::account::windows(snapshot);
        if windows.is_empty() { return; }
        let reading = crate::session::PlanLimitReading { windows, sign_in: Some(mark) };
        self.broadcast(server.id, || Event::PlanLimit { server: server.id, sequence, reading: reading.clone() });
    }

    // Hold the same lock as listen() so each conversation gets one copy,
    // whether it has attached to the surviving process yet or not.
    fn broadcast(&self, server: u64, event: impl Fn() -> Event) {
        let routes = self.routes();
        let waiting = self.mail.broadcast(server, &event);
        for (session, route) in routes.iter() {
            if route.server == Some(server) && !waiting.contains(session) {
                let event = event();
                if matches!(event, Event::Stopped { .. }) {
                    route.background.send_replace(None);
                }
                let _ = route.events.send(event);
            }
        }
    }

    pub(super) fn listen(&self, id: u64, session: &str) {
        if let Some(route) = self.routes().get(session) {
            self.mail.attach(id, session, &route.events);
        }
        self.note_activity();
    }

    pub(super) async fn discard_mail(&self, id: u64, session: &str) {
        let dropped = {
            let mut routes = self.routes();
            if let Some(route) = routes.get_mut(session).filter(|r| r.server == Some(id)) {
                route.server = None;
            }
            self.mail.take(id, session)
        };
        for event in dropped { Self::decline(event).await; }
        self.note_activity();
    }

    async fn decline(event: Event) {
        if let Event::Request { server, id, method, sequence, .. } = event {
            let answer = if method == "mcpServer/elicitation/request" {
                Ok(json!({"action":"decline"}))
            } else {
                Err(RpcError::new(-32601, format!("No session for {method}.")))
            };
            server.rpc.answer(Asked { id, sequence }, answer).await;
        }
    }

    fn deliver(&self, id: u64, native: &str, event: Event) -> Option<Event> {
        let routes = self.routes();
        let route = routes.iter().find(|(_, r)| r.server == Some(id) && r.native.as_deref() == Some(native));
        let output = |event: &Event| match event {
            Event::Notification { method, params, .. } if !matches!(method.as_str(),
                "thread/started" | "serverRequest/resolved" | "error")
                && params["item"]["type"] != "userMessage"
                => Some(method.len() + params.to_string().len()),
            _ => None,
        };
        let decision = |event: &mut Event| {
            let Event::Notification { method, params, .. } = event else { return false };
            if matches!(method.as_str(), "turn/started" | "turn/completed") {
                if let Some(turn) = params["turn"].as_object_mut() { turn.remove("items"); }
                return true;
            }
            if method != "item/completed" && !matches!(params["item"]["type"].as_str(),
                Some("subAgentActivity" | "collabAgentToolCall")) { return false; }
            let Some(item) = params["item"].as_object_mut() else { return false };
            item.retain(|key, _| matches!(key.as_str(), "id" | "type" | "status" | "kind" | "tool" |
                "agentThreadId" | "receiverThreadIds" | "agentsStates" | "exitCode" | "durationMs"));
            if let Some(agents) = item.get_mut("agentsStates").and_then(Value::as_object_mut) {
                for state in agents.values_mut() {
                    if let Some(fields) = state.as_object_mut() { fields.retain(|key, _| key == "status"); }
                }
            }
            true
        };
        let event = self.mail.post_output(id, native, event, output, decision, Event::Gap)?;
        let Some((session, route)) = route else { return Some(event) };
        // An idle parent's saved child may name only the portable session.
        let event = self.mail.post_output(id, session, event, output, decision, Event::Gap)?;
        route.events.send(event).err().map(|failed| failed.0)
    }

    async fn dispatch(self: &Arc<Self>, server: &Arc<Server>, thread: Option<String>, message: Incoming) {
        match message {
            Incoming::Notification {
                method,
                params,
                sequence,
            } => {
                let everyone = thread.is_none()
                        && matches!(
                            method.as_str(),
                            "warning"
                                | "deprecationNotice"
                                | "configWarning"
                                | "mcpServer/startupStatus/updated"
                                | "serverRequest/resolved"
                        );
                let event = || Event::Notification {
                    server: server.id, method: method.clone(), params: params.clone(), sequence,
                };
                if everyone {
                    for route in self.routes().values().filter(|r| r.server == Some(server.id)) {
                        let _ = route.events.send(event());
                    }
                } else if let Some(native) = thread {
                    self.deliver(server.id, &native, event());
                }
            }
            Incoming::Request {
                id,
                method,
                params,
                sequence,
            } => {
                // A tool of the app's: it gives Codex none.
                if method == "item/tool/call" {
                    let answer = json!({"success":false,"contentItems":[{"type":"inputText","text":"Kuvo has no such tool."}]});
                    let rpc = server.rpc.clone();
                    tokio::spawn(async move { rpc.answer(Asked { id, sequence }, Ok(answer)).await; });
                    return;
                }
                let event = Event::Request { server: server.clone(), id, method, params, sequence };
                let unsent = match thread {
                    Some(native) => self.deliver(server.id, &native, event),
                    None => Some(event),
                };
                if let Some(event) = unsent { tokio::spawn(Self::decline(event)); }
            }
            Incoming::Stray { id, answer } => {
                if let Some(native) = thread {
                    self.deliver(server.id, &native, Event::StartAnswer { server: server.id, request: id, answer });
                }
            }
            Incoming::Answer { .. } => {}
            Incoming::Exited { signal, .. } => {
                {
                    let mut slot = self.slot.lock().await;
                    if slot
                        .server
                        .as_ref()
                        .is_some_and(|current| current.id == server.id)
                    {
                        slot.server = None;
                    }
                    slot.retired.retain(|retired| retired.id != server.id);
                }
                self.account.server_stopped(server.id);
                self.note_activity();
                let gap = (signal.as_deref() == Some("replay-gap")).then(|| {
                    server.rpc.stderr().lines().last().unwrap_or("Some agent output could not be replayed.").to_owned()
                });
                self.broadcast(server.id, || Event::Stopped { server: server.id, gap: gap.clone() });
            }
        }
    }

    /// Restarts an outdated app-server when nothing uses it.
    async fn restart_if_quiet(&self, compaction: Option<&str>) {
        let mut slot = self.slot.lock().await;
        let Some((id, mut changed)) = slot.outdated.take() else {
            return;
        };
        let Some(server) = slot
            .server
            .clone()
            .filter(|server| server.id == id && !server.closed())
        else {
            return;
        };
        if compaction.is_some_and(|now| now == server.compaction) {
            changed.remove("compaction");
        }
        if changed.is_empty() {
            return;
        }
        {
            // A turn or short-lived RPC starting concurrently either claims the server
            // first, or sees it marked stopped and takes the next server instead.
            let routes = self.routes();
            if self.users.any() || !self.quiet(&server, &routes) {
                slot.outdated = Some((id, changed));
                return;
            }
            server.stopping.store(true, Ordering::Release);
            slot.stops += 1;
            // Keep it in the slot until its exit: demand starts wait for its rollout locks.
        }
        eprintln!("Stopping Codex app-server: launch settings changed ({changed:?})");
        drop(slot);
        // What the old one listed meanwhile is asked anew.
        self.account.forget_models();
        server.rpc.stop().await;
        self.stopped(id);
    }

    /// Stop any retired app-servers that no longer have busy turns.
    async fn stop_quiet_retired(&self) {
        let stopping = {
            let mut slot = self.slot.lock().await;
            let mut stopping = Vec::new();
            let routes = self.routes();
            // Short-lived users of the active server must not delay stopping a
            // retired one. Cached conversation users claim their route instead.
            slot.retired.retain(|server| {
                if server.closed() {
                    false
                } else if self.quiet(server, &routes) {
                    server.stopping.store(true, Ordering::Release);
                    stopping.push(server.clone());
                    false
                } else {
                    true
                }
            });
            stopping
        };
        for server in stopping {
            eprintln!("Stopping Codex app-server: outdated");
            server.rpc.stop().await;
            self.stopped(server.id);
        }
    }

    /// Stop after the last user releases the server; an attached server has no deadline.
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
                here.restart_if_quiet(None).await;
                here.stop_quiet_retired().await;
                let (due, stop) = {
                    let mut slot = here.slot.lock().await;
                    if let Some(server) = slot.server.clone() {
                        let on_it = here
                            .routes()
                            .values()
                            .any(|route| route.server == Some(server.id));
                        if server.stopping.load(Ordering::Acquire)
                            || slot.outdated.is_some()
                            || here.users.any()
                            || here.account.signing_in()
                            || on_it
                            || here.mail.pending(server.id)
                        {
                            slot.release_at = None;
                            (None, None)
                        } else {
                            let due = *slot
                                .release_at
                                .get_or_insert_with(|| Instant::now() + RELEASE_GRACE);
                            if due <= Instant::now() {
                                slot.stops += 1;
                                slot.server = None;
                                (None, Some(server))
                            } else {
                                (Some(due), None)
                            }
                        }
                    } else {
                        (None, None)
                    }
                };
                if let Some(server) = stop {
                    eprintln!("Stopping Codex app-server: idle");
                    server.rpc.stop().await;
                    here.stopped(server.id);
                }
                drop(here);
                tokio::select! {
                    changed = changes.changed() => if changed.is_err() { return; },
                    _ = async { match due {
                        Some(at) => timer_fires::sleep_until(Timer::CodexServerExpiry, at).await,
                        None => std::future::pending().await,
                    } } => {},
                }
            }
        });
    }

    /// Its threads are told it stopped on purpose (they may be on a newer one by now).
    fn stopped(&self, server: u64) {
        self.note_activity();
        for route in self.routes().values() {
            if route.server == Some(server) {
                route.background.send_replace(None);
            }
            let _ = route.events.send(Event::Stopped { server, gap: None });
        }
    }

    /// A start under way fails, and stops what it started.
    pub fn halt(&self) {
        self.shutdowns.send_modify(|count| *count += 1);
    }

    /// Stops the app-server (and any retired servers or one starting: its start then fails).
    pub async fn shutdown(&self) {
        self.halt();
        // A start under way ends first, and stops what it started: a holder isn't left starting
        // as the resident goes.
        let _ = tokio::time::timeout(ENDS, self.starting.lock()).await;
        let servers = {
            let mut slot = self.slot.lock().await;
            slot.stops += 1;
            let mut all = std::mem::take(&mut slot.retired);
            if let Some(server) = slot.server.take() {
                all.push(server);
            }
            all
        };
        for server in servers {
            eprintln!("Stopping Codex app-server: shutdown");
            server.rpc.stop().await;
            server.rpc.ended(ENDS).await;
            self.stopped(server.id);
        }
    }

    /// A turn taken up that no conversation here goes on with: stopped in Codex, and the lines of
    /// the others come.
    pub async fn let_go(&self, turn: &crate::hold::TurnNote) -> io::Result<()> {
        let servers = match self.mail.process(&turn.session) {
            Some(server) => vec![server],
            None => self.all_running().await,
        };
        for server in servers {
            let thread = lock(&server.turns)
                .iter()
                .find(|(_, note)| note["session"] == turn.session.as_str())
                .map(|(thread, _)| thread.clone());
            let Some(thread) = thread else { continue };
            self.discard_mail(server.id, &turn.session).await;
            server.note_turn(&thread, None).await;
            if let Some(codex) = turn
                .state
                .as_ref()
                .and_then(|state| state["codexTurn"].as_str())
            {
                let _ = server
                    .rpc
                    .request(
                        "turn/interrupt",
                        Some(json!({ "threadId": thread, "turnId": codex })),
                        Some(Duration::from_secs(30)),
                    )
                    .await;
            }
        }
        Ok(())
    }

    /// Both the file watcher and a demand start reconcile the same identity
    /// under the launch lock. A late notification cannot retire the server
    /// that has already started with the new sign-in.
    pub(crate) async fn reconcile_sign_in(&self) {
        let _starting = self.starting.lock().await;
        let identity = self.program.server_sign_in().await;
        self.retire_active(|server| *lock(&server.signed_in_as) != identity)
            .await;
    }

    /// A maker response proved this reader did not have its recorded sign-in.
    /// Only retire that instance; another caller may already have replaced it.
    pub(crate) async fn retire_reader(&self, server: &Server, expected: &str) {
        let _starting = self.starting.lock().await;
        {
            let mut identity = lock(&server.signed_in_as);
            if identity.as_deref() != Some(expected) {
                return;
            }
            // It might finish an existing turn after retirement. Its old
            // notifications must no longer pass the sign-in proof there.
            *identity = None;
        }
        server
            .rpc
            .note(Metadata::from_iter([(
                "signInIdentity".into(),
                Value::Null,
            )]))
            .await;
        self.retire_active(|active| active.id == server.id).await;
    }

    /// A program update needs a new app-server even with the same sign-in.
    pub(crate) async fn retire_server(&self) {
        let _starting = self.starting.lock().await;
        if !self.retire_active(|_| true).await {
            self.account.forget_models();
        }
    }

    /// Called only with the launch lock. New work starts on the new server,
    /// while the old one's turns can finish undisturbed.
    async fn retire_active(&self, outdated: impl FnOnce(&Server) -> bool) -> bool {
        {
            let mut slot = self.slot.lock().await;
            if !slot
                .server
                .as_ref()
                .is_some_and(|server| !server.closed() && outdated(server))
            {
                return false;
            }
            slot.outdated = None;
            if let Some(server) = slot.server.take() {
                slot.stops += 1;
                slot.retired.push(server);
            }
        }
        self.account.forget_models();
        self.stop_quiet_retired().await;
        self.note_activity();
        true
    }

    /// Lets go of the app-server (and any retired servers) for the next resident, as they are.
    pub async fn detach(&self) {
        self.shutdowns.send_modify(|count| *count += 1);
        let mut slot = self.slot.lock().await;
        slot.server.take();
        slot.retired.clear();
        drop(slot);
        self.note_activity();
    }
}

fn mark(slot: &mut Slot, server: u64, field: &'static str) {
    match &mut slot.outdated {
        Some((id, changed)) if *id == server => {
            changed.insert(field);
        }
        _ => slot.outdated = Some((server, BTreeSet::from([field]))),
    }
}

pub(super) fn lock<T>(value: &Plain<T>) -> std::sync::MutexGuard<'_, T> {
    value.lock().unwrap_or_else(|poison| poison.into_inner())
}

pub(super) fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "Codex stopped.")
}

#[cfg(all(test, unix))]
mod reader_tests;
