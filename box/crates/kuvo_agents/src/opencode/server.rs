//! OpenCode's own server (`opencode serve`), one per computer: on a private loopback port with a
//! random password, started only when something needs it (an OpenCode conversation, a sign-in, a
//! model refresh) and stopped once nothing has used it for a while. Who uses it is counted in one
//! place ([`Use`]); the stop is decided only in [`Inner::let_go`].
//!
//! It outlives the box that started it: its address is kept in `run/agents/opencode/server.json`,
//! so the next box (after an update) takes it up as it runs.

use std::{
    ffi::OsString,
    fs, io,
    net::{Ipv4Addr, TcpListener},
    path::{Path, PathBuf},
    sync::{Arc, Mutex as Plain, Weak},
    time::Duration,
};

use futures_util::StreamExt;
use kuvo_os::process::{
    AdoptedProcess, ChildGroup, Priority, ProcessIdentity, ProcessState, Spawn, Stdio,
};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{Mutex, broadcast};

use super::OpenCodeProgram;

/// How long it may take to answer once started.
const READY: Duration = Duration::from_secs(30);
/// A request's longest wait, unless it says otherwise.
pub const WAIT: Duration = Duration::from_secs(30);
/// Quiet for longer than its heartbeat: its feed is gone.
const QUIET: Duration = Duration::from_secs(45);

/// Where it listens, and its password.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub pid: u32,
    pub port: u16,
    pub password: String,
    pub version: String,
    start_identity: String,
    /// The subagents' settings it was started with (`agents`), none where it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agents: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_registration: Option<String>,
    /// The global Kuvo skills and their saved switches at launch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    skills: Option<String>,
    /// Only the native sign-in service records its leased launch path. A
    /// successor may clean up this owned process after a crash, not adopt a
    /// terminal process or continue an interrupted sign-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    native_executable: Option<PathBuf>,
}

impl Record {
    fn recovery_name(&self) -> String {
        format!(
            "kuvo-opencode-{}",
            self.password.trim_start_matches("kuvo-")
        )
    }

    pub fn identity(&self) -> ProcessIdentity {
        ProcessIdentity { pid: self.pid, start_identity: self.start_identity.clone() }
    }

    pub fn url(&self, path: &str) -> String {
        format!(
            "http://127.0.0.1:{}/{}",
            self.port,
            path.trim_start_matches('/')
        )
    }
}

#[cfg(unix)]
struct PendingSsh { home: PathBuf, id: String, keep: bool }

#[cfg(unix)]
impl Drop for PendingSsh {
    fn drop(&mut self) {
        if !self.keep {
            kuvo_store::vault_ssh::retire(&self.home, &format!("opencode-{}", self.id));
        }
    }
}

#[cfg(unix)]
fn retire_ssh(home: &Path, record: &Record) {
    if let Some(id) = record.ssh_registration.as_ref().filter(|id|
        id.len() == 12 && id.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
    {
        kuvo_store::vault_ssh::retire(home, &format!("opencode-{id}"));
    }
}

/// One of its events: what kind it is, its own name for it (`session.text.delta`…), and what it
/// says.
#[derive(Clone, Debug)]
pub struct Event {
    pub kind: Kind,
    pub name: String,
    pub data: Value,
}

impl Event {
    fn own(kind: Kind) -> Self {
        Self {
            kind,
            name: String::new(),
            data: Value::Null,
        }
    }
}

/// The kinds of its events the box acts on, named once as it says them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    SessionCreated,
    Renamed,
    InboxEnqueued,
    InboxDelivered,
    ExecutionStarted,
    StepStarted,
    StepEnded,
    StepFailed,
    TextDelta,
    TextEnded,
    ReasoningDelta,
    ReasoningEnded,
    ToolInputStarted,
    ToolInputDelta,
    ToolCalled,
    ToolProgress,
    ToolSucceeded,
    ToolFailed,
    RetryScheduled,
    CompactionStarted,
    CompactionEnded,
    CompactionFailed,
    Succeeded,
    Failed,
    Interrupted,
    PermissionAsked,
    PermissionReplied,
    FormCreated,
    FormReplied,
    FormCancelled,
    /// The box's own: its feed came back after a drop (what happened meanwhile is to be asked).
    Reconnected,
    /// The box's own: the server ended.
    Exited,
    /// Another of its events (its catalog's, say), by its name only.
    Other,
}

impl Kind {
    pub fn of(name: &str) -> Self {
        match name {
            "session.created" => Self::SessionCreated,
            "session.renamed" => Self::Renamed,
            "session.inbox.enqueued" => Self::InboxEnqueued,
            "session.inbox.delivered" => Self::InboxDelivered,
            "session.execution.started" => Self::ExecutionStarted,
            "session.step.started" => Self::StepStarted,
            "session.step.ended" => Self::StepEnded,
            "session.step.failed" => Self::StepFailed,
            "session.text.delta" => Self::TextDelta,
            "session.text.ended" => Self::TextEnded,
            "session.reasoning.delta" => Self::ReasoningDelta,
            "session.reasoning.ended" => Self::ReasoningEnded,
            "session.tool.input.started" => Self::ToolInputStarted,
            "session.tool.input.delta" => Self::ToolInputDelta,
            "session.tool.called" => Self::ToolCalled,
            "session.tool.progress" => Self::ToolProgress,
            "session.tool.success" => Self::ToolSucceeded,
            "session.tool.failed" => Self::ToolFailed,
            "session.retry.scheduled" => Self::RetryScheduled,
            "session.compaction.started" => Self::CompactionStarted,
            "session.compaction.ended" => Self::CompactionEnded,
            "session.compaction.failed" => Self::CompactionFailed,
            "session.execution.succeeded" => Self::Succeeded,
            "session.execution.failed" => Self::Failed,
            "session.execution.interrupted" => Self::Interrupted,
            "permission.asked" => Self::PermissionAsked,
            "permission.replied" => Self::PermissionReplied,
            "form.created" => Self::FormCreated,
            "form.replied" => Self::FormReplied,
            "form.cancelled" => Self::FormCancelled,
            _ => Self::Other,
        }
    }
}

/// A failed request: its status, where it answered.
#[derive(Debug)]
pub struct Failure {
    pub status: Option<u16>,
    pub message: String,
}

impl From<Failure> for io::Error {
    fn from(failure: Failure) -> Self {
        io::Error::other(failure.message)
    }
}

/// The one server, shared by every OpenCode conversation, sign-in and refresh here.
#[derive(Clone)]
pub struct Server(Arc<Inner>);

/// A callback to the server from its tool relay must not keep that relay alive in a cycle.
pub struct WeakServer(Weak<Inner>);

impl WeakServer {
    pub fn upgrade(&self) -> Option<Server> {
        self.0.upgrade().map(Server)
    }
}

struct Inner {
    folder: PathBuf,
    root: PathBuf,
    program: OpenCodeProgram,
    /// A pre-cutover, credentials-only server. Its staged program stays leased
    /// for the life of this service. A separate record enables crash cleanup.
    native_sign_ins: Option<NativeOwnership>,
    /// Where Kuvo's tools are, given to it as one of its MCP servers when it starts.
    relay: Plain<Option<crate::tool_relay::ToolRelay>>,
    client: reqwest::Client,
    state: Mutex<State>,
    events: broadcast::Sender<Arc<Event>>,
}

struct NativeOwnership {
    _program: crate::program_updates::store::Staged,
    _lock: fs::File,
}

#[derive(Default)]
struct State {
    running: Option<Running>,
    /// Active operations, and conversations holding it between turns.
    users: usize,
    threads: usize,
    /// Bumped each time it's used or let go, so a stop planned earlier doesn't happen.
    epoch: u64,
}

#[derive(Clone, Copy)]
enum UserKind {
    Operation,
    Thread,
}

struct Running {
    record: Record,
    process: Process,
    feed: Option<tokio::task::AbortHandle>,
    /// An earlier box's, of another OpenCode than this box's.
    older: bool,
}

enum Process {
    Spawned(ChildGroup),
    Adopted(AdoptedProcess),
}

impl Process {
    fn identity(&self) -> &ProcessIdentity {
        match self {
            Self::Spawned(child) => child.identity(),
            Self::Adopted(child) => child.identity(),
        }
    }

    fn confirmed_dead(&self) -> bool {
        match self {
            Self::Spawned(child) => child.has_exited().is_ok_and(|exited| exited),
            Self::Adopted(child) => child.identity().state() == ProcessState::Stale,
        }
    }

    /// Stopped by its own PID (and what it started), after a grace to stop on its own.
    fn stop(&mut self) -> io::Result<()> {
        let grace = if cfg!(windows) {
            Duration::ZERO
        } else {
            Duration::from_secs(5)
        };
        match self {
            Self::Spawned(child) => child.stop(grace, |_| {}).map(|_| ()),
            Self::Adopted(child) => child.stop(grace),
        }
    }

    fn keep_running(&mut self) {
        if let Self::Spawned(child) = self {
            child.leave_running_on_drop();
        }
    }
}

/// Its use by one conversation, sign-in or refresh: it runs while any is held.
pub struct Use {
    server: Server,
    pub record: Record,
    held: bool,
}

impl Drop for Use {
    fn drop(&mut self) {
        if !self.held {
            return;
        }
        let server = self.server.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { server.0.let_go(UserKind::Operation).await });
        }
    }
}

/// The server's hold by an open conversation, including its time between turns.
pub(super) struct ThreadUse(Server);

impl Drop for ThreadUse {
    fn drop(&mut self) {
        let server = self.0.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { server.0.let_go(UserKind::Thread).await });
        }
    }
}

/// Calls to it with no hold of their own: for one that holds it already (a turn's).
#[derive(Clone)]
pub struct Caller {
    inner: Arc<Inner>,
    record: Record,
}

impl Caller {
    /// A request of its own to one of its routes (an older Mac's, passed through as it sent it).
    pub fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        self.inner.request(&self.record, method, path)
    }

    pub async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        directory: Option<&Path>,
    ) -> Result<Value, Failure> {
        self.inner
            .call(&self.record, method, path, body, directory, WAIT)
            .await
    }
}

impl Use {
    /// Retire an ended turn before announcing idle, so a queued turn can
    /// refresh settings without racing the asynchronous Drop bookkeeping.
    pub(super) async fn release(mut self) {
        if self.held {
            self.held = false;
            self.server.0.clone().let_go(UserKind::Operation).await;
        }
    }

    /// The HTTP boundary of a stand-in OpenCode server, with no child process.
    #[cfg(test)]
    pub(super) fn test_http(server: Server, port: u16) -> Self {
        Self {
            server,
            held: false,
            record: Record {
                pid: 0,
                port,
                password: "test-only".into(),
                version: "test".into(),
                start_identity: String::new(),
                agents: None,
                ssh_registration: None,
                skills: None,
                native_executable: None,
            },
        }
    }

    pub(super) async fn keep_thread(&self) -> ThreadUse {
        let mut state = self.server.0.state.lock().await;
        state.threads += 1;
        state.epoch += 1;
        ThreadUse(self.server.clone())
    }

    pub fn server(&self) -> &Server {
        &self.server
    }

    /// A failed admission request is a process loss only if its server is actually gone.
    pub(super) async fn process_gone(&self) -> bool {
        let state = self.server.0.state.lock().await;
        match state.running.as_ref() {
            Some(running) if running.record == self.record => running.process.confirmed_dead(),
            _ => self.record.identity().state() == ProcessState::Stale,
        }
    }

    /// Its calls, for what lives as long as this use is held.
    pub fn caller(&self) -> Caller {
        Caller {
            inner: self.server.0.clone(),
            record: self.record.clone(),
        }
    }

    pub async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        directory: Option<&Path>,
    ) -> Result<Value, Failure> {
        self.server
            .0
            .call(&self.record, method, path, body, directory, WAIT)
            .await
    }

    /// A request that goes on without this use (after its turn, say).
    pub fn call_owned(
        &self,
        method: Method,
        path: &str,
    ) -> impl std::future::Future<Output = Result<Value, Failure>> + Send + 'static {
        let (inner, record, path) = (self.server.0.clone(), self.record.clone(), path.to_owned());
        async move { inner.call(&record, method, &path, None, None, WAIT).await }
    }

    pub async fn call_for(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        directory: Option<&Path>,
        wait: Duration,
    ) -> Result<Value, Failure> {
        self.server
            .0
            .call(&self.record, method, path, body, directory, wait)
            .await
    }
}

impl Server {
    pub fn downgrade(&self) -> WeakServer {
        WeakServer(Arc::downgrade(&self.0))
    }

    /// `root`: the box's home, where the program and its folders are.
    pub fn new(root: &Path, program: OpenCodeProgram) -> Self {
        let client = reqwest::Client::builder().no_proxy().build().unwrap_or_default();
        Self::new_with_program(root, program, None, client)
    }

    pub(super) fn native_sign_ins(
        root: &Path,
        program: OpenCodeProgram,
        staged: crate::program_updates::store::Staged,
    ) -> io::Result<Self> {
        let folder = root.join("run/agents/opencode-sign-ins");
        kuvo_store::files::private_folder(&folder)?;
        let lock = kuvo_store::locks::try_file_lock(&folder.join("service.lock"))?;
        // Credential bodies must stay on this authenticated loopback port,
        // even if an incompatible server responds with a redirect.
        let client = reqwest::Client::builder().no_proxy()
            .redirect(reqwest::redirect::Policy::none()).build().map_err(io::Error::other)?;
        Ok(Self::new_with_program(root, program, Some(NativeOwnership {
            _program: staged,
            _lock: lock,
        }), client))
    }

    fn new_with_program(
        root: &Path,
        program: OpenCodeProgram,
        native_sign_ins: Option<NativeOwnership>,
        client: reqwest::Client,
    ) -> Self {
        let (events, _) = broadcast::channel(1024);
        Self(Arc::new(Inner {
            folder: root.join(if native_sign_ins.is_some() {
                "run/agents/opencode-sign-ins"
            } else {
                "run/agents/opencode"
            }),
            root: root.to_owned(),
            program,
            native_sign_ins,
            relay: Plain::new(None),
            client,
            state: Mutex::new(State::default()),
            events,
        }))
    }

    /// Kuvo's tools, from the relay: given to it as one of its MCP servers when it next starts.
    pub fn tools_from(&self, relay: crate::tool_relay::ToolRelay) {
        *self
            .0
            .relay
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(relay);
    }

    pub fn executable(&self) -> PathBuf {
        self.0.executable()
    }

    /// Its events, from now on.
    pub fn events(&self) -> broadcast::Receiver<Arc<Event>> {
        self.0.events.subscribe()
    }

    /// Where it runs now, if it does (one a box before this one started included): never
    /// starting it.
    pub async fn running(&self) -> Option<Record> {
        let mut state = self.0.state.lock().await;
        self.0.adopt(&mut state).await;
        state.running.as_ref().map(|running| running.record.clone())
    }

    /// Used while running, never started for it (the picker's live read).
    pub async fn use_running(&self) -> Option<Use> {
        let mut state = self.0.state.lock().await;
        self.0.adopt(&mut state).await;
        let record = state.running.as_ref()?.record.clone();
        state.users += 1;
        state.epoch += 1;
        Some(Use {
            server: self.clone(),
            held: true,
            record,
        })
    }

    /// A background observation, not an operation that prolongs its life. In particular an
    /// event stream may stay open indefinitely; it ends when the server becomes idle.
    pub async fn observe(&self) -> Option<Use> {
        let record = self.running().await?;
        Some(Use {
            server: self.clone(),
            record,
            held: false,
        })
    }

    /// Used, started first where it isn't running (a sign-in, or a list nothing is kept of).
    pub async fn use_it(&self) -> io::Result<Use> {
        self.use_for(None).await
    }

    /// Used for a conversation whose subagents' settings are `agents`: started with them where it
    /// isn't running, and started again with them where it runs with others and nothing uses it.
    /// (Used meanwhile, it goes on as it is: its settings are the whole server's.)
    pub async fn use_with(&self, agents: Option<Value>) -> io::Result<Use> {
        self.use_for(Some(agents)).await
    }

    async fn use_for(&self, wanted: Option<Option<Value>>) -> io::Result<Use> {
        let skills = if wanted.is_some() {
            crate::skills::native_fingerprint(&kuvo_store::home::Home::new(self.0.root.clone())?).await?
        } else {
            None
        };
        let mut state = self.0.state.lock().await;
        self.0.adopt(&mut state).await;
        if let (Some(agents), Some(running)) = (&wanted, &state.running)
            && (starts_again(&running.record.agents, agents, state.users)
                || (running.record.skills != skills && state.users == 0))
            && self.0.native_busy(running).await == Some(false)
        {
            state.epoch += 1;
            self.0.stop_running(&mut state).await;
        }
        // (An earlier box's of another version, with nothing on it: a new turn has the current one.)
        if wanted.is_some()
            && state.users == 0
            && state.threads == 0
            && let Some(running) = state.running.as_ref()
            && self.0.older(running)
            && self.0.native_busy(running).await == Some(false)
        {
            state.epoch += 1;
            self.0.stop_running(&mut state).await;
        }
        if state.running.is_none() {
            let running = self.0.start(wanted.flatten(), skills).await?;
            state.running = Some(running);
        }
        let record = state
            .running
            .as_ref()
            .map(|running| running.record.clone())
            .ok_or_else(|| io::Error::other("OpenCode didn't start."))?;
        state.users += 1;
        state.epoch += 1;
        Ok(Use {
            server: self.clone(),
            held: true,
            record,
        })
    }

    /// The box is being replaced: it goes on running for the next one.
    pub async fn hand_over(&self) {
        let mut state = self.0.state.lock().await;
        if let Some(running) = state.running.as_mut() {
            if let Some(feed) = &running.feed { feed.abort(); }
            running.process.keep_running();
        }
        state.running = None;
    }

    /// Stopped now, whoever uses it (the box stops, or OpenCode's sign-in changed under it).
    pub async fn stop(&self) {
        let mut state = self.0.state.lock().await;
        state.epoch += 1;
        self.0.stop_running(&mut state).await;
    }

    /// Read an old conversation with the program owning its database. An existing
    /// server stays in use; if none runs, a standalone export holds the start gate
    /// so a new server cannot open the same data halfway through the export.
    pub(crate) async fn with_export_program<T, F, Fut>(&self, read: F) -> io::Result<Option<T>>
    where
        F: FnOnce(PathBuf) -> Fut,
        Fut: std::future::Future<Output = io::Result<T>>,
    {
        let mut state = self.0.state.lock().await;
        self.0.adopt(&mut state).await;
        if let Some(record) = state.running.as_ref().map(|running| running.record.clone()) {
            if record.version.split('.').count() != 3 || record.version.split('.').any(|part| part.parse::<u64>().is_err()) {
                return Err(io::Error::other("The running OpenCode version cannot be read."));
            }
            let name = if cfg!(windows) { "opencode.exe" } else { "opencode" };
            let executable = self.0.root.join("engine").join(&record.version).join(name);
            if !executable.is_file() {
                return Err(io::Error::other("The running OpenCode executable cannot be found."));
            }
            state.users += 1;
            state.epoch += 1;
            let _used = Use { server: self.clone(), record, held: true };
            drop(state);
            return read(executable).await.map(Some);
        }
        let executable = self.0.executable();
        if !executable.is_file() {
            return Ok(None);
        }
        let result = read(executable).await;
        drop(state);
        result.map(Some)
    }

    /// The shared updater has published a version. Only retire unused releases
    /// after taking up any server a previous resident left running.
    pub(super) async fn prune_if_stopped(&self) {
        let mut state = self.0.state.lock().await;
        self.0.adopt(&mut state).await;
        if state.running.is_none() {
            crate::program_updates::retire_opencode_releases(&self.0.root);
        }
    }

    /// Its process now, for tests and measurements.
    pub async fn pid(&self) -> Option<u32> {
        self.0
            .state
            .lock()
            .await
            .running
            .as_ref()
            .map(|running| running.process.identity().pid)
    }
}

impl Inner {
    fn announce(&self, record: &Record) {
        let _ = self.events.send(Arc::new(Event {
            kind: Kind::Other,
            name: "kuvo.server.started".into(),
            data: serde_json::json!({"version": record.version}),
        }));
    }

    fn executable(&self) -> PathBuf {
        if self.native_sign_ins.is_some() {
            return self.program.executable.clone();
        }
        kuvo_store::home::opencode_executable(&self.root)
            .unwrap_or_else(|| self.program.executable.clone())
    }

    fn record_file(&self) -> PathBuf {
        self.folder.join("server.json")
    }

    /// The one a box before this one started, taken up where it still runs; its record gone where
    /// it doesn't.
    async fn adopt(self: &Arc<Self>, state: &mut State) {
        if let Some(running) = &state.running {
            if !running.process.confirmed_dead() {
                return;
            }
            self.forget_exited(state);
        }
        if self.native_sign_ins.is_some() {
            return;
        }
        let Ok(bytes) = fs::read(self.record_file()) else {
            return;
        };
        let Ok(record) = serde_json::from_slice::<Record>(&bytes) else {
            let _ = fs::remove_file(self.record_file());
            return;
        };
        let executable = self.executable();
        // (An earlier box's, of another installed version, is taken up too: it finishes the turns it
        // runs, and goes once nothing uses it.)
        let older = std::cell::Cell::new(false);
        let opened = AdoptedProcess::open(
            record.pid,
            Some(&record.start_identity),
            |exe| {
                let other = !same_file(exe, &executable) && versioned_here(exe, &executable);
                older.set(other);
                other || same_file(exe, &executable)
            },
            Some(&record.recovery_name()),
        );
        match opened {
            Ok(Some(process)) => {
                self.announce(&record);
                let feed = self.clone().follow(record.clone());
                state.running = Some(Running {
                    record,
                    process: Process::Adopted(process),
                    feed: Some(feed),
                    older: older.get(),
                });
                state.epoch += 1;
                // (Its settings name the relay for the servers the box signs in to: the relay is
                // told them again, as this box's relay didn't give them.)
                let relay = self.relay.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
                if let Some(relay) = relay {
                    let _ = relay.engine_servers(&self.root).await;
                }
                // (Nothing here uses it yet: it stops in a while unless something does.)
                if state.users == 0 && state.threads == 0 {
                    self.plan_stop(state.epoch);
                }
            }
            _ => {
                #[cfg(unix)]
                retire_ssh(&self.root, &record);
                let _ = fs::remove_file(self.record_file());
            }
        }
    }

    async fn start(self: &Arc<Self>, agents: Option<Value>, skills: Option<String>) -> io::Result<Running> {
        if self.native_sign_ins.is_some() {
            self.retire_native_record().await?;
        }
        let executable = self.executable();
        if !executable.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "Kuvo Code hasn't set OpenCode up on this computer yet.",
            ));
        }
        let root = self.root.clone();
        let agents = if self.native_sign_ins.is_some() {
            None
        } else {
            tokio::task::spawn_blocking(move || {
                let projected = if agents.is_some() || !root.join(kuvo_store::subagents::FILE).is_file() { agents } else {
                    let location = if kuvo_store::settings::is_mac(&root) {
                        crate::permissions::ConfigLocation::Desktop
                    } else { crate::permissions::ConfigLocation::Machine };
                    crate::custom_subagents::opencode_layer(&crate::custom_subagents::Source::new(root.clone(), location).settings()?).get("agents").cloned()
                };
                kuvo_store::settings::project_opencode(&root)?;
                Ok::<_, io::Error>(projected)
            }).await??
        };
        kuvo_store::files::private_folder(&self.folder)?;
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
            .local_addr()?
            .port();
        let mut token = [0; 24];
        getrandom::fill(&mut token).map_err(io::Error::other)?;
        let password = format!("kuvo-{}", hex::encode(token));
        let mut env = self.program.env.clone();
        crate::login_path::apply(&mut env);
        // The shared program updater owns versioned downloads; OpenCode must not replace itself.
        env.insert("OPENCODE_DISABLE_AUTOUPDATE".into(), "1".into());
        for key in ["OPENCODE_PASSWORD", "OPENCODE_SERVER_PASSWORD"] {
            env.insert(key.into(), password.clone().into());
        }
        for key in ["OPENCODE_USERNAME", "OPENCODE_SERVER_USERNAME"] {
            env.insert(key.into(), "opencode".into());
        }
        let config = if self.native_sign_ins.is_some() {
            // No conversations, Kuvo tools or skills on the sign-in service.
            serde_json::json!({"permission": {"*": "deny"}})
        } else {
            self.config(agents.as_ref()).await
        };
        env.insert("OPENCODE_CONFIG_CONTENT".into(), config.to_string().into());
        #[cfg(unix)]
        let mut ssh = if self.native_sign_ins.is_some() {
            None
        } else {
            env.retain(|key, _| !key.eq_ignore_ascii_case("SSH_AUTH_SOCK"));
            let mut random = [0; 6];
            getrandom::fill(&mut random).map_err(io::Error::other)?;
            let id = hex::encode(random);
            let registration = kuvo_store::vault_ssh::Registration::OpenCode { id: id.clone(), process: None };
            if let Ok(socket) = kuvo_store::vault_ssh::register(&self.root, &registration) {
                kuvo_store::vault_ssh::ready(&self.root, &socket).await;
                env.insert("SSH_AUTH_SOCK".into(), socket.into_os_string());
                Some(PendingSsh { home: self.root.clone(), id, keep: false })
            } else { None }
        };
        let mut spawn = Spawn::new(executable.clone(), env);
        spawn.priority = Priority::Background;
        let workspace = self.root.join("workspace");
        fs::create_dir_all(&workspace)?;
        spawn.cwd = Some(workspace);
        spawn.args = [
            "serve",
            "--port",
            &port.to_string(),
            "--hostname",
            "127.0.0.1",
        ]
        .map(OsString::from)
        .into();
        if self.native_sign_ins.is_none() {
            let log = self.folder.join("server.log");
            kuvo_store::files::write_atomic(&log, b"")?;
            let log = fs::OpenOptions::new().write(true).open(log)?;
            spawn.stdout = Stdio::File(log.try_clone()?);
            spawn.stderr = Stdio::File(log);
        } else {
            // The upstream sign-in service may log credential errors.
            spawn.stdout = Stdio::Null;
            spawn.stderr = Stdio::Null;
            spawn.args.extend(["--log-level".into(), "none".into()]);
        }
        let record_name = format!("kuvo-opencode-{}", password.trim_start_matches("kuvo-"));
        let mut child = spawn.spawn_recoverable(&record_name)?;
        let identity = child.identity().clone();
        #[cfg(unix)]
        if let Some(ssh) = &ssh {
            let _ = kuvo_store::vault_ssh::register(&self.root, &kuvo_store::vault_ssh::Registration::OpenCode {
                id: ssh.id.clone(), process: Some(identity.clone())
            });
        }

        let record = Record {
            pid: identity.pid,
            port,
            password,
            version: executable.parent().and_then(|folder| folder.file_name()).map(|name| name.to_string_lossy().into_owned()).unwrap_or_default(),
            start_identity: identity.start_identity,
            agents,
            #[cfg(unix)]
            ssh_registration: ssh.as_ref().map(|ssh| ssh.id.clone()),
            #[cfg(not(unix))]
            ssh_registration: None,
            skills,
            native_executable: self.native_sign_ins.as_ref().map(|_| executable.clone()),
        };
        // Kept at once: a replacement box either takes up its conversation
        // server or, for sign-ins, retires the interrupted owned process.
        kuvo_store::files::write_atomic(&self.record_file(), &serde_json::to_vec(&record)?)?;
        let deadline = tokio::time::Instant::now() + READY;
        loop {
            let answered = self
                .call(
                    &record,
                    Method::GET,
                    if self.native_sign_ins.is_some() { "api/integration" } else { "api/session?limit=1" },
                    None,
                    None,
                    Duration::from_secs(2),
                )
                .await
                .is_ok_and(|answer| self.native_sign_ins.is_none()
                    || answer.get("data").and_then(Value::as_array).is_some_and(|providers| !providers.is_empty()));
            if answered {
                break;
            }
            if child.has_exited().unwrap_or(true) || tokio::time::Instant::now() >= deadline {
                let _ =
                    tokio::task::spawn_blocking(move || child.stop(Duration::ZERO, |_| {})).await;
                let _ = fs::remove_file(self.record_file());
                return Err(io::Error::other("OpenCode didn't start: try again."));
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        #[cfg(unix)]
        if let Some(ssh) = &mut ssh { ssh.keep = true; }
        self.announce(&record);
        // Only conversation servers need the session feed. The sign-in service
        // reads provider state afresh and must not subscribe to terminal history.
        let feed = self.native_sign_ins.is_none().then(|| self.clone().follow(record.clone()));
        Ok(Running {
            record,
            process: Process::Spawned(child),
            feed,
            older: false,
        })
    }

    /// A native sign-in process may have survived an abrupt resident exit.
    /// Recover only the identity in our separate private record, never a
    /// terminal server or a PID guessed from a port. Refuse uncertain cleanup.
    async fn retire_native_record(&self) -> io::Result<()> {
        let file = self.record_file();
        let bytes = match fs::read(&file) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let record: Record = serde_json::from_slice(&bytes)?;
        let executable = record.native_executable.as_ref().filter(|path| {
            path.starts_with(crate::program_updates::store::program_root(&self.root, "opencode"))
        }).ok_or_else(|| io::Error::other("The previous OpenCode sign-in process couldn't be verified."))?;
        if record.identity().state() != ProcessState::Stale {
            let process = AdoptedProcess::open(
                record.pid, Some(&record.start_identity),
                |actual| actual == executable || same_file(actual, executable),
                Some(&record.recovery_name()),
            )?;
            if let Some(mut process) = process {
                tokio::task::spawn_blocking(move || process.stop(Duration::from_secs(5))).await??;
            } else if record.identity().state() != ProcessState::Stale {
                return Err(io::Error::other("The previous OpenCode sign-in process couldn't be verified."));
            }
        }
        kuvo_store::files::remove_file_synced(&file)
    }

    /// Its settings for the box's conversations: it asks before the tools Ask First is about (the
    /// box answers by the conversation's rules), and Kuvo's tools are one of its MCP servers.
    async fn config(&self, agents: Option<&Value>) -> Value {
        let mut config = serde_json::json!({"permission": super::asks()});
        // Older installations may keep Kuvo's skill store beside the current
        // home. OpenCode's XDG_CONFIG_HOME is contained in this home, so name
        // that configured store as an additional native location.
        let skills = kuvo_store::skills::store(&self.root);
        if skills != self.root.join("config/opencode/skills")
            && kuvo_store::skills::plain_store_root(&self.root, &skills)
            && let Ok(settings) = kuvo_store::settings::value_async(
                &self.root, kuvo_store::settings::is_mac(&self.root)
            ).await
        {
            let mut places = settings["skills"].as_array().cloned().unwrap_or_default();
            let skill_location = serde_json::json!(skills);
            if !places.contains(&skill_location) {
                places.push(skill_location);
            }
            config["skills"] = serde_json::json!(places);
        }
        if let Some(agents) = agents {
            config["agents"] = agents.clone();
        }
        let relay = self
            .relay
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let (tools, signing) = match relay {
            Some(relay) => (relay.engine_tools().await.ok().flatten(), relay.engine_servers(&self.root).await.unwrap_or_default()),
            None => (None, Vec::new()),
        };
        if let (Some(tools), Ok(program)) = (tools, std::env::current_exe()) {
            let timeout = tools.timeout.as_millis();
            // (Its settings keep MCP servers under `mcp.servers`, as `opencode mcp add` writes them.)
            config["mcp"] = serde_json::json!({"servers": {crate::tool_relay::TOOL_SERVER_NAME: {
                "type": "local", "command": [program, "mcp"], "codemode": false,
                "environment": {
                    "KUVO_TOOL_RELAY": tools.url,
                    "KUVO_TOOL_RELAY_KEY": tools.authorization,
                    "KUVO_TOOL_TIMEOUT": timeout.to_string(),
                },
                "timeout": {"execution": timeout},
            }}});
        }
        // The servers the box signs in to, through the relay with the box's sign-ins: OpenCode
        // doesn't sign in to them itself.
        for server in signing {
            config["mcp"]["servers"][&server.name] = serde_json::json!({
                "type": "remote", "url": server.url, "oauth": false,
                "headers": {"Authorization": server.authorization},
                "timeout": {"execution": server.timeout.as_millis()},
            });
        }
        config
    }

    /// Released clients can still send a raw OpenCode turn through the compatibility
    /// routes. No Rust thread holds those turns, and an event watcher is not a user.
    /// Ask OpenCode itself only at a stop boundary, never on a periodic list read.
    async fn native_busy(&self, running: &Running) -> Option<bool> {
        if self.native_sign_ins.is_some() {
            // It owns no sessions. A terminal turn using the same DB is not its turn.
            return Some(false);
        }
        let exited = match &running.process {
            Process::Spawned(child) => child.has_exited().is_ok_and(|exited| exited),
            Process::Adopted(child) => child.identity().state() == ProcessState::Stale,
        };
        if exited {
            return Some(false);
        }
        let answer = self.call(
            &running.record, Method::GET, "api/session/active", None, None, Duration::from_secs(3),
        ).await;
        match answer.as_ref().map(|answer| &answer["data"]) {
            Ok(Value::Array(ids)) => Some(!ids.is_empty()),
            Ok(Value::Object(ids)) => Some(ids.values().any(|busy| busy.as_bool() != Some(false))),
            _ => None,
        }
    }

    /// One user fewer: with none left, it stops after a short grace unless used again meanwhile.
    async fn let_go(self: Arc<Self>, kind: UserKind) {
        let mut state = self.state.lock().await;
        match kind {
            UserKind::Operation => state.users = state.users.saturating_sub(1),
            UserKind::Thread => state.threads = state.threads.saturating_sub(1),
        }
        state.epoch += 1;
        if state.users == 0 && state.threads == 0 {
            if let Some(running) = state.running.as_ref()
                && self.older(running) && self.native_busy(running).await == Some(false)
            {
                self.stop_running(&mut state).await;
            } else {
                self.plan_stop(state.epoch);
            }
        }
    }

    /// Whether it's an earlier box's, of another OpenCode than this box's.
    fn older(&self, running: &Running) -> bool {
        if self.native_sign_ins.is_some() {
            return false;
        }
        running.older || kuvo_store::home::opencode_executable(&self.root).as_deref().and_then(Path::parent).and_then(|folder| folder.file_name()).is_some_and(|name| name != std::ffi::OsStr::new(&running.record.version))
    }

    fn plan_stop(self: &Arc<Self>, epoch: u64) {
        let inner = self.clone();
        tokio::spawn(async move {
            let grace = crate::process_users::RELEASE_GRACE;
            let mut delay = grace;
            let mut warned = false;
            loop {
                tokio::time::sleep(delay).await;
                let mut state = inner.state.lock().await;
                if state.epoch != epoch || state.users != 0 || state.threads != 0 {
                    return;
                }
                if let Some(running) = state.running.as_ref() {
                    match inner.native_busy(running).await {
                        Some(false) => {}
                        Some(true) => { delay = grace; continue; }
                        None => {
                            // Preserve work where its status is unknown, but don't
                            // keep probing a server that isn't answering every five seconds.
                            if !warned {
                                eprintln!("OpenCode's active sessions could not be read; waiting before stopping it.");
                                warned = true;
                            }
                            delay = Duration::from_secs(30);
                            continue;
                        }
                    }
                }
                inner.stop_running(&mut state).await;
                return;
            }
        });
    }

    async fn stop_running(&self, state: &mut State) {
        let Some(mut running) = state.running.take() else {
            return;
        };
        #[cfg(unix)]
        retire_ssh(&self.root, &running.record);
        if let Some(feed) = &running.feed { feed.abort(); }
        let stopped = tokio::task::spawn_blocking(move || running.process.stop()).await;
        let stopped = matches!(stopped, Ok(Ok(())));
        if self.native_sign_ins.is_none() && stopped {
            crate::program_updates::retire_opencode_releases(&self.root);
        }
        if self.native_sign_ins.is_none() {
            let _ = fs::remove_file(self.record_file());
        } else if stopped {
            let _ = kuvo_store::files::remove_file_synced(&self.record_file());
        }
        let mut event = Event::own(Kind::Exited);
        // This is an explicit server stop (normally only when idle). The active
        // listener, if one remains during shutdown, must not start it again.
        event.data = serde_json::json!({"intentional": true});
        let _ = self.events.send(Arc::new(event));
    }

    /// A request to one of its routes, as every one to it is made: its address and password.
    fn request(&self, record: &Record, method: Method, path: &str) -> reqwest::RequestBuilder {
        self.client
            .request(method, record.url(path))
            .basic_auth("opencode", Some(&record.password))
    }

    async fn call(
        &self,
        record: &Record,
        method: Method,
        path: &str,
        body: Option<&Value>,
        directory: Option<&Path>,
        wait: Duration,
    ) -> Result<Value, Failure> {
        let mut request = self.request(record, method, path).timeout(wait);
        if let Some(directory) = directory {
            request = request.header("x-opencode-directory", encode(&directory.to_string_lossy()));
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request.send().await.map_err(|error| Failure {
            status: None,
            message: format!("OpenCode didn't answer: {error}"),
        })?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        let value = serde_json::from_str(&text).unwrap_or(Value::String(text));
        if !status.is_success() {
            let message = value["message"]
                .as_str()
                .or_else(|| value["data"]["message"].as_str())
                .or_else(|| value["error"]["message"].as_str())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("OpenCode answered {status}."));
            return Err(Failure {
                status: Some(status.as_u16()),
                message,
            });
        }
        Ok(value)
    }

    /// Release a confirmed dead process and notify its turns before a new process can start.
    fn forget_exited(&self, state: &mut State) {
        let _ = fs::remove_file(self.record_file());
        if let Some(running) = state.running.take() {
            #[cfg(unix)]
            retire_ssh(&self.root, &running.record);
            if let Some(feed) = &running.feed { feed.abort(); }
        }
        let _ = self.events.send(Arc::new(Event::own(Kind::Exited)));
    }

    /// Its events, read for as long as it runs, again after a drop.
    fn follow(self: Arc<Self>, record: Record) -> tokio::task::AbortHandle {
        tokio::spawn(async move {
            let mut first = true;
            loop {
                let request = self
                    .request(&record, Method::GET, "api/event")
                    .header("accept", "text/event-stream");
                if let Ok(response) = request.send().await
                    && response.status().is_success()
                {
                    if !std::mem::take(&mut first) {
                        let _ = self.events.send(Arc::new(Event::own(Kind::Reconnected)));
                    }
                    let mut stream = response.bytes_stream();
                    let mut buffer = Vec::new();
                    while let Ok(Some(Ok(chunk))) = tokio::time::timeout(QUIET, stream.next()).await
                    {
                        buffer.extend_from_slice(&chunk);
                        while let Some(end) = find(&buffer, b"\n\n") {
                            let frame: Vec<u8> = buffer.drain(..end + 2).collect();
                            if let Some(event) = parse(&frame) {
                                let _ = self.events.send(Arc::new(event));
                            }
                        }
                    }
                }
                // A crashed server has no reconnect event. Check the owned process rather
                // than treating a temporary feed/network drop as a stopped conversation.
                {
                    let mut state = self.state.lock().await;
                    match state.running.as_ref() {
                        Some(running) if running.record == record => {
                            if running.process.confirmed_dead() {
                                self.forget_exited(&mut state);
                                return;
                            }
                        }
                        _ => return,
                    }
                }
                first = false;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        })
        .abort_handle()
    }
}

/// Whether it starts again for a conversation's subagents' settings: only where they differ, and
/// nothing uses it now.
fn starts_again(running: &Option<Value>, wanted: &Option<Value>, users: usize) -> bool {
    running != wanted && users == 0
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// One frame of its feed (`data: {"type": …, "data": …}` lines).
fn parse(frame: &[u8]) -> Option<Event> {
    let text = String::from_utf8_lossy(frame);
    let data: Vec<&str> = text
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(str::trim_start)
        .collect();
    if data.is_empty() {
        return None;
    }
    let value: Value = serde_json::from_str(&data.join("\n")).ok()?;
    let name = value["type"].as_str()?.to_owned();
    let data = value.get("data").cloned().unwrap_or(Value::Null);
    Some(Event {
        kind: Kind::of(&name),
        name,
        data,
    })
}

/// Another OpenCode in the same engine folder as `executable` (`engine/<version>/opencode`):
/// an earlier box's release.
fn versioned_here(found: &Path, executable: &Path) -> bool {
    let root = |file: &Path| file.parent()?.parent().map(Path::to_owned);
    found.file_name() == executable.file_name()
        && matches!((root(found), root(executable)), (Some(found), Some(expected)) if same_file(&found, &expected))
}

fn same_file(found: &Path, expected: &Path) -> bool {
    match (fs::canonicalize(found), fs::canonicalize(expected)) {
        (Ok(found), Ok(expected)) => found == expected,
        _ => false,
    }
}

/// A folder as its header takes it (each part percent-encoded).
pub fn encode(text: &str) -> String {
    use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
    const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'!')
        .remove(b'~')
        .remove(b'*')
        .remove(b'\'')
        .remove(b'(')
        .remove(b')');
    utf8_percent_encode(text, COMPONENT).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_of_its_feed_is_its_type_and_data() {
        let event = parse(b"id: 4\nevent: message\ndata: {\"type\":\"session.text.delta\",\"data\":{\"delta\":\"Hi\"}}\n\n").unwrap();
        assert_eq!(
            (event.kind, event.name.as_str()),
            (Kind::TextDelta, "session.text.delta")
        );
        assert_eq!(event.data["delta"], "Hi");
        assert!(parse(b": heartbeat\n\n").is_none());
    }

    #[test]
    fn it_starts_again_for_other_subagents_only_while_nothing_uses_it() {
        let general = Some(serde_json::json!({"general": {"model": "opencode-go/x"}}));
        assert!(starts_again(&None, &general, 0));
        assert!(!starts_again(&None, &general, 1), "in use: it goes on as it is");
        assert!(!starts_again(&general, &general.clone(), 0));
        assert!(starts_again(&general, &None, 0));
    }

    #[test]
    fn a_folder_goes_in_its_header_encoded() {
        assert_eq!(encode("/Users/a b/ü"), "%2FUsers%2Fa%20b%2F%C3%BC");
    }
}
