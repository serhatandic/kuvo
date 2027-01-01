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
    sync::{
        Arc, Mutex as Plain, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use futures_util::StreamExt;
use kuvo_os::process::{
    AdoptedProcess, ChildGroup, Priority, ProcessIdentity, ProcessState, Spawn, Stdio,
};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, broadcast, watch};

use tokio_util::sync::CancellationToken;
use super::OpenCodeProgram;

/// Kuvo's tools for its one server: what the program that forwards them is given, and how long a
/// tool may take.
async fn engine_forwarder(relay: &crate::tool_relay::ToolRelay) -> Option<(Vec<(&'static str, String)>, Duration)> {
    let tools = relay.engine_tools().await.ok().flatten()?;
    match relay.forwarder_env(&tools.authorization, tools.timeout) {
        Ok(env) => Some((env, tools.timeout)),
        Err(error) => {
            eprintln!("Kuvo's tools couldn't be given to OpenCode: {error}");
            None
        }
    }
}

/// How the password Kuvo makes for its own server starts.
const PASSWORD: &str = "kuvo-";
/// How long Kuvo's plugin may take to run in a server that has started.
const WITHHOLD: Duration = Duration::from_secs(10);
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
    /// Your permission rules at launch (`told::fingerprint`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rules: Option<String>,
    /// Only the native sign-in service records its leased launch path. A
    /// successor may clean up this owned process after a crash, not adopt a
    /// terminal process or continue an interrupted sign-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    native_executable: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    database: Option<PathBuf>,
}

impl Record {
    fn recovery_name(&self) -> String {
        format!(
            "kuvo-opencode-{}",
            self.password.trim_start_matches(PASSWORD)
        )
    }

    pub(crate) fn probe(
        identity: &ProcessIdentity, port: u16, password: String, version: String, executable: PathBuf,
    ) -> Self {
        Self {
            pid: identity.pid,
            start_identity: identity.start_identity.clone(),
            port,
            password,
            version,
            agents: None,
            ssh_registration: None,
            skills: None,
            rules: None,
            native_executable: Some(executable),
            database: None,
        }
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

struct PendingSsh { home: PathBuf, id: String, keep: bool }

impl Drop for PendingSsh {
    fn drop(&mut self) {
        if !self.keep {
            kuvo_store::vault_ssh::retire(&self.home, &format!("opencode-{}", self.id));
        }
    }
}

/// What a server that didn't start was to read (`told`), gone unless its record says it runs.
struct PendingTexts(PathBuf);

impl Drop for PendingTexts {
    fn drop(&mut self) {
        if !self.0.join("server.json").exists() {
            super::told::forget(&self.0);
        }
    }
}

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

/// What a failure says when the server gave no words of its own.
const UNSAID: &str = "OpenCode answered";

impl Failure {
    /// A route it doesn't have: not found, and nothing said of what (a missing shell, say, is
    /// named).
    pub fn no_such_route(&self) -> bool {
        matches!(self.status, Some(404 | 405)) && self.message.starts_with(UNSAID)
    }
}

impl From<Failure> for io::Error {
    fn from(failure: Failure) -> Self {
        io::Error::other(failure.message)
    }
}

fn mark(password: &str) -> String {
    format!("kuvo_{}", &hex::encode(Sha256::digest(password))[..16])
}

/// How long it keeps a folder open in which nothing happens (its own default is an hour).
fn folder_idle() -> String {
    if std::env::var_os("KUVO_TEST_PATH_ONLY").as_deref() == Some(std::ffi::OsStr::new("1"))
        && let Ok(idle) = std::env::var("KUVO_TEST_OPENCODE_FOLDER_IDLE")
    {
        return idle;
    }
    "5 minutes".into()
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
    legacy_private: bool,
    /// The second one, for projects that are held (`held`): it lives as this one does.
    held: Option<Server>,
    /// Held while one of the two starts: both make or bring up to date the same database then, and
    /// one of them would end over it.
    starting: Arc<Mutex<()>>,
    /// It's that second one: no project's own settings on it.
    without_projects: bool,
    /// Where Kuvo's tools are, given to it as one of its MCP servers when it starts.
    relay: Plain<Option<crate::tool_relay::ToolRelay>>,
    client: reqwest::Client,
    state: Mutex<State>,
    events: broadcast::Sender<Arc<Event>>,
    /// Its turns under way are left for the next box (their notes saved): it may go on for it.
    turns_left: AtomicBool,
    /// Stopped with the box for good: no box follows to take it up.
    ended: AtomicBool,
}

struct NativeOwnership {
    _program: Option<crate::program_updates::store::Staged>,
    _lock: kuvo_store::locks::FileLock,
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
    feed: Option<Feed>,
    /// An earlier box's, of another OpenCode than this box's.
    older: bool,
    _lease: Option<crate::program_updates::store::Lease>,
}

struct Feed {
    task: tokio::task::AbortHandle,
    ready: watch::Receiver<bool>,
}

impl Feed {
    fn abort(&self) { self.task.abort(); }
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
    // Private to this caller and its clones. Interrupt the current GET
    // when Stop arrives, then bound all verification reads by one deadline.
    reads_until: watch::Sender<Option<tokio::time::Instant>>,
}

impl Caller {
    pub(super) fn identity(&self) -> ProcessIdentity {
        self.record.identity()
    }

    /// Tells of each change of your settings.
    pub fn settings(&self) -> kuvo_store::settings_store::Changes {
        kuvo_store::settings_store::changes(&self.inner.root, &[kuvo_store::settings_store::SETTINGS])
    }

    /// The word its plugin puts to an ask only the box is to answer (`withheld`).
    pub(super) fn mark(&self) -> String {
        mark(&self.record.password)
    }

    /// COMPAT(2027-03-11): A request of its own to one of its routes (an older Mac's, passed through as it sent it).
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    pub fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        self.inner.request(&self.record, method, path)
    }

    pub(super) fn interrupt_reads(&self) {
        self.reads_until.send_if_modified(|at| {
            if at.is_some() { return false; }
            *at = Some(tokio::time::Instant::now());
            true
        });
    }

    pub(super) fn verify_until(&self, until: tokio::time::Instant) {
        self.reads_until.send_replace(Some(until));
    }

    pub(super) fn deadline(&self) -> Option<tokio::time::Instant> {
        *self.reads_until.borrow()
    }

    /// One transcript or activity request. Time spent writing the reply,
    /// paging through other requests or waiting on a child is never charged.
    pub(super) async fn read(&self, path: &str, directory: Option<&Path>) -> Result<Value, Failure> {
        let mut limit = self.reads_until.subscribe();
        let mut wait = Duration::from_secs(8);
        if let Some(at) = *limit.borrow_and_update() {
            wait = wait.min(at.saturating_duration_since(tokio::time::Instant::now()));
        }
        if !wait.is_zero() {
            tokio::select! {
                result = self.inner.call(&self.record, Method::GET, path, None, directory, wait) => return result,
                _ = limit.changed() => {}
            }
        }
        Err(Failure { status: None, message: "Stopped reading OpenCode’s reply.".into() })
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
    /// Subscribe before handing OpenCode anything that can emit turn
    /// events. The first connection, unlike a reconnect, emits no gap
    /// notification; submitting before it was ready could lose the whole turn.
    pub(super) async fn listen(&self) -> io::Result<broadcast::Receiver<Arc<Event>>> {
        let events = self.server.events();
        let mut ready = {
            let state = self.server.0.state.lock().await;
            state.running.as_ref()
                .filter(|running| running.record == self.record)
                .and_then(|running| running.feed.as_ref())
                .map(|feed| feed.ready.clone())
                .ok_or_else(|| io::Error::other("OpenCode's event stream is not available."))?
        };
        tokio::time::timeout(WAIT, ready.wait_for(|connected| *connected))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "OpenCode's event stream didn't start. Try again."))?
            .map_err(|_| io::Error::other("OpenCode's event stream stopped. Try again."))?;
        Ok(events)
    }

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
                rules: None,
                native_executable: None,
                database: None,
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
            reads_until: watch::Sender::new(None),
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
        let client = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().unwrap_or_default();
        let held = Self::new_with_program(root, program.clone(), None, false, super::held::FOLDER, client.clone());
        Self::with_held(root, program, None, false, "run/agents/opencode", client, Some(held))
    }

    /// Explicit old runtime used for historical cutover rehearsals, never selected
    /// as a fallback by the resident.
    pub fn legacy_private(root: &Path, program: OpenCodeProgram) -> Self {
        let client = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().unwrap_or_default();
        Self::new_with_program(root, program, None, true, "run/agents/opencode", client)
    }

    /// A credential/session transfer service with its own process record.
    pub(super) fn migration_service(root: &Path, name: &'static str, program: OpenCodeProgram) -> io::Result<Self> {
        let folder = match name {
            "private" => "run/agents/opencode-migration-private",
            "native" => "run/agents/opencode-migration-native",
            _ => return Err(io::Error::other("Unknown OpenCode migration service.")),
        };
        let dir = root.join(folder);
        kuvo_store::files::private_folder(&dir)?;
        let lock = kuvo_store::locks::try_file_lock(&dir.join("service.lock"))?;
        let client = reqwest::Client::builder().no_proxy()
            .redirect(reqwest::redirect::Policy::none()).build().map_err(io::Error::other)?;
        Ok(Self::new_with_program(root, program, Some(NativeOwnership {
            _program: None, _lock: lock,
        }), true, folder, client))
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
            _program: Some(staged),
            _lock: lock,
        }), false, "run/agents/opencode-sign-ins", client))
    }

    fn new_with_program(
        root: &Path,
        program: OpenCodeProgram,
        native_sign_ins: Option<NativeOwnership>,
        legacy_private: bool,
        folder: &str,
        client: reqwest::Client,
    ) -> Self {
        Self::with_held(root, program, native_sign_ins, legacy_private, folder, client, None)
    }

    fn with_held(
        root: &Path,
        program: OpenCodeProgram,
        native_sign_ins: Option<NativeOwnership>,
        legacy_private: bool,
        folder: &str,
        client: reqwest::Client,
        held: Option<Self>,
    ) -> Self {
        let (events, _) = broadcast::channel(1024);
        Self(Arc::new(Inner {
            folder: root.join(folder),
            root: root.to_owned(),
            program,
            native_sign_ins,
            legacy_private,
            starting: held.as_ref().map(|held| held.0.starting.clone()).unwrap_or_default(),
            held,
            without_projects: folder == super::held::FOLDER,
            relay: Plain::new(None),
            client,
            state: Mutex::new(State::default()),
            events,
            turns_left: AtomicBool::new(false),
            ended: AtomicBool::new(false),
        }))
    }

    /// The one for projects that are held; none on that one itself, or on a service's.
    pub fn held(&self) -> Option<&Self> {
        self.0.held.as_ref()
    }

    /// The one to ask in `directory` for `session`, or for none in particular: a project that's held
    /// for whoever asks is never opened on the shared one.
    pub async fn for_folder(&self, directory: &Path, session: Option<&str>) -> io::Result<&Self> {
        let Some(held) = self.held() else { return Ok(self) };
        let view = crate::project_starts::view_now(&kuvo_store::home::Home::new(self.0.root.clone())?, directory, session).await?;
        if view.holds(crate::accounts::AgentKind::OpenCode) {
            return Ok(held);
        }
        self.opens(directory, view).await?;
        Ok(self)
    }

    /// Before `directory`, whose project isn't held, is opened on this one: the person's own servers
    /// keep their names there.
    pub(super) async fn opens(&self, directory: &Path, view: crate::project_starts::answers::View) -> io::Result<()> {
        let (home, directory, env) = (self.0.root.clone(), directory.to_owned(), self.0.program.env.clone());
        tokio::task::spawn_blocking(move || super::own::hand_over(&home, &directory, &view, &env)).await?
    }

    /// One that runs now, this one or the one for held projects: what's in their database, either says.
    pub async fn use_any_running(&self) -> Option<Use> {
        match (self.use_running().await, self.held()) {
            (None, Some(held)) => held.use_running().await,
            (used, _) => used,
        }
    }

    /// Kuvo's tools, from the relay: given to it as one of its MCP servers when it next starts.
    pub fn tools_from(&self, relay: crate::tool_relay::ToolRelay) {
        if let Some(held) = self.held() {
            held.tools_from(relay.clone());
        }
        *self
            .0
            .relay
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(relay);
    }

    /// Kuvo's tools as the conversation `session` is offered them. Its one connection to them
    /// serves every session, so each session's own rules and instructions narrow them. None
    /// where it isn't given Kuvo's tools.
    pub(super) async fn tool_offer(&self, session: &str) -> Option<crate::tool_relay::EngineOffer> {
        let relay = self.0.relay.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()?;
        relay.engine_offer(session).await
    }

    pub fn executable(&self) -> PathBuf {
        self.0.executable()
    }

    /// Kuvo's folder.
    pub(super) fn root(&self) -> &Path {
        &self.0.root
    }

    /// Resolve the same login-shell overrides used at startup. Never edit the
    /// retained private migration source or guess a path from a database name.
    pub fn legacy_auth(&self) -> io::Result<PathBuf> {
        let env = crate::login_path::opencode_environment(self.0.program.env.clone());
        let home = &self.0.root;
        let database = kuvo_store::opencode::native_database(home, &env)?;
        if super::migration::resolved_database(database) != kuvo_store::home::opencode_database(home) {
            return Err(io::Error::other("OpenCode’s data folder changed."));
        }
        kuvo_store::opencode::native_auth(home, &env)
    }

    /// Installed on PATH, or an existing private-install user awaiting the
    /// one-time official installation and migration.
    pub fn installed(&self) -> bool {
        self.executable().is_file() || self.0.has_private_install()
    }

    /// Its events, from now on.
    pub fn events(&self) -> broadcast::Receiver<Arc<Event>> {
        self.0.events.subscribe()
    }

    /// Recover the previous resident's server and interrupted auxiliary services.
    pub async fn recover(&self) {
        // A conversation server can have held turns across an update; adopt
        // it and let the existing idle policy retire it, rather than kill work.
        self.running().await;
        if let Some(held) = self.held() {
            held.running().await;
        }
        // Sign-in and migration servers cannot resume their interrupted
        // operations. The service locks also protect a newly started service
        // from this startup task if it is already in use.
        for name in [
            "opencode-sign-ins",
            "opencode-probe",
            "opencode-migration-private",
            "opencode-migration-native",
        ] {
            let folder = self.0.root.join("run/agents").join(name);
            let file = folder.join("server.json");
            if !file.is_file() { continue; }
            let Ok(_lock) = kuvo_store::locks::try_file_lock(&folder.join("service.lock")) else {
                continue;
            };
            if let Err(error) = retire_auxiliary_record(&self.0.root, &file, None).await {
                eprintln!("Kuvo could not retire an interrupted OpenCode service: {error}");
            }
        }
    }

    /// Where it runs now, if it does (one a box before this one started included): never
    /// starting it.
    pub async fn running(&self) -> Option<Record> {
        let mut state = self.0.state.lock().await;
        self.0.adopt(&mut state).await.ok()?;
        state.running.as_ref().map(|running| running.record.clone())
    }

    /// A fresh process can read the same messages, but cannot be running the old turn.
    pub(super) async fn adopted(&self) -> io::Result<bool> {
        let mut state = self.0.state.lock().await;
        self.0.adopt(&mut state).await?;
        Ok(state.running.as_ref().is_some_and(|running| matches!(running.process, Process::Adopted(_))))
    }

    /// Used while running, never started for it (the picker's live read).
    pub async fn use_running(&self) -> Option<Use> {
        let mut state = self.0.state.lock().await;
        self.0.adopt(&mut state).await.ok()?;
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
        self.use_for(None, CancellationToken::new()).await
    }

    /// Used for a conversation whose subagents' settings are `agents`: started with them where it
    /// isn't running, and started again with them where it runs with others and nothing uses it.
    /// (Used meanwhile, it goes on as it is: its settings are the whole server's.)
    pub async fn use_with(&self, agents: Option<Value>, cancel: CancellationToken) -> io::Result<Use> {
        self.use_for(Some(agents), cancel).await
    }

    async fn use_for(&self, wanted: Option<Option<Value>>, cancel: CancellationToken) -> io::Result<Use> {
        let (skills, rules) = if wanted.is_some() {
            (crate::skills::native_fingerprint(&kuvo_store::home::Home::new(self.0.root.clone())?).await?, self.0.rules().await.ok())
        } else {
            (None, None)
        };
        let mut state = tokio::select! {
            state = self.0.state.lock() => state,
            () = cancel.cancelled() => return Err(io::ErrorKind::Interrupted.into()),
        };
        self.0.adopt(&mut state).await?;
        // Don't admit another turn to the private database after cutover
        // begins. Existing turns, asks and receipt recovery still use the
        // adopted server; wait outside the start gate until those settle.
        while wanted.is_some() && state.running.as_ref().is_some_and(|running| running.older) {
            if state.users == 0
                && self.0.native_busy(state.running.as_ref().expect("running")).await == Some(false)
            {
                self.0.stop_running(&mut state).await;
                break;
            }
            drop(state);
            state = tokio::select! {
                () = cancel.cancelled() => return Err(io::ErrorKind::Interrupted.into()),
                state = async {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    self.0.state.lock().await
                } => state,
            };
            self.0.adopt(&mut state).await?;
        }
        if let (Some(agents), Some(running)) = (&wanted, &state.running)
            && (starts_again(&running.record.agents, agents, state.users)
                || ((running.record.skills != skills || rules.as_ref().is_some_and(|rules| running.record.rules != *rules)) && state.users == 0))
            && self.0.native_busy(running).await == Some(false)
        {
            state.epoch += 1;
            self.0.stop_running(&mut state).await;
        }
        // (An earlier box's of another version, with nothing on it: a new turn has the current one.)
        if state.users == 0
            && let Some(running) = state.running.as_ref()
            && (state.threads == 0 || running.older)
            && self.0.older(running)
            && self.0.native_busy(running).await == Some(false)
        {
            state.epoch += 1;
            self.0.stop_running(&mut state).await;
        }
        if state.running.is_none() {
            let running = self.0.start(wanted.flatten(), skills, cancel).await?;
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
        if let Some(held) = self.held() {
            Box::pin(held.hand_over()).await;
        }
        let mut state = self.0.state.lock().await;
        if let Some(running) = state.running.as_mut() {
            if let Some(feed) = &running.feed { feed.abort(); }
            running.process.keep_running();
        }
        state.running = None;
    }

    /// Its turns under way are left for the next box: it may go on for that one ([`Self::make_way`]).
    pub fn turns_left(&self) {
        self.0.turns_left.store(true, Ordering::SeqCst);
    }

    /// Stopped with the box for good (turned off, paused…): nothing is left for a next box.
    pub async fn end(&self) {
        self.0.ended.store(true, Ordering::SeqCst);
        self.stop().await;
    }

    pub fn ended(&self) -> bool {
        self.0.ended.load(Ordering::SeqCst)
    }

    /// The box making way didn't finish its agents' part in time: the server goes on for the next
    /// box only if its turns were left for that one, and is stopped otherwise, never leaving turns
    /// running that no box follows.
    pub async fn make_way(&self) {
        if self.0.turns_left.load(Ordering::SeqCst) && !self.ended() {
            self.hand_over().await;
        } else {
            self.stop().await;
        }
    }

    /// Stopped now, whoever uses it (the box stops, or OpenCode's sign-in changed under it).
    pub async fn stop(&self) {
        if let Some(held) = self.held() {
            Box::pin(held.stop()).await;
        }
        let mut state = self.0.state.lock().await;
        state.epoch += 1;
        self.0.stop_running(&mut state).await;
    }

    /// Read an old conversation with the program owning its database. An existing
    /// server stays in use; if none runs, a standalone export holds the start gate
    /// so a new server cannot open the same data halfway through the export.
    pub(crate) async fn with_export_program<T, F, Fut>(&self, read: F) -> io::Result<Option<T>>
    where
        F: FnOnce(OpenCodeProgram) -> Fut,
        Fut: std::future::Future<Output = io::Result<T>>,
    {
        let mut state = self.0.state.lock().await;
        self.0.adopt(&mut state).await?;
        if let Some(record) = state.running.as_ref().map(|running| running.record.clone()) {
            if record.version.split('.').count() != 3 || record.version.split('.').any(|part| part.parse::<u64>().is_err()) {
                return Err(io::Error::other("The running OpenCode version cannot be read."));
            }
            let name = if cfg!(windows) { "opencode.exe" } else { "opencode" };
            let executable = record.native_executable.clone()
                .unwrap_or_else(|| self.0.root.join("engine").join(&record.version).join(name));
            if !executable.is_file() {
                return Err(io::Error::other("The running OpenCode executable cannot be found."));
            }
            let mut env = if record.native_executable.is_some() {
                kuvo_store::opencode::native_sign_in_environment(&self.0.root,
                    crate::login_path::opencode_environment(self.0.program.env.clone()))?
            } else {
                kuvo_store::opencode::private_environment(&self.0.root, self.0.program.env.clone())?
            };
            if let Some(path) = record.database.as_ref() {
                env.insert("OPENCODE_DB".into(), path.as_os_str().to_owned());
            }
            state.users += 1;
            state.epoch += 1;
            let _used = Use { server: self.clone(), record, held: true };
            drop(state);
            return read(OpenCodeProgram { executable, env }).await.map(Some);
        }
        if self.0.legacy_private {
            let executable = self.0.executable();
            if !executable.is_file() { return Ok(None); }
            return read(OpenCodeProgram { executable, env: self.0.program.env.clone() }).await.map(Some);
        }
        if !self.0.executable().is_file() {
            return Ok(None);
        }
        let (_, staged, env) = self.0.prepare_live(&CancellationToken::new()).await?;
        let result = read(OpenCodeProgram { executable: staged.executable.clone(), env }).await;
        drop(state);
        result.map(Some)
    }

    /// Cleanup needs neither a conversation nor a running OpenCode server.
    pub(super) async fn retire_completed_distribution(&self) -> io::Result<bool> {
        let _state = self.0.state.lock().await;
        let root = self.0.root.clone();
        let computer_program = self.0.executable();
        tokio::task::spawn_blocking(move || {
            super::migration::retire_completed(&root, &computer_program)
        }).await?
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
        if self.native_sign_ins.is_some() || self.legacy_private {
            return self.program.executable.clone();
        }
        crate::program_updates::opencode_definition(&self.root)
            .map(|found| found.executable)
            .unwrap_or_else(|| self.root.join("run/agents/opencode/uninstalled"))
    }

    fn record_file(&self) -> PathBuf {
        self.folder.join("server.json")
    }

    /// The one a box before this one started, taken up where it still runs; its record gone where
    /// it doesn't.
    async fn adopt(self: &Arc<Self>, state: &mut State) -> io::Result<()> {
        if let Some(running) = &state.running {
            if !running.process.confirmed_dead() {
                return Ok(());
            }
            self.forget_exited(state);
        }
        if self.native_sign_ins.is_some() {
            return Ok(());
        }
        // Only absence or a confirmed stale process permits a replacement.
        // A failed read also leaves its per-conversation journals intact.
        let bytes = match fs::read(self.record_file()) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                super::told::forget(&self.folder);
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let record: Record = serde_json::from_slice(&bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let legacy = record.native_executable.is_none();
        let name = if cfg!(windows) { "opencode.exe" } else { "opencode" };
        let expected = if let Some(path) = record.native_executable.as_ref() {
            let root = crate::program_updates::store::program_root(&self.root, "opencode");
            if !path.starts_with(&root) { return Err(io::ErrorKind::InvalidData.into()); }
            path.clone()
        } else {
            if !record.version.split('.').all(|part| part.parse::<u64>().is_ok()) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            self.root.join("engine").join(&record.version).join(name)
        };
        let expected = if self.legacy_private && legacy { self.program.executable.clone() } else { expected };
        let opened = AdoptedProcess::open(
            record.pid, Some(&record.start_identity),
            |exe| exe == expected || same_file(exe, &expected),
            Some(&record.recovery_name()),
        );
        let lease = record.native_executable.as_ref()
            .and_then(|path| crate::program_updates::store::Lease::acquire_for_executable(path));
        match opened {
            Ok(Some(process)) => {
                self.announce(&record);
                let feed = self.clone().follow(record.clone());
                state.running = Some(Running {
                    record,
                    process: Process::Adopted(process),
                    feed: Some(feed),
                    older: legacy && !self.legacy_private,
                    _lease: lease,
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
            _ if record.identity().state() == ProcessState::Stale => {
                retire_ssh(&self.root, &record);
                let _ = fs::remove_file(self.record_file());
                super::told::forget(&self.folder);
            }
            _ => return Err(io::Error::new(io::ErrorKind::WouldBlock, "Could not verify the saved OpenCode process.")),
        }
        Ok(())
    }

    fn has_private_install(&self) -> bool {
        kuvo_store::home::native_opencode(&self.root).is_none()
            && (kuvo_store::home::opencode_executable(&self.root).is_some()
                || kuvo_store::home::opencode_database(&self.root).is_file()
                || self.root.join("data/opencode/auth.json").is_file())
    }

    async fn prepare_live(&self, cancel: &CancellationToken) -> io::Result<(String, crate::program_updates::store::Staged, kuvo_os::platform::Environment)> {
        // Do not make a one-way store cutover in an unconfirmed Kuvo release.
        // The keeper stops a rejected resident before removing its previous
        // selection; an accepted resident can proceed as soon as it is removed.
        if kuvo_store::home::read_native_opencode(&self.root)?.is_none() {
            let previous = self.root.join("run/previous");
            let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
            while previous.try_exists()? {
                if tokio::time::Instant::now() >= deadline {
                    return Err(io::Error::new(io::ErrorKind::WouldBlock,
                        "Kuvo is finishing its update. Try OpenCode again in a moment."));
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }

        // A first sign-in can arrive before the rental's background
        // program check finishes. Join the same install under its lock.
        if kuvo_os::rental::rented(&self.root)
            || (crate::program_updates::opencode_definition(&self.root).is_none() && self.has_private_install())
        {
            let result = crate::program_updates::install_computer_opencode(&self.root, &Default::default(), &Default::default()).await;
            if !result.installed { return Err(io::Error::other(result.message.unwrap_or_else(|| "OpenCode couldn't be installed.".into()))); }
        }
        let computer_program = self.executable();
        let (version, staged) = crate::program_updates::prepare_opencode(&self.root, cancel).await?;
        let private = kuvo_store::opencode::private_environment(&self.root, self.program.env.clone())?;
        let native = kuvo_store::opencode::native_sign_in_environment(&self.root,
            crate::login_path::opencode_environment(self.program.env.clone()))?;
        Box::pin(super::migration::migrate(&self.root, &staged.executable, &private, &native, &computer_program)).await?;
        Ok((version, staged, native))
    }

    fn start(self: &Arc<Self>, agents: Option<Value>, skills: Option<String>, cancel: CancellationToken) -> futures_util::future::BoxFuture<'_, io::Result<Running>> {
        Box::pin(async move {
        if self.native_sign_ins.is_some() {
            self.retire_native_record().await?;
        } else if self.record_file().is_file() {
            return Err(io::Error::other("The previous OpenCode server could not be recovered safely."));
        }
        let live = !self.legacy_private && self.native_sign_ins.is_none();
        let (executable, version, staged, mut env) = if live {
            let (version, staged, native) = self.prepare_live(&cancel).await?;
            (staged.executable.clone(), version, Some(staged), native)
        } else {
            let executable = self.executable();
            let version = executable.parent().and_then(Path::file_name).map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            (executable, version, None, self.program.env.clone())
        };
        if !executable.is_file() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "OpenCode isn't installed on this computer."));
        }
        let root = self.root.clone();
        let agents = if self.native_sign_ins.is_some() {
            None
        } else {
            tokio::task::spawn_blocking(move || {
                let projected = if agents.is_some() || !root.join(kuvo_store::subagents::FILE).is_file() { agents } else {
                    let location = if kuvo_os::mac_box::mac_home(&root) {
                        crate::permissions::ConfigLocation::Desktop
                    } else { crate::permissions::ConfigLocation::Machine };
                    let source = crate::custom_subagents::Source::new(root.clone(), location);
                    crate::custom_subagents::opencode_layer(&source.settings()?, source.opencode_providers().as_ref()).get("agents").cloned()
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
        let password = format!("{PASSWORD}{}", hex::encode(token));
        crate::login_path::apply(&mut env);
        if self.native_sign_ins.is_none() {
            // (For the commands its conversations run. The server itself is started by its path.)
            crate::login_path::for_agent(&mut env);
        }
        // The shared program updater owns versioned downloads; OpenCode must not replace itself.
        env.insert("OPENCODE_DISABLE_AUTOUPDATE".into(), "1".into());
        for key in ["OPENCODE_PASSWORD", "OPENCODE_SERVER_PASSWORD"] {
            env.insert(key.into(), password.clone().into());
        }
        for key in ["OPENCODE_USERNAME", "OPENCODE_SERVER_USERNAME"] {
            env.insert(key.into(), "opencode".into());
        }
        // (No server runs here now: what one left when it was cut short goes with this one's.)
        super::told::forget(&self.folder);
        if !self.without_projects {
            super::own::forget(&self.root);
        }
        let _texts = PendingTexts(self.folder.clone());
        // (No project can know it: it would say where Kuvo's rules end.)
        let mark = mark(&password);
        let rules = if self.native_sign_ins.is_some() { None } else { self.rules().await.unwrap_or_default() };
        let config = if self.native_sign_ins.is_some() {
            // No conversations, Kuvo tools or skills on the sign-in service.
            serde_json::json!({"permission": {"*": "deny"}}).to_string()
        } else {
            super::told::settings(self.config(agents.as_ref(), &env, &mark).await?, &self.folder, &mark)?
        };
        env.insert("OPENCODE_CONFIG_CONTENT".into(), config.into());
        if self.without_projects {
            for name in super::held::WITHOUT_PROJECTS {
                env.insert(name.into(), "1".into());
            }
            super::held::forget(&self.root);
        }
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
                kuvo_store::vault_ssh::set_agent(&mut env, socket);
                Some(PendingSsh { home: self.root.clone(), id, keep: false })
            } else { None }
        };
        let database = if live { Some(kuvo_store::opencode::native_database(&self.root, &env)?) } else { None };
        let mut spawn = Spawn::new(executable.clone(), env);
        spawn.priority = Priority::Background;
        let workspace = self.root.join("workspace");
        fs::create_dir_all(&workspace)?;
        spawn.cwd = Some(workspace);
        spawn.args = loopback_serve_args(port);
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
        let record_name = format!("kuvo-opencode-{}", password.trim_start_matches(PASSWORD));
        let starting = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(io::ErrorKind::Interrupted.into()),
            guard = self.starting.lock() => guard,
        };
        let mut child = spawn.spawn_recoverable(&record_name).map_err(|error| match super::told::too_long(&error) {
            true => io::Error::new(error.kind(), "OpenCode can't start: Kuvo has more settings for it than this computer can pass on. Turn off some MCP servers or subagents in Settings, then try again."),
            false => error,
        })?;
        let identity = child.identity().clone();
        if let Some(ssh) = &ssh {
            let _ = kuvo_store::vault_ssh::register(&self.root, &kuvo_store::vault_ssh::Registration::OpenCode {
                id: ssh.id.clone(), process: Some(identity.clone())
            });
        }

        let record = Record {
            pid: identity.pid,
            port,
            password,
            version,
            start_identity: identity.start_identity,
            agents,
            ssh_registration: ssh.as_ref().map(|ssh| ssh.id.clone()),
            skills,
            rules,
            native_executable: (live || self.native_sign_ins.is_some()).then(|| executable.clone()),
            database,
        };
        // Kept at once: a replacement box either takes up its conversation
        // server or, for sign-ins, retires the interrupted owned process.
        kuvo_store::files::write_atomic(&self.record_file(), &serde_json::to_vec(&record)?)?;
        let stalled = crate::moving::startup_stalled(Some(child.identity().clone()));
        tokio::pin!(stalled);
        let failure = loop {
            let probe = self
                .call(
                    &record,
                    Method::GET,
                    if self.native_sign_ins.is_some() { "api/integration" } else { "api/session?limit=1" },
                    None,
                    None,
                    // A slow response after the listener opens is still this
                    // same startup. The watchdog below covers the entire read.
                    crate::turn_runtime::TURN_START,
                );
            let answer = tokio::select! {
                () = cancel.cancelled() => break Some(io::ErrorKind::Interrupted.into()),
                () = &mut stalled => break Some(io::Error::new(io::ErrorKind::TimedOut, "OpenCode timed out waiting for its server to answer")),
                answer = probe => answer,
            };
            if answer.is_ok_and(|answer| self.native_sign_ins.is_none()
                || answer.get("data").and_then(Value::as_array).is_some_and(|providers| !providers.is_empty()))
            {
                break None;
            }
            if child.has_exited().unwrap_or(true) {
                break Some(io::Error::other("OpenCode didn’t start. Check OpenCode in Settings › Updates and finish any update before trying again."));
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        };
        if let Some(error) = failure {
            let _ = tokio::task::spawn_blocking(move || child.stop(Duration::ZERO, |_| {})).await;
            let _ = fs::remove_file(self.record_file());
            return Err(error);
        }
        drop(starting);
        if self.native_sign_ins.is_none() {
            self.withhold(&record).await;
        }
        if let Some(ssh) = &mut ssh { ssh.keep = true; }
        self.announce(&record);
        // Only conversation servers need the session feed. The sign-in service
        // reads provider state afresh and must not subscribe to terminal history.
        let feed = self.native_sign_ins.is_none().then(|| self.clone().follow(record.clone()));
        let lease = staged.as_ref().and_then(|program| crate::program_updates::store::Lease::acquire_for_executable(&program.executable));
        Ok(Running {
            record,
            process: Process::Spawned(child),
            feed,
            older: false,
            _lease: lease,
        })
        })
    }

    /// A native sign-in process may have survived an abrupt resident exit.
    /// Recover only the identity in our separate private record, never a
    /// terminal server or a PID guessed from a port. Refuse uncertain cleanup.
    async fn retire_native_record(&self) -> io::Result<()> {
        retire_auxiliary_record(
            &self.root,
            &self.record_file(),
            self.legacy_private.then_some(self.program.executable.as_path()),
        ).await
    }

    /// Waits until the server has taken Kuvo's own settings out of its environment (`withheld`).
    /// One that can't still works, as conversations count for more: it's said in the log.
    async fn withhold(&self, record: &Record) {
        let deadline = tokio::time::Instant::now() + WITHHOLD;
        let why = loop {
            // (For its own folder, where it also reads its models: that loads the plugins.)
            let listed = self.call(record, Method::GET, "api/plugin", None, None, Duration::from_secs(3)).await;
            if let Err(failure) = &listed && matches!(failure.status, Some(404 | 405)) {
                break "it has no list of plugins".into();
            }
            match listed.ok().as_ref().and_then(super::withheld::ran) {
                Some(Ok(())) => return,
                Some(Err(why)) => break why,
                None if tokio::time::Instant::now() >= deadline => break "it didn't load in time".into(),
                None => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        };
        eprintln!("OpenCode's programs can see Kuvo's settings for its server, and a project's settings can allow what Kuvo asks about: {why}");
    }

    /// What tells the rules, and Blocks, it's told now from those it was started with.
    async fn rules(&self) -> io::Result<Option<String>> {
        let settings = kuvo_store::settings::value_async(&self.root, kuvo_os::mac_box::mac_home(&self.root)).await?;
        Ok(super::told::fingerprint([&settings["permissions"], &settings["policies"]]))
    }

    /// Its settings for the box's conversations: it asks before the tools Ask First is about (the
    /// box answers by the conversation's rules), and Kuvo's tools are one of its MCP servers.
    async fn config(&self, agents: Option<&Value>, env: &kuvo_os::platform::Environment, mark: &str) -> io::Result<Value> {
        let mut config = if self.legacy_private { serde_json::json!({}) } else { kuvo_store::settings::opencode_overlay(&self.root, env)? };
        if !config["permission"].is_object() {
            config["permission"] = serde_json::json!({});
        }
        for (name, ask) in super::ASKS {
            config["permission"][name] = Value::String(ask.into());
        }
        // COMPAT(2027-03-11): Older installations may keep Kuvo's skill store beside the current
        // home. OpenCode's XDG_CONFIG_HOME is contained in this home, so name
        // that configured store as an additional native location.
        // Goes when supported upgrades, restores and rollbacks no longer need the old records.
        let skills = kuvo_store::skills::store(&self.root);
        if (!self.legacy_private || skills != self.root.join("config/opencode/skills"))
            && kuvo_store::skills::plain_store_root(&self.root, &skills)
            && let Ok(settings) = kuvo_store::settings::value_async(
                &self.root, kuvo_os::mac_box::mac_home(&self.root)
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
        // A folder it has open costs memory and a process for each tool server, Kuvo's own too. It
        // keeps one where anything runs, waits or asks, and opens one again with its next message.
        if !config["experimental"].is_object() {
            config["experimental"] = serde_json::json!({});
        }
        if config["experimental"]["location_idle_timeout"].is_null() {
            config["experimental"]["location_idle_timeout"] = Value::String(folder_idle());
        }
        match super::withheld::plugin(&self.root, &mut config, mark, !self.without_projects) {
            Ok(plugin) => config["plugins"] = serde_json::json!([plugin]),
            Err(error) => eprintln!("Kuvo's plugin for OpenCode couldn't be written: {error}"),
        }
        if self.without_projects {
            // (Without it, conversations there only lack their projects' skills, commands and agents.)
            match (super::held::plugin(&self.root), config["plugins"].as_array_mut()) {
                (Ok(plugin), Some(plugins)) => plugins.push(plugin),
                (Ok(plugin), None) => config["plugins"] = serde_json::json!([plugin]),
                (Err(error), _) => eprintln!("Kuvo's plugin for held projects in OpenCode couldn't be written: {error}"),
            }
        }
        let relay = self
            .relay
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let (tools, signing) = match relay {
            Some(relay) => (engine_forwarder(&relay).await, relay.engine_servers(&self.root).await.unwrap_or_default()),
            None => (None, Vec::new()),
        };
        if let (Some((env, timeout)), Ok(program)) = (tools, std::env::current_exe()) {
            let timeout = timeout.as_millis();
            // (Its settings keep MCP servers under `mcp.servers`, as `opencode mcp add` writes them.)
            config["mcp"]["servers"][crate::tool_relay::TOOL_SERVER_NAME] = serde_json::json!({
                "type": "local", "command": [program, "mcp"], "codemode": false,
                "environment": env.into_iter().collect::<std::collections::BTreeMap<_, _>>(),
                "timeout": {"execution": timeout},
            });
        }
        // The servers the box signs in to, through the relay with the box's sign-ins: OpenCode
        // doesn't sign in to them itself.
        for server in signing {
            let program = server.program;
            config["mcp"]["servers"][&server.name] = serde_json::json!({
                "type": "local", "command": ([vec![program.command.to_string_lossy().into_owned()], program.args].concat()),
                "environment": program.env, "timeout": {"execution": program.timeout.as_millis()},
            });
        }
        Ok(config)
    }

    /// COMPAT(2027-03-11): Released clients can still send a raw OpenCode turn through the compatibility
    /// routes. No Rust thread holds those turns, and an event watcher is not a user.
    /// Ask OpenCode itself only at a stop boundary, never on a periodic list read.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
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
        running.older || running.record.native_executable.as_ref().is_some_and(|path|
            crate::program_updates::store::is_outdated_executable(&self.root, "opencode", path))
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
        retire_ssh(&self.root, &running.record);
        if let Some(feed) = &running.feed { feed.abort(); }
        let stopped = tokio::task::spawn_blocking(move || running.process.stop()).await;
        let stopped = matches!(stopped, Ok(Ok(())));
        if stopped {
            let _ = kuvo_store::files::remove_file_synced(&self.record_file());
            super::told::forget(&self.folder);
        }
        if stopped {
            crate::program_updates::store::sweep_program(&crate::program_updates::store::program_root(&self.root, "opencode"));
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
                .unwrap_or_else(|| format!("{UNSAID} {status}."));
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
        super::told::forget(&self.folder);
        if let Some(running) = state.running.take() {
            retire_ssh(&self.root, &running.record);
            if let Some(feed) = &running.feed { feed.abort(); }
        }
        let _ = self.events.send(Arc::new(Event::own(Kind::Exited)));
    }

    /// Its events, read for as long as it runs, again after a drop.
    fn follow(self: Arc<Self>, record: Record) -> Feed {
        let (connected, ready) = watch::channel(false);
        let task = tokio::spawn(async move {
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
                    connected.send_replace(true);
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
                connected.send_replace(false);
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
        .abort_handle();
        Feed { task, ready }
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

/// Both the conversation service and the disposable compatibility check
/// must launch their own standalone server, never the terminal's service.
pub(crate) fn loopback_serve_args(port: u16) -> Vec<OsString> {
    ["serve", "--port", &port.to_string(), "--hostname", "127.0.0.1"]
        .map(OsString::from).into()
}

/// The caller holds this auxiliary service's lock. Never infer ownership
/// from a port, a process name, or a PID without its original start identity.
pub(crate) async fn retire_auxiliary_record(
    root: &Path,
    file: &Path,
    legacy_executable: Option<&Path>,
) -> io::Result<()> {
    let bytes = match fs::read(file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let record: Record = serde_json::from_slice(&bytes)?;
    if record.identity().state() != ProcessState::Stale {
        let unverified = || io::Error::other("The previous OpenCode service couldn't be verified.");
        let executable = record.native_executable.as_ref().filter(|path| {
            path.starts_with(crate::program_updates::store::program_root(root, "opencode"))
                || path.starts_with(root.join("engine"))
                || legacy_executable.is_some_and(|expected| *path == expected)
        }).ok_or_else(unverified)?;
        let process = AdoptedProcess::open(
            record.pid, Some(&record.start_identity),
            |actual| actual == executable || same_file(actual, executable),
            Some(&record.recovery_name()),
        )?;
        if let Some(mut process) = process {
            tokio::task::spawn_blocking(move || process.stop(Duration::from_secs(5))).await??;
        } else if record.identity().state() != ProcessState::Stale {
            return Err(unverified());
        }
    }
    kuvo_store::files::remove_file_synced(file)?;
    if let Some(folder) = file.parent() {
        super::told::forget(folder);
    }
    Ok(())
}

fn same_file(found: &Path, expected: &Path) -> bool {
    match (fs::canonicalize(found), fs::canonicalize(expected)) {
        (Ok(found), Ok(expected)) => found == expected,
        _ => false,
    }
}

/// The process of one running shell, as the shared server running it says (`api/shell/{id}`,
/// asked in the conversation's folder, where its server keeps the shell), and when it started.
/// None while its server isn't running, doesn't say, or the shell has ended.
pub async fn shell_process(home: &Path, directory: &Path, session: &str, shell: &str) -> Option<(u32, Option<u64>)> {
    // (Asked where the folder is open: the shared one would open a held project for it.)
    let kuvo = kuvo_store::home::Home::new(home.to_owned()).ok()?;
    let held = crate::project_starts::view_now(&kuvo, directory, Some(session)).await.ok()?.holds(crate::accounts::AgentKind::OpenCode);
    let folders = if held { &FOLDERS[1..] } else { &FOLDERS[..] };
    for folder in folders {
        if let Some(record) = record_in(home, folder)
            && let Some(found) = shell_process_on(&record, directory, shell).await
        {
            return Some(found);
        }
    }
    None
}

const FOLDERS: [&str; 2] = ["run/agents/opencode", super::held::FOLDER];

fn record_in(home: &Path, folder: &str) -> Option<Record> {
    serde_json::from_slice(&fs::read(home.join(folder).join("server.json")).ok()?).ok()
}

/// The servers conversations run on, as they were last started: the shared one, and the one for
/// held projects.
pub fn records(home: &Path) -> impl Iterator<Item = Record> {
    FOLDERS.iter().filter_map(move |folder| record_in(home, folder))
}

async fn shell_process_on(record: &Record, directory: &Path, shell: &str) -> Option<(u32, Option<u64>)> {
    // (One client for every ask: each check of a running command may ask. It keeps no idle
    // connection, which would belong to the runtime that opened it.)
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .no_proxy()
            .pool_max_idle_per_host(0)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_default()
    });
    let response = client
        .get(record.url(&format!("api/shell/{}", encode(shell))))
        .basic_auth("opencode", Some(&record.password))
        .header("x-opencode-directory", encode(&directory.to_string_lossy()))
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let answer: Value = response.json().await.ok()?;
    shell_process_of(&answer["data"])
}

/// A running shell's process and start, from its server's account of it.
pub(super) fn shell_process_of(info: &Value) -> Option<(u32, Option<u64>)> {
    if info["status"].as_str() != Some("running") {
        return None;
    }
    let pid = info["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok()).filter(|pid| *pid > 0)?;
    Some((pid, info["time"]["started"].as_u64()))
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

    /// A shell's process is asked of its server in the conversation's folder (where the server
    /// keeps the shell), and only a running shell's is taken.
    #[tokio::test]
    async fn a_shells_process_is_asked_in_its_conversations_folder() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let home = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let folder = home.path().join("run/agents/opencode");
        fs::create_dir_all(&folder).unwrap();
        let record = serde_json::json!({
            "pid": 1, "port": port, "password": "pw", "version": "test", "startIdentity": "1:1"
        });
        fs::write(folder.join("server.json"), record.to_string()).unwrap();
        let answers = tokio::spawn(async move {
            let mut asked = Vec::new();
            for status in ["running", "exited"] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = vec![0; 8192];
                let read = stream.read(&mut request).await.unwrap();
                asked.push(String::from_utf8_lossy(&request[..read]).to_lowercase());
                let body = serde_json::json!({"data": {
                    "id": "sh_1", "status": status, "pid": 4242, "time": {"started": 1_700_000_000_123u64}
                }})
                .to_string();
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(reply.as_bytes()).await.unwrap();
            }
            asked
        });
        use crate::{background::Background, foreground::Foreground, session::{ToolState, TurnEvent}};
        let background = Background::default();
        let mut foreground = Foreground::new(
            "ses_shell", "/work/my app", background.clone(),
            Arc::new(|| Box::pin(async {})), home.path().to_owned(),
        );
        foreground.heard(&TurnEvent::Tool {
            id: "call".into(),
            name: "shell".into(),
            state: ToolState::Running { input: serde_json::json!({"command":"make"}) },
            metadata: serde_json::Map::from_iter([("shellID".into(), Value::from("sh_1"))]),
        });
        let id = &background.commands()[0].id;
        let found = background.process(id).await.unwrap();
        assert_eq!((found.pid, found.started), (Some(4242), Some(1_700_000_000_123)));
        assert_eq!(background.process(id).await.unwrap().pid, None);
        let asked = answers.await.unwrap();
        assert!(asked[0].starts_with("get /api/shell/sh_1 "), "{}", asked[0]);
        assert!(
            asked[0].contains(&format!("x-opencode-directory: {}", encode("/work/my app")).to_lowercase()),
            "{}",
            asked[0]
        );
    }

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
