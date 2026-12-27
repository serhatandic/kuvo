//! The tools relay: Kuvo's tools and the computer's MCP servers for every agent, over MCP's HTTP on a
//! socket only this account can reach (`door`), each conversation by a key of its own. An agent
//! starts `kuvo-box mcp` for each, which forwards to it. Kuvo's tools are the box's own, or a program
//! run here, outside the agent's sandbox, one per conversation. Each call is its conversation's,
//! whatever it says: a command in the sandbox could name another's.
//!
//! The keys are kept in the box's own folder, so an agent that outlives its resident (held through an
//! update) reaches its tools with the same key. The next resident keeps the keys of
//! conversations that still have live holders, and prunes only with a complete inventory.

mod door;
mod integration_recovery;
mod integrations;
mod places;
mod port;
mod results;
mod servers;
mod settings_servers;
pub mod sign_ins;
mod wiring;

pub use places::ToolPlaces;
pub use wiring::{Wired, Wiring, args_text, env_text};
pub(crate) use places::TOOL_SERVER_NAME;
pub use servers::{answers_saying, ComputerServer, ComputerServers, Launch, RelayedServer, ServerHost, ServerKind, ServerProgram};
pub use settings_servers::{EngineApi, SettingsServers, refers};
pub(crate) use integrations::permission_action as integration_action;

use futures_util::{StreamExt, future::join_all};
use http::{HeaderValue, Method, Request, Response, StatusCode, header, request::Parts};
use http_body_util::{BodyExt, Full, Limited, StreamBody, combinators::BoxBody};
use hyper::{
    body::{Bytes, Frame, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use kuvo_os::{
    platform::{Environment, Executable, which},
    process::{ChildGroup, Spawn, Stdio},
};
use kuvo_store::files;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    convert::Infallible,
    ffi::OsString,
    future::Future,
    io::{self, BufRead, Write},
    path::PathBuf,
    pin::Pin,
    sync::{
        Arc, Mutex, MutexGuard, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpListener,
    sync::{OnceCell, mpsc, oneshot, watch},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

/// Kuvo's tools for a conversation: a program run here, outside the
/// sandbox, one per conversation, which all of its agent's connections
/// share. `key` names how it's set up: a change starts it again.
#[derive(Clone, Debug)]
pub struct Tools {
    pub key: String,
    pub command: PathBuf,
    pub args: Vec<OsString>,
    pub env: Environment,
    /// How long a call may take.
    pub timeout: Duration,
}

/// Says where each conversation's tools are now.
pub trait ToolSource: Send + Sync + 'static {
    fn tools(&self, session: &str) -> Option<Tools>;
}

/// An in-process tool server. Only the relay establishes the conversation
/// identity; the server receives an already attributed request.
pub trait NativeTools: Send + Sync + 'static {
    /// Whether `session` is offered the tools only a bot is (`own_tools::BOT_ONLY`): what an
    /// agent whose one connection serves every conversation narrows each conversation's list by.
    fn offers_bot_tools<'a>(&'a self, _session: &'a str) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async { true })
    }
    /// What the tools a bot's conversation (`bot`), or another, is offered are for: the part of
    /// the server's instructions a connection shared by both kinds leaves out.
    fn routes(&self, _bot: bool) -> String { String::new() }
    fn request<'a>(
        &'a self,
        session: Option<&'a str>,
        session_bound: bool,
        message: Value,
        cancel: CancellationToken,
        progress: Option<mpsc::UnboundedSender<Value>>,
    ) -> Pin<Box<dyn Future<Output = Value> + Send + 'a>>;
}

const NATIVE_KEY: &str = "native";
const NATIVE_TIMEOUT: Duration = Duration::from_secs(960);
/// How long a request to Kuvo's own tools waits for the box to finish starting before it's told
/// to come again (`503`: the forwarder asks again, as it does while the relay restarts).
const STARTING_WAIT: Duration = Duration::from_secs(45);
/// How long one that only discovers the tools waits instead: a very large home takes minutes to
/// start, and an agent told to come again may count its tools as failed. Still an end, for a box
/// that never starts, and within what a forwarder gives one request (`NATIVE_TIMEOUT` and
/// `FORWARDER_WAITS`), so those of earlier releases get their list too. A call keeps the short
/// wait: it isn't run minutes after the agent asked, when it may have given up on it.
const DISCOVERY_WAIT: Duration = Duration::from_secs(10 * 60);
const ENGINE_SESSION: &str = "@engine";

/// What reaches a conversation's tools through the relay: an agent's thread,
/// say. The key stays while any holds it.
pub type Holder = u64;

/// A process taken up before its conversation is opened (Claude Code and Grok Build).
/// Its thread inherits the holder. Only an explicit stop releases it: handing the
/// process on to another resident must leave its tools alone.
pub(crate) struct HeldTools {
    relay: ToolRelay,
    session: String,
    pub holder: Holder,
}

impl HeldTools {
    pub fn stop(self) {
        self.relay.drop_relayed(&self.session, self.holder);
    }
}

/// A conversation's key to Kuvo's tools, as the `Authorization` header.
#[derive(Clone, Debug, PartialEq)]
pub struct RelayedTools {
    pub authorization: String,
    pub timeout: Duration,
}

/// Kuvo's tools as one conversation of the engine is offered them: its one connection lists
/// them all, without what they're for, for every conversation.
#[derive(Clone, Debug, PartialEq)]
pub struct EngineOffer {
    /// The engine's names of those it isn't offered (`kuvo_set_job`): the bot-only ones, unless
    /// it's a bot's.
    pub withheld: Vec<String>,
    /// What those it is offered are for, as instructions' lines.
    pub routes: String,
}

/// Kuvo's tools as an agent is given them: a program it starts. `key` names how they're set up: a
/// change starts them again.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentTools {
    pub key: String,
    pub command: PathBuf,
    pub args: Vec<OsString>,
    pub env: Environment,
    pub timeout: Duration,
}

/// An agent's environment with the relay's loopback addresses kept off any
/// proxy it's given: where a proxy is set, `NO_PROXY` and `no_proxy` name
/// them too, beside what they named already.
pub fn unproxied_loopback(env: &mut Environment) {
    const LOOPBACK: [&str; 3] = ["localhost", "127.0.0.1", "::1"];
    let proxied = env.iter().any(|(name, value)| {
        let name = name.to_string_lossy().to_ascii_lowercase();
        matches!(name.as_str(), "http_proxy" | "https_proxy" | "all_proxy") && !value.is_empty()
    });
    if !proxied {
        return;
    }
    // (Windows names are one whatever their case: one of them there.)
    let keys: &[&str] = if cfg!(windows) { &["NO_PROXY"] } else { &["NO_PROXY", "no_proxy"] };
    for &key in keys {
        let same = |name: &std::ffi::OsString| match cfg!(windows) {
            true => name.to_string_lossy().eq_ignore_ascii_case(key),
            false => name.to_str() == Some(key),
        };
        let found = env
            .iter()
            .find(|(name, _)| same(name))
            .map(|(_, value)| value.to_string_lossy().into_owned())
            .unwrap_or_default();
        env.retain(|name, _| !same(name));
        let mut hosts: Vec<String> = found
            .split(',')
            .map(str::trim)
            .filter(|host| !host.is_empty())
            .map(str::to_owned)
            .collect();
        for host in LOOPBACK {
            if !hosts.iter().any(|kept| kept == host) {
                hosts.push(host.to_owned());
            }
        }
        env.insert(key.into(), hosts.join(",").into());
    }
}

/// How long the forwarder waits for a relay that's restarting, on top of a call's time.
const FORWARDER_WAITS: Duration = Duration::from_secs(80);

/// How long a server has to start for an agent that gives up its whole
/// session over one (ACP's), a command's longer as it may fetch its package
/// the first time; how long an agent's next message waits to hear whether
/// one that wasn't there answers now (the check goes on without it); how
/// often one that isn't there is checked, first a few minutes on, then
/// twice as long each time, up to the most; how soon an integration that
/// couldn't list its tools is asked again (then twice as long each time, up to
/// the same most); and how long a command's server no connection uses runs.
#[derive(Clone, Copy, Debug)]
pub struct RelayTiming {
    pub starts: Duration,
    pub command_starts: Duration,
    pub check: Duration,
    pub check_every: Duration,
    pub check_at_most: Duration,
    pub list_again: Duration,
    pub idle: Duration,
    /// How long something else may have the old port before its keys are given up.
    pub port_taken: Duration,
}

impl Default for RelayTiming {
    fn default() -> Self {
        Self {
            starts: Duration::from_secs(15),
            command_starts: Duration::from_secs(25),
            check: Duration::from_secs(1),
            check_every: Duration::from_secs(3 * 60),
            check_at_most: Duration::from_secs(30 * 60),
            list_again: Duration::from_secs(5),
            idle: Duration::from_secs(60 * 60),
            port_taken: Duration::from_secs(8),
        }
    }
}

#[derive(Clone)]
pub struct ToolRelay(Arc<Inner>);

struct Inner {
    next_holder: AtomicU64,
    record: PathBuf,
    /// Where the programs agents start (`kuvo-box mcp`) reach it: beside its record.
    door: door::Door,
    source: Arc<dyn ToolSource>,
    state: Mutex<State>,
    listening: OnceCell<()>,
    stop: CancellationToken,
    idle_changed: Arc<tokio::sync::Notify>,
    tools_changed: watch::Sender<ToolChanges>,
    /// Whether the box can say which tools each conversation has: not from `starting` until
    /// `started`, while its routes, bots and integrations are still being read.
    started: watch::Sender<bool>,
    client: reqwest::Client,
    host: Arc<dyn ServerHost>,
}

impl Drop for Inner {
    fn drop(&mut self) { self.stop.cancel(); }
}

/// When each conversation's tools last changed, counted: for every one (`all`), or only some.
#[derive(Default)]
struct ToolChanges {
    latest: u64,
    all: u64,
    sessions: HashMap<String, u64>,
}

impl ToolChanges {
    fn tell_all(&mut self) {
        self.latest += 1;
        self.all = self.latest;
        self.sessions.clear();
    }

    fn tell(&mut self, sessions: impl Iterator<Item = String>) {
        self.latest += 1;
        let latest = self.latest;
        self.sessions.extend(sessions.map(|session| (session, latest)));
    }

    fn at(&self, session: &str) -> u64 {
        self.sessions.get(session).copied().unwrap_or(self.all)
    }
}

#[derive(Default)]
struct State {
    keys: HashMap<String, String>,
    keys_unsaved: bool,
    sessions: HashMap<String, String>,
    port: Option<port::OldPort>,
    /// How often each conversation's agent has asked for something.
    asked: HashMap<String, u64>,
    holders: HashMap<String, HashSet<Holder>>,
    programs: HashMap<String, Arc<Program>>,
    servers: servers::Servers,
    timing: RelayTiming,
    /// The box's program, whose `mcp` forwards an agent's tools to the
    /// relay and waits for it through an update.
    forwarder: Option<PathBuf>,
    native: Option<Arc<dyn NativeTools>>,
    native_calls: HashMap<(String, String, String), CancellationToken>,
    /// Where each conversation's agent is asked about a step before it's taken (`weigh`).
    weighs: HashMap<String, (mpsc::Sender<Weigh>, crate::codex::Answering)>,
    integrations: integrations::IntegrationSessions,
}

#[derive(Default, Deserialize, PartialEq, Serialize)]
struct Record {
    /// The old port and the keys given with it, while an agent of a release that told it (up to
    /// beta 104) runs: as such a release reads and writes them, so going back to it leaves those
    /// agents their tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    keys: BTreeMap<String, String>,
    /// When it was told of the last time. None beside a port: such a release wrote this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    told_until: Option<u64>,
    /// The keys given for the socket.
    #[serde(default)]
    socket: BTreeMap<String, String>,
}

impl State {
    fn record(&self) -> Record {
        Record {
            port: self.port.as_ref().map(|port| port.number),
            keys: self.port.iter().flat_map(|port| &port.keys).map(|(key, session)| (session.clone(), key.clone())).collect(),
            told_until: self.port.as_ref().map(|port| port.until),
            socket: self.keys.clone().into_iter().collect(),
        }
    }

    /// Whose `key` is. By the old port (`port`) only a key told with it is anyone's.
    fn session_of(&self, key: &str, port: bool) -> Option<String> {
        let told = || self.port.as_ref().and_then(|port| port.keys.get(key));
        if port { told() } else { self.sessions.get(key).or_else(told) }.cloned()
    }
}

/// What a box on trial holds for the agents at work, without answering yet (`ToolRelay::reserve`).
#[derive(Default)]
pub struct Reserved {
    port: Option<TcpListener>,
    socket: Option<kuvo_os::ipc::Listener>,
}

/// A step an agent's program asks about before it's taken (`own_tools::WEIGH`): what it gave, and
/// where it's told no (why) or nothing. Dropped by a box that's going: the next one is asked.
pub(crate) struct Weigh {
    pub params: Value,
    pub answer: oneshot::Sender<Option<String>>,
}

/// How long a step waits for its conversation, which a box that just started takes up.
const WEIGH_WAIT: Duration = Duration::from_secs(60);

const TOOLS: &str = "Kuvo's tools";
const BODY_LIMIT: usize = 32 << 20;

type Body = BoxBody<Bytes, io::Error>;

impl ToolRelay {
    /// A relay keeping its keys in `record`, with its socket beside it. It listens once something
    /// first holds a key.
    pub fn new(record: PathBuf, source: Arc<dyn ToolSource>) -> io::Result<Self> {
        Self::with_host(record, source, Arc::new(servers::NoHost))
    }

    /// A relay for Kuvo's tools and the computer's servers, which
    /// `host` reads, renews and runs.
    pub fn with_host(
        record: PathBuf,
        source: Arc<dyn ToolSource>,
        host: Arc<dyn ServerHost>,
    ) -> io::Result<Self> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                // Only where the server itself moved it on its own site: a
                // sign-in page elsewhere isn't its answer, and its keys
                // aren't for another site.
                let same_site = attempt.previous().last().is_some_and(|before| {
                    let next = attempt.url();
                    before.host_str() == next.host_str()
                        && (before.scheme() == next.scheme() && before.port() == next.port()
                            || before.scheme() == "http" && next.scheme() == "https")
                });
                let moved = matches!(attempt.status().as_u16(), 307 | 308);
                if moved && same_site && attempt.previous().len() <= 3 {
                    attempt.follow()
                } else {
                    attempt.stop()
                }
            }))
            .build()
            .map_err(io::Error::other)?;
        Ok(Self(Arc::new(Inner {
            next_holder: AtomicU64::new(1),
            door: door::Door::beside(&record),
            record,
            source,
            state: Mutex::new(State::default()),
            listening: OnceCell::new(),
            stop: CancellationToken::new(),
            idle_changed: Arc::default(),
            tools_changed: watch::channel(ToolChanges::default()).0,
            started: watch::channel(true).0,
            client,
            host,
        })))
    }

    /// The box is starting: until `started`, Kuvo's own tools aren't listed, called or offered.
    /// An agent kept through an update asks as soon as the relay listens again, and an answer
    /// read before the box knows its routes, bots and integrations would be taken for its list:
    /// its request waits instead.
    pub fn starting(&self) {
        self.0.started.send_replace(false);
    }

    /// The box has started: what waited is answered, and each conversation's list is read anew.
    pub fn started(&self) {
        self.0.started.send_replace(true);
    }

    /// Wait until the box has started, at most `wait`: whether it has.
    async fn until_started(&self, wait: Duration) -> bool {
        let mut started = self.0.started.subscribe();
        let stop = self.0.stop.clone();
        tokio::select! {
            started = tokio::time::timeout(wait, started.wait_for(|started| *started)) => matches!(started, Ok(Ok(_))),
            () = stop.cancelled() => false,
        }
    }

    /// Allocate an identity for an adapter thread. All adapters sharing this relay use
    /// one sequence; zero is reserved for the resident's engine.
    pub fn allocate_holder(&self) -> Holder {
        self.0.next_holder.fetch_add(1, Ordering::Relaxed)
    }

    /// The process already has its configuration. Reattach the resident-local
    /// owner without issuing a key or bringing back one the inventory retired.
    pub(crate) fn resume(&self, session: &str, holder: Holder) {
        let mut state = self.state();
        // With a custom tool program the relay can load its record after adoption.
        if self.0.listening.get().is_none() || state.keys.contains_key(session)
            || state.port.as_ref().is_some_and(|port| port.keys.values().any(|id| id == session))
        {
            state.holders.entry(session.to_owned()).or_default().insert(holder);
        }
    }

    /// A shared server takes up its turns before the resident knows which
    /// conversations still exist. Move its temporary claim to the thread,
    /// without a gap in which another holder could retire the key.
    pub(crate) fn thread_holder(&self, session: &str, pending: Holder) -> Holder {
        let holder = self.allocate_holder();
        if let Some(held) = self.state().holders.get_mut(session)
            && held.remove(&pending)
        {
            held.insert(holder);
        }
        holder
    }

    pub(crate) fn resume_held(&self, session: &str) -> HeldTools {
        let holder = self.allocate_holder();
        self.resume(session, holder);
        HeldTools { relay: self.clone(), session: session.to_owned(), holder }
    }

    pub fn set_timing(&self, timing: RelayTiming) {
        self.state().timing = timing;
        self.0.idle_changed.notify_one();
    }

    /// Where the box keeps agents through its updates (a computer's):
    /// `program mcp` forwards to the relay.
    pub fn set_forwarder(&self, program: Option<PathBuf>) {
        self.state().forwarder = program;
    }

    pub fn set_native(&self, native: Arc<dyn NativeTools>) {
        self.state().native = Some(native);
    }

    /// Watch the resident's private projection of connected integrations.
    /// The projection changes atomically, including when a sign-in is refused.
    pub fn watch_tool_catalog(&self, path: PathBuf) {
        let relay = Arc::downgrade(&self.0);
        let stop = self.0.stop.clone();
        let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
        files.set_files(vec![path.clone()]);
        let mut previous = std::fs::read(&path).ok();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = stop.cancelled() => return,
                    () = files.changed() => {}
                }
                let current = tokio::fs::read(&path).await.ok();
                if current != previous {
                    previous = current;
                    let Some(inner) = relay.upgrade() else { return };
                    let relay = ToolRelay(inner);
                    let catalog = previous.as_ref().and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok()).unwrap_or_default();
                    relay.state().integrations.retain_current(&catalog);
                    relay.0.tools_changed.send_modify(ToolChanges::tell_all);
                }
            }
        });
    }

    /// Notify MCP connections that the available tool list has changed.
    pub fn tools_changed(&self) {
        self.state().integrations.clear();
        self.0.tools_changed.send_modify(ToolChanges::tell_all);
    }

    fn tool_events(&self, session: String) -> Response<Body> {
        let receiver = self.0.tools_changed.subscribe();
        let stop = self.0.stop.clone();
        let started = self.0.started.subscribe();
        // Include a first notification to cover changes between initialize/list and
        // connecting to the event stream, including a resident update: once the box has
        // started, so the list read then is the conversation's own.
        let stream = futures_util::stream::unfold(
            (receiver, started, stop, session, None),
            |(mut receiver, mut started, stop, session, seen)| async move {
                let seen = if let Some(seen) = seen {
                    tokio::select! {
                        () = stop.cancelled() => return None,
                        changed = receiver.wait_for(|changes| changes.at(&session) > seen) => changed.ok()?.at(&session),
                    }
                } else {
                    tokio::select! {
                        () = stop.cancelled() => return None,
                        ready = started.wait_for(|started| *started) => if ready.is_err() { return None },
                    }
                    // (This first notification covers what changed while it waited.)
                    receiver.borrow_and_update().at(&session)
                };
                let data = Bytes::from_static(
                    b"data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n\n",
                );
                Some((Ok::<_, io::Error>(Frame::data(data)), (receiver, started, stop, session, Some(seen))))
            },
        );
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .header(header::CACHE_CONTROL, "no-store")
            .body(BoxBody::new(StreamBody::new(stream)))
            .expect("valid MCP event stream")
    }

    fn native(&self) -> Option<Arc<dyn NativeTools>> {
        self.state().native.clone()
    }

    fn available(&self, session: &str) -> Option<(String, Duration)> {
        if self.native().is_some() {
            Some((NATIVE_KEY.into(), NATIVE_TIMEOUT))
        } else {
            self.0
                .source
                .tools(session)
                .map(|tools| (tools.key, tools.timeout))
        }
    }

    /// The engine is an internal process serving many conversations. Other
    /// keys are never allowed to name a different conversation in metadata.
    pub async fn engine_tools(&self) -> io::Result<Option<RelayedTools>> {
        if self.native().is_none() {
            return Ok(None);
        }
        self.relayed_tools(ENGINE_SESSION, 0).await
    }

    /// Kuvo's tools as `session` is offered them, which the engine's one connection lists for
    /// every conversation. None where the engine isn't given Kuvo's tools.
    pub async fn engine_offer(&self, session: &str) -> Option<EngineOffer> {
        let native = self.native()?;
        // (Until the box knows its bots, none is taken for one.)
        let bot = self.until_started(STARTING_WAIT).await && native.offers_bot_tools(session).await;
        let withheld = match bot {
            true => Vec::new(),
            false => kuvo_store::own_tools::BOT_ONLY.iter().map(|tool| kuvo_store::own_tools::named(tool)).collect(),
        };
        Some(EngineOffer { withheld, routes: native.routes(bot) })
    }

    /// Kuvo's tools as `session`'s agent is given them, held by
    /// `holder`: by the forwarder, or, where they're a program of their own and the agent isn't in
    /// the sandbox (`fenced`), as they are. None until the box knows where they are.
    pub async fn agent_tools(
        &self,
        session: &str,
        holder: Holder,
        fenced: bool,
    ) -> io::Result<Option<AgentTools>> {
        let Some((key, _)) = self.available(session) else {
            return Ok(None);
        };
        if !fenced && self.native().is_none() {
            return Ok(self.0.source.tools(session)
                .map(|Tools { key, command, args, env, timeout }| AgentTools { key, command, args, env, timeout }));
        }
        let Some(command) = self.state().forwarder.clone() else { return Ok(None) };
        let Some(relayed) = self.relayed_tools(session, holder).await? else {
            return Ok(None);
        };
        let env = self.forwarder_env(&relayed.authorization, relayed.timeout)?;
        // (Told apart, so an agent whose tools couldn't be reached is given them again once they can.)
        let reached = if env.iter().any(|(name, _)| *name == crate::tool_forwarder::PROBLEM) { "unreached" } else { "forward" };
        Ok(Some(AgentTools {
            key: format!("{reached}:{key}"),
            command,
            args: vec!["mcp".into()],
            env: env
                .into_iter()
                .map(|(name, value)| (name.into(), value.into()))
                .collect(),
            timeout: relayed.timeout + FORWARDER_WAITS,
        }))
    }

    /// What the program that forwards to the relay (`kuvo-box mcp`) is given: where to reach it, the
    /// key, the longest a tool may take, and why it can't be reached where that's known.
    pub fn forwarder_env(&self, authorization: &str, timeout: Duration) -> io::Result<Vec<(&'static str, String)>> {
        let door = &self.0.door;
        let path = door.endpoint()?.path().to_owned().into_os_string().into_string()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "The tools' socket has a name that isn't text."))?;
        let mut env = vec![
            (crate::tool_forwarder::SOCKET, path),
            (crate::tool_forwarder::KEY, authorization.to_owned()),
            (crate::tool_forwarder::TIMEOUT, timeout.as_millis().to_string()),
        ];
        env.extend(door.problem().map(|why| (crate::tool_forwarder::PROBLEM, why)));
        Ok(env)
    }

    /// Why the socket can't be reached, where that's known.
    pub fn problem(&self) -> Option<String> { self.0.door.problem() }

    /// How often `session`'s agent has asked for something: none since its start means it reaches
    /// neither Kuvo's tools nor its servers.
    pub fn asked(&self, session: &str) -> u64 {
        self.state().asked.get(session).copied().unwrap_or_default()
    }

    /// Keep the socket a running agent already has (and the port one of an earlier release was
    /// told of). Its forwarder can connect while the keeper decides, without starting a server,
    /// reading a call or publishing new keys. Dropping them rejects the
    /// connections exactly as during a resident restart.
    pub async fn reserve(record: &std::path::Path) -> io::Result<Option<Reserved>> {
        let Some(kept) = files::read_json::<Record>(record)? else { return Ok(None) };
        let port = match kept.port {
            Some(port) => port::bind(port).await.ok(),
            None => None,
        };
        // (What can't be had yet is tried again by the relay, which says why.)
        let socket = door::Door::beside(record).endpoint().ok().and_then(|endpoint| endpoint.bind().ok());
        Ok(Some(Reserved { port, socket }))
    }

    /// Listens from then on, with the keys it gave before.
    pub async fn listen(&self, reserved: Option<Reserved>) -> io::Result<()> {
        self.0.listening.get_or_try_init(|| async {
            let kept = self.read_record()?;
            let Reserved { port: reserved, socket } = reserved.unwrap_or_default();
            let relay = Arc::downgrade(&self.0);
            let port = match kept.port {
                Some(port) if !kept.keys.is_empty() => {
                    let until = kept.told_until.unwrap_or_else(kuvo_store::now_ms_u64);
                    let first = match reserved.filter(|listener| listener.local_addr().is_ok_and(|at| at.port() == port)) {
                        Some(listener) => Ok(listener),
                        None => port::bind(port).await,
                    };
                    Some((port::OldPort::new(port, until, &kept.keys, &self.0.stop), first))
                }
                _ => None,
            };
            {
                let mut state = self.state();
                // Nothing is listening yet, so no agent can have
                // acquired a key here. A failed earlier initialization must
                // not override what is now on disk.
                state.keys = kept.socket.clone().into_iter().collect();
                state.sessions = state.keys.iter().map(|(session, key)| (key.clone(), session.clone())).collect();
                let first = port.map(|(port, first)| {
                    state.port = Some(port);
                    first
                });
                // What's unchanged is already durable.
                if state.record() != kept {
                    self.keep(&mut state)?;
                }
                if let (Some(port), Some(first)) = (&state.port, first) {
                    port.answer(first, state.timing.port_taken, relay.clone());
                }
            }
            tokio::spawn(sweep(relay.clone(), self.0.stop.clone()));
            self.0.door.open(socket, relay, self.0.stop.clone());
            Ok(())
        })
        .await
        .copied()
    }

    /// `holder` reaches `session`'s tools through the relay: its key.
    pub async fn hold(&self, session: &str, holder: Holder) -> io::Result<String> {
        self.listen(None).await?;
        let mut state = self.state();
        let key = if let Some(key) = state.keys.get(session) {
            key.clone()
        } else {
            let key = fresh(24);
            state.keys.insert(session.to_owned(), key.clone());
            if let Err(error) = self.keep(&mut state) {
                state.keys.remove(session);
                return Err(error);
            }
            state.sessions.insert(key.clone(), session.to_owned());
            key
        };
        state.holders.entry(session.to_owned()).or_default().insert(holder);
        Ok(key)
    }

    /// The key to Kuvo's tools for `session`, held by `holder` until it drops them; none until the
    /// box knows where they are.
    pub async fn relayed_tools(
        &self,
        session: &str,
        holder: Holder,
    ) -> io::Result<Option<RelayedTools>> {
        let Some((_, timeout)) = self.available(session) else {
            return Ok(None);
        };
        let key = self.hold(session, holder).await?;
        Ok(Some(RelayedTools {
            authorization: format!("Bearer {key}"),
            timeout,
        }))
    }

    /// Whether this conversation's key belongs to this resident.
    pub fn uses(&self, session: &str) -> bool {
        self.state().keys.contains_key(session)
    }

    /// As a resident starts: keys kept for conversations none of whose
    /// agents it took up from the one before go.
    pub fn keep_keys(&self, sessions: &BTreeSet<String>) -> io::Result<()> {
        let mut state = self.state();
        let State { keys, sessions: by_key, holders, .. } = &mut *state;
        let before = keys.len();
        keys.retain(|session, key| {
            let kept = sessions.contains(session) || holders.contains_key(session);
            if !kept {
                by_key.remove(key);
            }
            kept
        });
        // Retaining keys can only remove entries. Never skip an earlier failed save.
        if (keys.len() != before || state.keys_unsaved)
            && self.0.listening.get().is_some()
        {
            self.keep(&mut state)?;
        }
        Ok(())
    }

    /// Whether an agent told of the old port may still run, and when the last one was told.
    pub fn told_port(&self) -> Option<u64> {
        self.state().port.as_ref().map(|port| port.until)
    }

    /// Of the agents told of the old port, only those of `sessions` still run, and OpenCode's server
    /// while it's the one from then (its record is written as it starts). It's closed once none does.
    pub fn keep_told(&self, sessions: &BTreeSet<String>) -> io::Result<()> {
        let started = std::fs::metadata(self.0.record.with_file_name("opencode").join("server.json"))
            .and_then(|record| record.modified()).ok()
            .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|at| at.as_millis());
        let mut state = self.state();
        let Some(port) = &mut state.port else { return Ok(()) };
        // (Whole milliseconds, as `until` is.)
        let until = u128::from(port.until);
        let before = port.keys.len();
        port.keys.retain(|_, session| match session.as_str() {
            ENGINE_SESSION => started.is_some_and(|started| started <= until),
            session => sessions.contains(session),
        });
        if port.keys.len() == before {
            return Ok(());
        }
        if port.keys.is_empty() {
            state.port = None;
        }
        self.keep(&mut state)
    }

    /// The old port isn't Kuvo's any more, and its keys are nobody's.
    fn lose_port(&self) {
        let mut state = self.state();
        if state.port.take().is_some() {
            self.keep_changed(&mut state);
        }
    }

    /// `holder` is done with `session`'s tools: once nothing else holds
    /// them, its key goes and its program stops.
    pub fn drop_relayed(&self, session: &str, holder: Holder) {
        let stopping = {
            let mut state = self.state();
            let Some(held) = state.holders.get_mut(session) else {
                return;
            };
            held.remove(&holder);
            if !held.is_empty() {
                return;
            }
            state.holders.remove(session);
            if let Some(key) = state.keys.remove(session) {
                state.sessions.remove(&key);
            }
            if let Some(port) = &mut state.port {
                port.keys.retain(|_, id| id != session);
                if port.keys.is_empty() {
                    state.port = None;
                }
            }
            state.asked.remove(session);
            state.integrations.forget(session);
            let mut stopping = state.servers.forget(session);
            stopping.extend(state.programs.remove(session));
            self.keep_changed(&mut state);
            stopping
        };
        stopping.iter().for_each(|program| program.stop());
        self.0.idle_changed.notify_one();
    }

    /// A startup retry can stop as soon as this resident's relay shuts down.
    pub async fn stopped(&self) {
        self.0.stop.cancelled().await;
    }

    /// Stop listening, and stop the programs. The record stays for the next.
    pub async fn shutdown(&self) {
        self.0.stop.cancel();
        let programs = {
            let mut state = self.state();
            state.integrations.clear();
            let mut all = std::mem::take(&mut state.programs).into_values().collect::<Vec<_>>();
            all.extend(state.servers.stop_all());
            all
        };
        programs.iter().for_each(|program| program.stop());
        // (The listener is the accept loop's: wait until it's let go of.)
        for _ in 0..100 {
            if self.0.door.is_closed() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn timing(&self) -> RelayTiming {
        self.state().timing
    }

    fn read_record(&self) -> io::Result<Record> {
        match files::read(&self.0.record)? {
            Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "The tools relay record is invalid.")
            }),
            None => Ok(Record::default()),
        }
    }

    /// Call with the state locked, so an older snapshot can never replace a newer one.
    fn keep(&self, state: &mut State) -> io::Result<()> {
        state.keys_unsaved = true;
        files::write_secret(&self.0.record, &serde_json::to_vec(&state.record())?)?;
        state.keys_unsaved = false;
        Ok(())
    }

    fn keep_changed(&self, state: &mut State) {
        if self.0.listening.get().is_some()
            && let Err(error) = self.keep(state)
        {
            eprintln!("The tools relay's record couldn't be written: {error}");
        }
    }
}

/// Answers what comes over `stream`, until its end or the relay's. `port`: it came by the old one.
fn serve(relay: ToolRelay, stream: impl AsyncRead + AsyncWrite + Send + Unpin + 'static, stop: CancellationToken, port: bool) {
    tokio::spawn(async move {
        let connection = http1::Builder::new().serve_connection(
            TokioIo::new(stream),
            service_fn(move |request| {
                let relay = relay.clone();
                async move { Ok::<_, Infallible>(relay.answer(request, port).await) }
            }),
        );
        tokio::pin!(connection);
        tokio::select! {
            _ = &mut connection => {}
            () = stop.cancelled() => {}
        }
    });
}

/// A command's server no connection has used for a while stops (an agent
/// that started again has a new one), as the engine stops its own.
async fn sweep(relay: Weak<Inner>, stop: CancellationToken) {
    loop {
        let Some(inner) = relay.upgrade() else { return; };
        let idle = inner.idle_changed.clone();
        let relay = ToolRelay(inner);
        let (stopping, next) = {
            let mut state = relay.state();
            let span = state.timing.idle;
            let stopping = state.servers.idle(span);
            let next = state.servers.next_idle(span);
            (stopping, next)
        };
        stopping.iter().for_each(|program| program.stop());
        drop(relay);
        tokio::select! {
            () = stop.cancelled() => return,
            _ = idle.notified() => {},
            _ = async { match next {
                Some(at) => kuvo_os::timer_fires::sleep_until(kuvo_os::timer_fires::Timer::AgentToolExpiry, at).await,
                None => std::future::pending().await,
            } } => {},
        }
    }
}

impl ToolRelay {
    /// `session`'s steps are asked about at `asked` from now on.
    pub(crate) fn weighs(&self, session: &str, asked: mpsc::Sender<Weigh>, answering: crate::codex::Answering) {
        let mut state = self.state();
        state.weighs.retain(|_, (asked, _)| !asked.is_closed());
        state.weighs.insert(session.to_owned(), (asked, answering));
    }

    /// What `session`'s agent does with a step: a hook's answer, in the words of its program.
    async fn weigh(&self, session: &str, id: &Value, params: Value) -> Value {
        let until = Instant::now() + WEIGH_WAIT;
        let asked = loop {
            if let Some(asked) = self.state().weighs.get(session).filter(|(asked, _)| !asked.is_closed()) {
                break Some(asked.clone());
            }
            if Instant::now() >= until { break None; }
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        let answer = async {
            let (asked, answering) = asked?;
            if answering.lets_go(&params).await {
                return Some(None);
            }
            let (answer, said) = oneshot::channel();
            asked.send(Weigh { params, answer }).await.ok()?;
            said.await.ok()
        };
        match answer.await {
            Some(why) => json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":crate::hooks::weighed(why.as_deref()).to_string()}]}}),
            // (The forwarder asks again: the box is going, or its conversation was let go.)
            None => json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":"Kuvo couldn't check this step against your settings.","data":{"kuvoRelayRestart":true}}}),
        }
    }

    async fn answer(&self, request: Request<Incoming>, port: bool) -> Response<Body> {
        let key = request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .filter(|key| !key.is_empty() && !key.contains(char::is_whitespace));
        let Some(session) = key.and_then(|key| self.state().session_of(key, port)) else {
            return text(StatusCode::UNAUTHORIZED, "Not allowed.");
        };
        *self.state().asked.entry(session.clone()).or_default() += 1;
        if request.method() == Method::GET && request.uri().path() == "/mcp" {
            return self.tool_events(session);
        }
        let target = match request.uri().path().strip_prefix("/mcp/") {
            Some(named) => match percent_encoding::percent_decode_str(named).decode_utf8() {
                Ok(name) => Target::Server(name.into_owned()),
                Err(_) => return text(StatusCode::NOT_FOUND, "No such server here."),
            },
            None if self.native().is_some() => Target::Native,
            None => match self.0.source.tools(&session) {
                Some(tools) => Target::Tools(tools),
                None => {
                    return text(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Kuvo's tools aren't here now.",
                    );
                }
            },
        };
        let forwarded = request
            .headers()
            .get("x-kuvo-tool-forwarder")
            .is_some_and(|value| value == "1");
        let (parts, incoming) = request.into_parts();
        let body = if parts.method == Method::POST {
            match Limited::new(incoming, BODY_LIMIT).collect().await {
                Ok(bytes) => Some(bytes.to_bytes()),
                Err(_) => return text(StatusCode::PAYLOAD_TOO_LARGE, "Too much at once."),
            }
        } else {
            None
        };
        match target {
            Target::Server(name) => {
                self.answer_server(parts, body, &session, &name).await
            },
            Target::Tools(tools) => {
                self.answer_tools(parts, body, &session, forwarded, tools)
                    .await
            }
            Target::Native => {
                // Answered once the box can say whose tools are whose: a list read before then
                // would be a stranger's (every bot's tools, no Work Queue, Vault or integrations).
                let starting = !*self.0.started.borrow();
                let wait = if starting && discovers(body.as_ref()) { DISCOVERY_WAIT } else { STARTING_WAIT };
                if !self.until_started(wait).await {
                    return text(StatusCode::SERVICE_UNAVAILABLE, "Kuvo's tools aren't ready yet.");
                }
                self.answer_native(parts, body, &session, forwarded).await
            }
        }
    }

    async fn answer_native(
        &self,
        parts: Parts,
        body: Option<Bytes>,
        session: &str,
        forwarded: bool,
    ) -> Response<Body> {
        let Some(native) = self.native() else {
            return text(
                StatusCode::SERVICE_UNAVAILABLE,
                "Kuvo's tools aren't here now.",
            );
        };
        let body = match body.map(|bytes| serde_json::from_slice::<Value>(&bytes)) {
            Some(Ok(body)) => own_session(body, session, forwarded),
            Some(Err(_)) => return parse_error(),
            None => return text(StatusCode::METHOD_NOT_ALLOWED, ""),
        };
        let messages = servers::messages(Some(&body));
        let starts = messages
            .iter()
            .any(|message| message["method"] == "initialize");
        let connection = if starts {
            fresh(12)
        } else {
            connection_of(&parts)
        };
        let streaming = !body.is_array()
            && body["method"] == "tools/call"
            && kuvo_store::own_tools::runs(&body["params"]).is_some_and(|name| name.starts_with("browser_"))
            && !body["params"]["_meta"]["progressToken"].is_null()
            && parts.headers.get(header::ACCEPT).and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.contains("text/event-stream"));
        let (sender, receiver) = mpsc::unbounded_channel::<Value>();
        let progress = streaming.then(|| sender.clone());
        let relay = self.clone();
        let session = session.to_owned();
        let run = async move {
            let answers = join_all(messages.into_iter().map(|message| {
                let native = native.clone();
                let progress = progress.clone();
                let connection = &connection;
                let session = &session;
                let relay = &relay;
                async move {
                    if message["method"] == "notifications/cancelled" {
                        let key = (session.to_owned(), connection.clone(), message["params"]["requestId"].to_string());
                        if let Some(cancel) = relay.state().native_calls.get(&key) { cancel.cancel(); }
                        return None;
                    }
                    let id = message.get("id").filter(|id| !id.is_null())?.clone();
                    let key = (session.to_owned(), connection.clone(), id.to_string());
                    let cancel = CancellationToken::new();
                    {
                        let mut state = relay.state();
                        if state.native_calls.contains_key(&key) { return Some(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32600,"message":"Already running."}})); }
                        state.native_calls.insert(key.clone(), cancel.clone());
                    }
                    let _guard = NativeCall { relay: relay.clone(), key, cancel: cancel.clone() };
                    let caller = if session == ENGINE_SESSION { message["params"]["_meta"]["ai.opencode/sessionID"].as_str().filter(|id| id.strip_prefix("ses_").is_some_and(|rest| (1..=60).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_alphanumeric()))).map(str::to_owned) } else { Some(session.to_owned()) };
                    let tool = (message["method"] == "tools/call").then(|| {
                        kuvo_store::own_tools::runs(&message["params"]).unwrap_or_default().to_owned()
                    });
                    let weighs = tool.is_some() && message["params"]["name"] == kuvo_store::own_tools::WEIGH;
                    let dispatch = async {
                        if weighs {
                            return relay.weigh(session, &id, message["params"].clone()).await;
                        }
                        // A fresh integration catalog is independent of the
                        // native tool server's own definitions.
                        let integrated = relay.integration_request(session, caller.as_deref(), &message).await;
                        if message["method"] == "tools/call" && let Some(result) = integrated.as_ref() {
                            return json!({"jsonrpc":"2.0","id":id,"result":result});
                        }
                        let initializing = message["method"] == "initialize";
                        let mut answer = native.request(caller.as_deref(), session != ENGINE_SESSION, message, cancel.clone(), progress).await;
                        if initializing && answer["result"].is_object() {
                            answer["result"]["capabilities"]["tools"]["listChanged"] = json!(true);
                        }
                        if let Some(integrated) = integrated
                            && let (Some(tools), Some(extra)) = (answer["result"]["tools"].as_array_mut(), integrated["tools"].as_array()) {
                            tools.extend(extra.iter().cloned());
                        }
                        answer
                    };
                    let answer = async {
                        let mut reply = dispatch.await;
                        if let Some(tool) = tool
                            && let Some(result) = reply.get_mut("result")
                        {
                            relay.shorten(caller.as_deref(), session == ENGINE_SESSION, &tool, result).await;
                        }
                        reply
                    };
                    tokio::pin!(answer);
                    tokio::select! {
                        result = &mut answer => (!cancel.is_cancelled()).then_some(result),
                        () = cancel.cancelled() => {
                            let _ = tokio::time::timeout(Duration::from_secs(5), &mut answer).await;
                            None
                        },
                        () = tokio::time::sleep(NATIVE_TIMEOUT), if !weighs => {
                            cancel.cancel();
                            let _ = tokio::time::timeout(Duration::from_secs(5), &mut answer).await;
                            Some(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":"Kuvo's tool timed out."}}))
                        },
                    }
                }
            })).await;
            (body, answers, connection)
        };
        if !streaming {
            let (body, answers, connection) = run.await;
            return servers::replies(&body, answers, starts.then_some(connection.as_str()));
        }
        // MCP's streamable HTTP can carry progress notifications ahead of the
        // final reply. If the caller drops the stream, drop the pending call.
        tokio::spawn(async move {
            tokio::select! {
                () = sender.closed() => {},
                (_, answers, _) = run => {
                    for answer in answers.into_iter().flatten() {
                        let _ = sender.send(answer);
                    }
                }
            }
        });
        let stream = futures_util::stream::unfold(receiver, |mut receiver| async {
            let value = receiver.recv().await?;
            let data = Bytes::from(format!("data: {value}\n\n"));
            Some((Ok::<_, io::Error>(Frame::data(data)), receiver))
        });
        Response::builder().status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(BoxBody::new(StreamBody::new(stream)))
            .expect("valid MCP event stream")
    }

    async fn answer_tools(
        &self,
        parts: Parts,
        body: Option<Bytes>,
        session: &str,
        forwarded: bool,
        tools: Tools,
    ) -> Response<Body> {
        let body = match body.map(|bytes| serde_json::from_slice::<Value>(&bytes)) {
            Some(Ok(body)) => own_session(body, session, forwarded),
            Some(Err(_)) => return parse_error(),
            None => {
                let mut reply = text(StatusCode::METHOD_NOT_ALLOWED, "");
                reply.headers_mut().insert(header::ALLOW, HeaderValue::from_static("POST"));
                return reply;
            }
        };
        let Tools { key, command, args, env, timeout } = tools;
        let program = {
            let mut state = self.state();
            match state.programs.get(session) {
                Some(program) if !program.stopped() && program.key == key => program.clone(),
                _ => {
                    if let Some(old) = state.programs.remove(session) {
                        old.stop();
                    }
                    // (By its name on the PATH, as the engine starts it.)
                    let command = which(command.as_os_str(), &env, &[]).unwrap_or(Executable::Native(command));
                    match Program::start(key, Launch { command, args, env }, None, TOOLS.into(), None) {
                        Ok(program) => {
                            state.programs.insert(session.to_owned(), program.clone());
                            program
                        }
                        Err(error) => {
                            eprintln!("Kuvo's tools couldn't start: {error}");
                            return text(StatusCode::BAD_GATEWAY, "Kuvo's tools didn't start.");
                        }
                    }
                }
            }
        };
        let messages = servers::messages(Some(&body));
        // Each of its connections (Codex has one a thread) by a name of the
        // relay's, given as it starts: their requests are told apart by it.
        let starts = messages.iter().any(|message| message["method"] == "initialize");
        let connection = if starts { fresh(12) } else { connection_of(&parts) };
        let answers =
            join_all(messages.into_iter().map(|message| program.send(message, timeout, &connection))).await;
        servers::replies(&body, answers, starts.then_some(connection.as_str()))
    }

    /// A request on to a server over HTTP with `headers`: what it answers.
    /// A call has `timeout`, a stream of what comes as long as it's read; a
    /// start is given up at `deadline` (and untied once it has started).
    async fn send_on(
        &self,
        parts: &Parts,
        url: &str,
        headers: &[(String, String)],
        body: Option<Bytes>,
        timeout: Option<Duration>,
        deadline: Option<Instant>,
    ) -> Answer {
        let mut request = self.0.client.request(parts.method.clone(), url);
        for (key, value) in headers {
            request = request.header(key, value);
        }
        let accept = parts.headers.get(header::ACCEPT).cloned();
        let accept = accept.unwrap_or(HeaderValue::from_static("application/json, text/event-stream"));
        request = request.header(header::ACCEPT, accept);
        for key in ["content-type", "mcp-session-id", "mcp-protocol-version", "last-event-id"] {
            if let Some(value) = parts.headers.get(key) {
                request = request.header(key, value);
            }
        }
        if let Some(body) = body {
            request = request.body(body);
        }
        if let Some(timeout) = timeout.filter(|_| parts.method == Method::POST) {
            request = request.timeout(timeout);
        }
        let sent = match deadline {
            Some(deadline) => tokio::time::timeout_at(deadline, request.send()).await.ok(),
            None => Some(request.send().await),
        };
        let Some(Ok(response)) = sent else {
            return Answer::failed();
        };
        Answer {
            status: response.status().as_u16(),
            headers: ["content-type", "mcp-session-id"]
                .into_iter()
                .filter_map(|key| Some((key, response.headers().get(key)?.as_bytes().to_vec())))
                .collect(),
            response: Some(response),
        }
    }
}

struct NativeCall {
    relay: ToolRelay,
    key: (String, String, String),
    cancel: CancellationToken,
}
impl Drop for NativeCall {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.relay.state().native_calls.remove(&self.key);
    }
}

/// What a request is for: one of the computer's servers, or Kuvo's tools.
enum Target {
    Server(String),
    Native,
    Tools(Tools),
}

/// A server's answer as it came.
struct Answer {
    status: u16,
    headers: Vec<(&'static str, Vec<u8>)>,
    response: Option<reqwest::Response>,
}

impl Answer {
    fn failed() -> Self {
        Self { status: 502, headers: Vec::new(), response: None }
    }

    fn reply(&self, body: Body) -> Response<Body> {
        let mut reply = Response::builder().status(self.status);
        for (key, value) in &self.headers {
            reply = reply.header(*key, value.as_slice());
        }
        reply.body(body).unwrap_or_else(|_| text(StatusCode::BAD_GATEWAY, ""))
    }

    fn into_reply(mut self, failed: &'static str) -> Response<Body> {
        match self.response.take() {
            Some(response) => self.reply(stream_of(response)),
            None => text(StatusCode::BAD_GATEWAY, failed),
        }
    }
}

fn stream_of(response: reqwest::Response) -> Body {
    let chunks = response.bytes_stream().map(|chunk| chunk.map(Frame::data).map_err(io::Error::other));
    BoxBody::new(StreamBody::new(chunks))
}

/// Each call is the relay's conversation's, whatever it names, with an
/// operation of its own (the forwarder's, sent again after a restart, kept).
fn own_session(body: Value, session: &str, forwarded: bool) -> Value {
    let each = |mut message: Value| {
        let call = message["method"] == "tools/call";
        let Some(params) = message["params"].as_object_mut().filter(|_| call) else {
            return message;
        };
        let meta = params
            .entry("_meta")
            .or_insert_with(|| Value::Object(Map::new()));
        if !meta.is_object() {
            *meta = Value::Object(Map::new());
        }
        let operation = meta["kuvo.operation"].as_str().filter(|operation| {
            forwarded
                && operation.len() == 36
                && operation
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b) || b == b'-')
        });
        let operation = operation.map_or_else(kuvo_store::age::operation, str::to_owned);
        if session != ENGINE_SESSION {
            meta["ai.opencode/sessionID"] = json!(session);
        }
        meta["kuvo.operation"] = json!(operation);
        message
    };
    match body {
        Value::Array(all) => Value::Array(all.into_iter().map(each).collect()),
        one => each(one),
    }
}

/// A name of the relay's own, hard to guess.
fn fresh(bytes: usize) -> String {
    let mut name = vec![0; bytes];
    let _ = getrandom::fill(&mut name);
    hex::encode(name)
}

/// Whether a request only connects and lists tools: nothing it asks for acts.
fn discovers(body: Option<&Bytes>) -> bool {
    let body = body.and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok());
    let messages = servers::messages(body.as_ref());
    !messages.is_empty()
        && messages.iter().all(|message| {
            matches!(message["method"].as_str(), Some("initialize" | "notifications/initialized" | "tools/list"))
        })
}

fn connection_of(parts: &Parts) -> String {
    let connection = parts.headers.get("mcp-session-id").and_then(|value| value.to_str().ok());
    connection.unwrap_or_default().to_owned()
}

fn text(status: StatusCode, words: &'static str) -> Response<Body> {
    let mut reply = Response::new(full(Bytes::from_static(words.as_bytes())));
    *reply.status_mut() = status;
    reply
}

fn json_reply(status: StatusCode, body: &Value, connection: Option<&str>) -> Response<Body> {
    let mut reply = Response::new(full(Bytes::from(body.to_string())));
    *reply.status_mut() = status;
    let headers = reply.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if let Some(connection) = connection.and_then(|name| HeaderValue::from_str(name).ok()) {
        headers.insert("mcp-session-id", connection);
    }
    reply
}

fn parse_error() -> Response<Body> {
    let error = json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}});
    json_reply(StatusCode::BAD_REQUEST, &error, None)
}

fn full(bytes: Bytes) -> Body {
    BoxBody::new(Full::new(bytes).map_err(|never| match never {}))
}

/// A program spoken to over its input and output, which each of its
/// agent's connections share, their requests numbered anew here so theirs
/// never meet.
struct Program {
    key: String,
    name: String,
    input: mpsc::UnboundedSender<String>,
    calls: Mutex<Calls>,
    group: Mutex<Option<ChildGroup>>,
    idle_changed: Option<Arc<tokio::sync::Notify>>,
}

#[derive(Default)]
struct Calls {
    next: i64,
    waiting: HashMap<i64, (Value, oneshot::Sender<Value>)>,
    /// Each connection's request, as the program knows it (for a cancel).
    ours: HashMap<String, i64>,
    stopped: bool,
    /// When a connection last used it.
    used: Option<Instant>,
}

impl Program {
    fn start(key: String, launch: Launch, cwd: Option<PathBuf>, name: String, idle_changed: Option<Arc<tokio::sync::Notify>>) -> io::Result<Arc<Self>> {
        let Launch { command, args, mut env } = launch;
        // (Windows keeps each drive's folder in variables named `=C:`: not
        // a program's to be given.)
        env.retain(|name, _| !name.is_empty() && !name.as_encoded_bytes().contains(&b'='));
        let spawn = Spawn {
            executable: command,
            args,
            cwd,
            env,
            stdin: Stdio::Pipe,
            stdout: Stdio::Pipe,
            // (What it says on stderr isn't kept: a server's own can have its keys in it.)
            stderr: Stdio::Null,
            priority: kuvo_os::process::Priority::Background,
        };
        let mut group = spawn.spawn()?;
        let mut stdin = group.stdin.take().ok_or_else(|| io::Error::other("no input"))?;
        let stdout = group.stdout.take().ok_or_else(|| io::Error::other("no output"))?;
        let (input, mut writes) = mpsc::unbounded_channel::<String>();
        std::thread::Builder::new().name("relay-program-input".into()).spawn(move || {
            while let Some(line) = writes.blocking_recv() {
                if writeln!(stdin, "{line}").and_then(|()| stdin.flush()).is_err() {
                    break;
                }
            }
        })?;
        let (lines, mut read) = mpsc::unbounded_channel::<String>();
        std::thread::Builder::new().name("relay-program-output".into()).spawn(move || {
            let mut said = io::BufReader::new(stdout).lines();
            while let Some(Ok(line)) = said.next() {
                if lines.send(line).is_err() {
                    break;
                }
            }
        })?;
        let calls = Calls { next: 1, used: Some(Instant::now()), ..Calls::default() };
        let program = Arc::new(Self {
            key,
            name,
            input,
            calls: Mutex::new(calls),
            group: Mutex::new(Some(group)),
            idle_changed,
        });
        let reading = Arc::downgrade(&program);
        tokio::spawn(async move {
            while let Some(line) = read.recv().await {
                let Some(program) = reading.upgrade() else {
                    return;
                };
                program.heard(&line);
            }
            if let Some(program) = reading.upgrade() {
                program.stop();
            }
        });
        Ok(program)
    }

    fn calls(&self) -> MutexGuard<'_, Calls> {
        self.calls.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn stopped(&self) -> bool {
        self.calls().stopped
    }

    fn unused_for(&self, idle: Duration) -> bool {
        let state = self.calls();
        state.stopped || state.used.is_some_and(|used| used.elapsed() >= idle)
    }

    fn idle_deadline(&self, idle: Duration) -> Option<Instant> {
        self.calls().used.map(|used| used + idle)
    }

    fn write(&self, message: &Value) {
        let _ = self.input.send(message.to_string());
    }

    fn heard(&self, line: &str) {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            return;
        };
        // What it asks the agent isn't passed on: it's told so at once.
        if message["method"].is_string() {
            if !message["id"].is_null() {
                self.write(&json!({"jsonrpc":"2.0","id":message["id"],
                    "error":{"code":-32601,"message":"Kuvo doesn't pass this on to the agent."}}));
            }
            return;
        }
        let Some(id) = message["id"].as_i64() else {
            return;
        };
        let Some((original, done)) = self.calls().waiting.remove(&id) else {
            return;
        };
        let mut answer = message;
        answer["id"] = original;
        let _ = done.send(answer);
    }

    /// A connection's message; a request's answer (none for a notification).
    async fn send(&self, mut message: Value, timeout: Duration, connection: &str) -> Option<Value> {
        self.calls().used = Some(Instant::now());
        if let Some(changed) = &self.idle_changed {
            changed.notify_one();
        }
        let Some(original) = message.get("id").cloned().filter(|id| !id.is_null()) else {
            // A cancel names the request as the program knows it.
            let request = message["params"].get("requestId");
            let ours = request.and_then(|request| {
                self.calls()
                    .ours
                    .get(&format!("{connection} {request}"))
                    .copied()
            });
            match ours {
                Some(ours) => message["params"]["requestId"] = json!(ours),
                None if message["method"] == "notifications/cancelled" => return None,
                None => {}
            }
            if !self.stopped() {
                self.write(&message);
            }
            return None;
        };
        let known = format!("{connection} {original}");
        let (done, answered) = oneshot::channel();
        let id = {
            let mut calls = self.calls();
            if calls.stopped {
                return Some(stopped(&original, &self.name));
            }
            let id = calls.next;
            calls.next += 1;
            calls.ours.insert(known.clone(), id);
            calls.waiting.insert(id, (original.clone(), done));
            id
        };
        message["id"] = json!(id);
        self.write(&message);
        let answer = tokio::time::timeout(timeout, answered).await;
        self.calls().ours.remove(&known);
        match answer {
            Ok(Ok(answer)) => Some(answer),
            Ok(Err(_)) => Some(stopped(&original, &self.name)),
            Err(_) => {
                self.calls().waiting.remove(&id);
                self.write(&json!({"jsonrpc":"2.0","method":"notifications/cancelled",
                    "params":{"requestId":id,"reason":"Took too long."}}));
                Some(failure(&original, &format!("{} took too long.", self.name)))
            }
        }
    }

    fn stop(&self) {
        let waiting = {
            let mut calls = self.calls();
            if calls.stopped {
                return;
            }
            calls.stopped = true;
            std::mem::take(&mut calls.waiting)
        };
        if let Some(changed) = &self.idle_changed { changed.notify_one(); }
        for (_, (original, done)) in waiting {
            let _ = done.send(stopped(&original, &self.name));
        }
        let group = self.group.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
        if let Some(mut group) = group {
            // (The group it made, what it started too.)
            std::thread::spawn(move || {
                let _ = group.stop(Duration::from_secs(2), |_| {});
            });
        }
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        self.stop();
    }
}

fn failure(id: &Value, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":message}})
}

/// Stopped (the relay restarting, say): the forwarder sends it again.
fn stopped(id: &Value, name: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":format!("{name} stopped."),
        "data":{"kuvoRelayRestart":true}}})
}

#[cfg(test)]
mod loopback_tests {
    use super::*;

    #[tokio::test]
    async fn a_process_taken_up_owns_its_tools_until_it_stops() {
        let home = tempfile::tempdir().unwrap();
        let record = home.path().join("run/agents/relay.json");
        std::fs::create_dir_all(record.parent().unwrap()).unwrap();
        files::write_secret(&home.path().join("run/socket.key"), "ab".repeat(32).as_bytes()).unwrap();
        let start = || ToolRelay::new(record.clone(), Arc::new(ToolPlaces::default())).unwrap();
        let old = start();
        let key = old.hold("ses_one", old.allocate_holder()).await.unwrap();
        let gone = old.hold("ses_gone", old.allocate_holder()).await.unwrap();
        old.shutdown().await;

        let next = start();
        // A custom tools program can leave the socket unopened until after adoption.
        let held = next.resume_held("ses_one");
        next.listen(None).await.unwrap();
        next.keep_keys(&BTreeSet::from(["ses_one".into()])).unwrap();
        next.resume("ses_gone", next.allocate_holder());
        assert!(next.state().session_of(&gone, false).is_none());

        // A shared server also has a turn for this session. Its decision
        // comes after adoption and the other adapter can stop in between.
        let pending = next.allocate_holder();
        next.resume("ses_one", pending);
        held.stop();
        assert_eq!(next.state().session_of(&key, false).as_deref(), Some("ses_one"));
        let thread = next.thread_holder("ses_one", pending);
        next.drop_relayed("ses_one", pending);
        assert_eq!(next.state().session_of(&key, false).as_deref(), Some("ses_one"));
        next.drop_relayed("ses_one", thread);
        assert!(next.state().session_of(&key, false).is_none());
        next.shutdown().await;

        let last = start();
        last.listen(None).await.unwrap();
        assert!(last.state().session_of(&key, false).is_none());
        last.shutdown().await;
    }

    #[test]
    fn a_proxied_agent_reaches_the_relay_directly() {
        let mut env: Environment = [("HTTPS_PROXY", "http://proxy:3128"), ("NO_PROXY", "corp.example,localhost")]
            .into_iter()
            .map(|(name, value)| (name.into(), value.into()))
            .collect();
        unproxied_loopback(&mut env);
        assert_eq!(env.get(std::ffi::OsStr::new("NO_PROXY")).unwrap(), "corp.example,localhost,127.0.0.1,::1");
        if !cfg!(windows) {
            assert_eq!(env.get(std::ffi::OsStr::new("no_proxy")).unwrap(), "localhost,127.0.0.1,::1");
        }
        let mut plain = Environment::new();
        unproxied_loopback(&mut plain);
        assert!(plain.is_empty());
    }
}
