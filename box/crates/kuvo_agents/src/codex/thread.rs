//! A conversation's Codex thread: loaded in the account's app-server, its turns started and
//! steered, what Codex says made its steps, and what it asks put to you.

use crate::session::field_text;
use kuvo_os::timer_fires::{self, Timer};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::PathBuf,
    sync::{
        Arc, Mutex as Plain,
        atomic::AtomicBool,
    },
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::{
    sync::{Notify, mpsc, oneshot},
    task::JoinSet,
    time::Instant,
};

use crate::{
    hold::TurnNote,
    project_starts::codex_start::{self, CodexStart},
    rpc::{Asked, Failure, Rpc, RpcError},
    runtime::AdapterCall,
    session::{
        ActiveTurn, Answer, CardAnswer, Decision, Delivery, EventEnvelope, Field, FieldKind, FormOption,
        Limit, MessageRead, Outcome, PermissionMode, Preflight, Prompt, PromptFile, QuestionAsk, SessionContext, Steer,
        SteerReceipt, Thread, TurnError, TurnEvent, TurnInput, TurnKind, TurnResult, TurnSink,
        VendorState,
    },
    session_view::Compaction,
    subagent::{ChildTook, SentAnswer},
    told::instructions_note,
    tool_relay::{AgentTools, Holder, ToolRelay, Wiring, args_text, env_text},
};

use super::{
    asks,
    projection::Lane,
    server::{Event, Route, Server, Shared, lock, stopped},
    terminals::{Listed, Stop, Terminals},
};

/// What Codex's models are told of asking you. They list request_user_input outside Plan too,
/// where it refuses them, and a model that reached for it said it couldn't ask.
pub(super) const ASKING_WORDS: &str = "Outside Plan mode, ask the user with request_user_input_async: request_user_input refuses there, which doesn't mean you can't ask. It returns at once, and the answer comes as a new user message, which also ends a sleep you're in.";

const LOAD: Duration = Duration::from_secs(60);
const STEER: Duration = Duration::from_secs(30);
const STOP: Duration = Duration::from_secs(10);

/// `thread/resume`, asked again while Codex is still closing the thread (its unload, now at once
/// after a `thread/unsubscribe`, may not be done when the next message arrives). Refused as
/// "closing" is no sign the thread is gone, so it never becomes a new thread without its history.
async fn resume_thread(rpc: &Rpc, params: Value) -> Result<Value, Failure> {
    let mut attempts = 0;
    loop {
        match rpc
            .request("thread/resume", Some(params.clone()), Some(LOAD))
            .await
        {
            Err(Failure::Refused(error))
                if attempts < 100 && error.message.to_lowercase().contains("is closing") =>
            {
                attempts += 1;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            answer => return answer,
        }
    }
}
/// Trying again to reach a sleep that turned it down: after this long, then twice that, up to the
/// last.
const STEER_AGAIN: Duration = Duration::from_secs(1);
const STEER_AGAIN_LAST: Duration = Duration::from_secs(64);
/// A sleep that ended: one starting in the same breath is looked for this long after.
const BREATH: Duration = Duration::from_millis(50);
/// What a sleep it started after its answer went in is told.
pub(super) const ANSWERED: &str = "Your question has its answer, so there's nothing to wait for on it:";
/// How often the commands it left running while any runs, and a list's wait.
const TERMINALS: Duration = Duration::from_secs(30);
/// Pages of a terminal list followed at most.
const LIST_PAGES: usize = 20;
/// Turned down by its box this many times with no work in between: no further turn for it; and
/// this many in one turn: the turn is stopped.
const TURNED_DOWN_TURNS: u32 = 2;
const TURNED_DOWN_IN_TURN: u32 = 5;

type Reply<T> = oneshot::Sender<io::Result<T>>;

enum Command {
    RestoreIdle(
        Value,
        crate::session_store::SessionStore,
        Option<crate::feed::Feed>,
        Arc<dyn Thread>,
        bool,
        Reply<()>,
    ),
    PrepareChildren(Reply<()>),
    Start(Box<TurnInput>, Arc<dyn TurnSink>, Reply<()>),
    Steer(String, Prompt, Reply<Steer>),
    ResumeRoutine(String, Prompt, Reply<Steer>),
    Interrupt(String, Reply<()>),
    Resolve(SteerReceipt, Reply<Option<bool>>),
    Has(String, Reply<Option<bool>>),
    ChildRoute(String, Option<CardAnswer>, Reply<Option<String>>),
    ChildStop(String, Reply<bool>),
    ChildPrompt(
        String,
        Prompt,
        crate::subagent::ResumeChild,
        Reply<crate::subagent::ChildTook>,
    ),
    Handover(Reply<()>),
    LetGo(TurnNote, Reply<()>),
    /// `signed_out`: its account signed out (a turn under way fails, as Codex stopped);
    /// otherwise removed, or the box stopping (it ends as stopped).
    Close(bool, Reply<()>),
}

#[derive(Clone)]
pub(super) struct Conversation {
    pub(super) holder: Holder,
    commands: mpsc::Sender<Command>,
    /// The thread and the turn under way, for a steered message's receipt before it's sent.
    current: Arc<Plain<Option<(String, String, String)>>>,
    /// Where a turn handed to the next resident reports, kept open while this one is here.
    _handed: Arc<Plain<Vec<Arc<dyn TurnSink>>>>,
}

impl Conversation {
    pub fn is_closed(&self) -> bool {
        self.commands.is_closed()
    }

    pub fn spawn(
        shared: Arc<Shared>,
        relay: Option<ToolRelay>,
        holder: Holder,
        context: SessionContext,
    ) -> Self {
        let (commands, receiver) = mpsc::channel(16);
        let (events_in, events) = mpsc::unbounded_channel();
        let busy = Arc::new(AtomicBool::new(false));
        let native = context
            .state
            .get("codexThread")
            .and_then(Value::as_str)
            .map(str::to_owned);
        shared.routes().insert(
            context.session_id.clone(),
            Route {
                native: native.clone(),
                server: None,
                busy: busy.clone(),
                background: tokio::sync::watch::Sender::new(None),
                events: events_in,
            },
        );
        let current = Arc::new(Plain::new(None));
        let handed = Arc::new(Plain::new(Vec::new()));
        let terminals = Terminals::new(
            &context.session_id,
            &context.directory.to_string_lossy(),
            context.background.clone(),
        );
        // (Kept here where there's no relay: what nobody sends to never ends its loop.)
        let (weigh, weighs) = mpsc::channel(16);
        let answering = super::weigh::Answering::default();
        if let Some(relay) = &relay {
            relay.weighs(&context.session_id, weigh, answering.clone());
        }
        let conversation = Self {
            holder,
            commands,
            current: current.clone(),
            _handed: handed.clone(),
        };
        tokio::spawn(
            Actor {
                shared,
                holder,
                relay,
                own_turns: context.own_turns,
                session: context.session_id,
                directory: context.directory,
                state: context.state,
                native,
                server: None,
                loaded: false,
                loaded_with: None,
                busy,
                current,
                handed,
                active: None,
                children: HashMap::new(),
                ending: Default::default(),
                asks: HashMap::new(),
                replies: JoinSet::new(),
                weighs,
                answering,
                weighed: 0,
                allowed: Vec::new(),
                cards: HashMap::new(),
                answers: Vec::new(),
                turned_down: 0,
                declined_cards: HashSet::new(),
                deadline: None,
                closing: false,
                answered: Vec::new(),
                retelling: Vec::new(),
                names_messages: false,
                sleep: None,
                sleeps: 0,
                retries: Vec::new(),
                terminals,
                list_at: None,
                relist: Arc::new(Notify::new()),
            }
            .run(receiver, events),
        );
        conversation
    }

    async fn send<T>(&self, build: impl FnOnce(Reply<T>) -> Command) -> io::Result<T> {
        let (reply, answer) = oneshot::channel();
        self.commands
            .send(build(reply))
            .await
            .map_err(|_| stopped())?;
        answer.await.map_err(|_| stopped())?
    }

    pub async fn handover(&self) -> io::Result<()> {
        self.send(Command::Handover).await
    }

    pub async fn restore_idle(
        &self,
        saved: Value,
        store: crate::session_store::SessionStore,
        feed: Option<crate::feed::Feed>,
        parent_active: bool,
    ) -> io::Result<()> {
        let owner: Arc<dyn Thread> = Arc::new(self.clone());
        self.send(|reply| Command::RestoreIdle(saved, store, feed, owner, parent_active, reply))
            .await
    }
    pub(crate) async fn prepare_children(&self) -> io::Result<()> {
        self.send(Command::PrepareChildren).await
    }

    pub async fn let_go(&self, note: TurnNote) -> io::Result<()> {
        self.send(|reply| Command::LetGo(note, reply)).await
    }

    pub async fn close(&self, signed_out: bool) -> io::Result<()> {
        let result = self.send(|reply| Command::Close(signed_out, reply)).await;
        self.commands.closed().await;
        result
    }
}

impl Thread for Conversation {
    fn start(
        &self,
        input: TurnInput,
        sink: Arc<dyn TurnSink>,
    ) -> AdapterCall<'_, Arc<dyn ActiveTurn>> {
        Box::pin(async move {
            let id = input.id.clone();
            self.send(|reply| Command::Start(Box::new(input), sink, reply))
                .await?;
            Ok(Arc::new(Turn {
                id,
                conversation: self.clone(),
            }) as Arc<dyn ActiveTurn>)
        })
    }

    fn stop_child<'a>(&'a self, child: &'a str) -> AdapterCall<'a, bool> {
        Box::pin(self.send(move |reply| Command::ChildStop(child.into(), reply)))
    }

    fn child_input<'a>(
        &'a self,
        child: &'a str,
        answer: Option<CardAnswer>,
    ) -> AdapterCall<'a, Option<crate::subagent::ChildSender>> {
        Box::pin(async move {
            let Some(native) = self
                .send(|reply| Command::ChildRoute(child.into(), answer, reply))
                .await?
            else {
                return Ok(None);
            };
            let conversation = self.clone();
            let send: crate::subagent::ChildSender = Box::new(move |prompt, resume| {
                Box::pin(async move {
                    let (reply, answer) = oneshot::channel();
                    conversation
                        .commands
                        .send(Command::ChildPrompt(native, prompt, resume, reply))
                        .await
                        .map_err(|_| stopped())?;
                    Ok(answer)
                })
            });
            Ok(Some(send))
        })
    }
    /// Codex keeps a steered message's client ID in its thread once it takes it.
    fn resolve_steer(&self, receipt: SteerReceipt) -> AdapterCall<'_, Option<bool>> {
        Box::pin(self.send(|reply| Command::Resolve(receipt, reply)))
    }

    fn says_what_it_has(&self) -> bool {
        true
    }

    fn has_message<'a>(&'a self, id: &'a str) -> AdapterCall<'a, Option<bool>> {
        Box::pin(self.send(|reply| Command::Has(id.to_owned(), reply)))
    }
}

struct Turn {
    id: String,
    conversation: Conversation,
}

impl ActiveTurn for Turn {
    fn steer_receipt(&self, prompt: &Prompt) -> Option<SteerReceipt> {
        let (thread, turn, holder) = lock(&self.conversation.current).clone()?;
        Some(SteerReceipt {
            thread,
            turn,
            message: prompt.id.clone(),
            holder: prompt.id.starts_with("msg_ask_").then_some(holder),
        })
    }

    fn steer(&self, prompt: Prompt) -> AdapterCall<'_, Steer> {
        Box::pin(
            self.conversation
                .send(|reply| Command::Steer(self.id.clone(), prompt, reply)),
        )
    }

    fn resume_routine(&self, prompt: Prompt) -> AdapterCall<'_, Steer> {
        Box::pin(self.conversation.send(|reply| Command::ResumeRoutine(self.id.clone(), prompt, reply)))
    }

    fn interrupt(&self) -> AdapterCall<'_, ()> {
        Box::pin(
            self.conversation
                .send(|reply| Command::Interrupt(self.id.clone(), reply)),
        )
    }
}

/// What the thread was loaded with: loaded again when it changes.
#[derive(Clone, PartialEq)]
struct Loaded {
    instructions: String,
    tools: Option<String>,
    servers: String,
    compaction: String,
    subagents: Map<String, Value>,
    ssh_socket: Option<PathBuf>,
    skills: Option<PathBuf>,
    disabled_skills: Vec<PathBuf>,
    bot: bool,
    /// What has its steps weighed by the box, where you said something about them.
    weighs: Option<Value>,
    /// What its project's own files may start, and what's handed over instead.
    project: CodexStart,
}

/// A turn under way: one of yours, and the native turns it takes (your answers to its questions
/// start more).
struct Active {
    id: String,
    sink: Arc<dyn TurnSink>,
    lane: Lane,
    spawning: Vec<String>,
    input: TurnStart,
    /// Codex's turn, once it says.
    turn: Option<String>,
    /// Taken up from its holder: the holder's last line before this turn began.
    from: Option<u64>,
    /// The native turn ended, and its questions are still open.
    between: bool,
    routine_window: Option<Arc<()>>,
    /// This native turn started with routine news while a card was open.
    routine: bool,
    /// Earlier cards to recover from the holder without replaying prior work.
    replay_cards: HashSet<String>,
    // Earlier checkpoints keep the native turn open for their cards and receipts.
    legacy_cards: bool,
    stopping: bool,
    stopped_asking: bool,
    problem: Option<String>,
    billing: Option<TurnError>,
    limit: Option<Limit>,
    took_prompt: bool,
    /// The instructions said ahead of its message, kept as told once it took it.
    told: Option<String>,
}

/// What a turn starts with, for the native turns your answers start too.
#[derive(Clone)]
struct TurnStart {
    provider: String,
    model: String,
    effort: Option<String>,
    plan: bool,
    approve_all: bool,
    compact: bool,
    /// A bot's: Codex's own memories off.
    bot: bool,
}

struct ChildLane {
    from: u64,
    call: String,
    parent_turn: String,
    turn_id: Option<String>,
    handle: crate::subagent::ChildTurn,
    lane: Lane,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct ChildCheckpoint {
    pub from: u64,
    pub(super) native: String,
    id: String,
    turn: String,
    call: String,
    parent_turn: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    native_turn: Option<String>,
    model: String,
}
fn checkpoint(native: &str, child: &ChildLane) -> Option<ChildCheckpoint> {
    Some(ChildCheckpoint {
        from: child.from,
        native: native.to_owned(),
        id: child.handle.id().into(),
        turn: child.handle.running_turn()?.into(),
        call: child.call.clone(),
        parent_turn: child.parent_turn.clone(),
        native_turn: child.turn_id.clone(),
        model: child.lane.model.clone(),
    })
}

pub(super) fn child_checkpoints(snapshot: &Value) -> Vec<ChildCheckpoint> {
    snapshot
        .get("children")
        .and_then(|children| serde_json::from_value(children.clone()).ok())
        .unwrap_or_default()
}

fn child_messages(direct: Option<bool>) -> crate::subagent::Messages {
    if direct == Some(true) {
        crate::subagent::Messages::Direct
    } else {
        crate::subagent::Messages::unavailable()
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct KnownSpawn {
    call: String,
    title: String,
    #[serde(rename = "sessionID")]
    session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    direct: Option<bool>,
}
impl KnownSpawn {
    fn accepts(&self, answer: Option<CardAnswer>) -> bool {
        self.direct == Some(true) || answer.is_some()
    }
}

fn agent_title(path: Option<&str>) -> Option<String> {
    let last = path?
        .split('/')
        .filter(|part| !part.is_empty())
        .next_back()?;
    let words = last
        .split(['_', '-'])
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut chars = words.trim().chars();
    Some(chars.next()?.to_uppercase().chain(chars).collect())
}
fn known_spawn(state: &VendorState, native: &str) -> Option<KnownSpawn> {
    serde_json::from_value(state.get("codexSubagents")?.get(native)?.clone()).ok()
}
fn remember_spawn(state: &mut VendorState, native: &str, known: KnownSpawn) -> io::Result<bool> {
    let knowns = state.entry("codexSubagents").or_insert_with(|| json!({}));
    if !knowns.is_object() {
        *knowns = json!({});
    }
    let knowns = knowns.as_object_mut().expect("spawned agents");
    let value = serde_json::to_value(known)?;
    if knowns.get(native) == Some(&value) {
        return Ok(false);
    }
    if !knowns.contains_key(native) && knowns.len() >= 100 {
        if let Some(old) = knowns.keys().next().cloned() {
            knowns.shift_remove(&old);
        }
    }
    knowns.insert(native.into(), value);
    Ok(true)
}

struct Ask {
    /// Codex's number for it, which another may have had or get.
    request: Value,
    child: Option<String>,
    sink: Arc<dyn crate::session::AskSink>,
    stable: String,
    task: tokio::task::AbortHandle,
    /// A step weighed before it's taken, and where its hook waits.
    weigh: Option<(crate::session::PermissionAsk, oneshot::Sender<Option<String>>)>,
}

/// Where the numbers of steps being weighed begin, beside those of the lines Codex's asks came on.
const WEIGHED: u64 = u64::MAX;

/// Its question's card, while it's up: a message you send meanwhile answers it instead.
struct Card {
    task: tokio::task::AbortHandle,
    stable: String,
}

/// What Codex hears of a question.
struct Said {
    text: String,
    files: Vec<PromptFile>,
    declined: bool,
    message: Option<String>,
}

/// An answer gone into the turn under way, which Codex may yet sleep past: one it's `heard` and
/// worked on from isn't what it's sleeping on.
struct Answered {
    id: u64,
    text: String,
    files: Vec<PromptFile>,
    heard: bool,
}

/// What words tried again into a sleep are for, and what's left of them if none gets through.
enum Retried {
    /// An answer (none: a dismissal, which isn't kept).
    Answer(Option<Said>),
    /// Answers a sleep is told again, by their number.
    Retell(Vec<u64>),
}

/// Words a sleep turned down, tried again into it a while later.
struct Retry {
    sleep: u64,
    wait: Duration,
    at: Instant,
    text: String,
    files: Vec<PromptFile>,
    then: Retried,
}

enum Settled {
    /// A step weighed before it's taken: why it's refused, if it is, and whether you were asked.
    Weighed((u64, u64), io::Result<(Option<String>, bool)>),
    /// An answer to Codex's request, by its app-server and the line it came on.
    Request((u64, u64), Result<Value, RpcError>),
    /// A question's card: what you answered, or a dismissal.
    Card(String, io::Result<Answer>),
}

struct Actor {
    own_turns: crate::session::OwnTurns,
    shared: Arc<Shared>,
    relay: Option<ToolRelay>,
    holder: Holder,
    session: String,
    directory: PathBuf,
    state: VendorState,
    native: Option<String>,
    server: Option<Arc<Server>>,
    loaded: bool,
    loaded_with: Option<Loaded>,
    busy: Arc<AtomicBool>,
    current: Arc<Plain<Option<(String, String, String)>>>,
    handed: Arc<Plain<Vec<Arc<dyn TurnSink>>>>,
    active: Option<Active>,
    children: HashMap<String, ChildLane>,
    ending: crate::subagent::Ending<ChildCheckpoint>,
    /// Codex's asks under way, by app-server and the line each came on.
    asks: HashMap<(u64, u64), Ask>,
    replies: JoinSet<Settled>,
    /// The steps its hook asks about, and how many it has.
    weighs: mpsc::Receiver<crate::tool_relay::Weigh>,
    answering: super::weigh::Answering,
    weighed: u64,
    /// What you allowed before the step, until Codex has asked about it itself or the turn is over.
    allowed: Vec<crate::session::PermissionAsk>,
    cards: HashMap<String, Card>,
    /// Answers no native turn took as they came: the next starts with them.
    answers: Vec<Said>,
    turned_down: u32,
    declined_cards: HashSet<String>,
    deadline: Option<Instant>,
    closing: bool,
    /// Answers gone into the turn under way, for the first sleep that starts after them.
    answered: Vec<Answered>,
    /// Answers a sleep took from `answered` as it started, while it's told them again: one Codex
    /// takes meanwhile, as it was first sent, is heard.
    retelling: Vec<Answered>,
    /// Codex says each message it reads by the ID it went with (it has said one so).
    names_messages: bool,
    /// The sleep it's in (its number), which what goes in now ends.
    sleep: Option<u64>,
    sleeps: u64,
    /// Words tried again into a sleep.
    retries: Vec<Retry>,
    /// The commands it left running in background terminals.
    terminals: Terminals,
    /// When they're listed again.
    list_at: Option<Instant>,
    /// One was stopped: they're listed again now.
    relist: Arc<Notify>,
}

fn envelope(event: TurnEvent) -> EventEnvelope {
    EventEnvelope {
        position: None,
        delivery: Delivery::Live,
        event,
    }
}

fn billing(error: &Value) -> Option<TurnError> {
    let info = &error["codexErrorInfo"];
    let status = info["httpConnectionFailed"]["httpStatusCode"].as_u64()
        .or_else(|| error["httpStatusCode"].as_u64())
        .and_then(|status| u16::try_from(status).ok());
    TurnError::billing(info.as_str(), status, error["message"].as_str().unwrap_or_default())
}

fn failure(message: impl Into<String>) -> TurnError {
    TurnError {
        kind: "agent".into(),
        message: message.into(),
        status: None,
        limit: None,
    }
}

fn lost_connection() -> TurnError {
    TurnError {
        kind: "agent-connection-lost".into(),
        message: "Lost the connection to Codex. Its previous process may still be running, so the turn was not restarted.".into(),
        status: None,
        limit: None,
    }
}

impl Drop for Actor {
    fn drop(&mut self) {
        // Also on unwind, without unregistering a reader that already took our place.
        let mut routes = self.shared.routes();
        if routes
            .get(&self.session)
            .is_some_and(|route| Arc::ptr_eq(&route.busy, &self.busy))
        {
            routes.remove(&self.session);
            self.shared.note_activity();
        }
    }
}

impl Actor {
    async fn run(
        mut self,
        mut commands: mpsc::Receiver<Command>,
        mut events: mpsc::UnboundedReceiver<Event>,
    ) {
        while !self.closing {
            let timer = async {
                match self.deadline {
                    Some(at) => timer_fires::sleep_until(Timer::AgentTurnDeadline, at).await,
                    None => std::future::pending().await,
                }
            };
            let list_at = self.list_at;
            let listing = async {
                match list_at {
                    Some(at) => timer_fires::sleep_until(Timer::AgentTerminalList, at).await,
                    None => std::future::pending().await,
                }
            };
            let relist = self.relist.clone();
            let retry_at = self.retries.iter().map(|retry| retry.at).min();
            let retrying = async {
                match retry_at {
                    Some(at) => timer_fires::sleep_until(Timer::AgentTurnRetry, at).await,
                    None => std::future::pending().await,
                }
            };
            let result = tokio::select! {
                command = commands.recv() => match command {
                    Some(command) => self.command(command).await,
                    None => break,
                },
                Some(event) = events.recv() => self.event(event).await,
                Some(step) = self.weighs.recv() => { self.weigh(step); Ok(()) },
                Some(settled) = self.replies.join_next() => match settled {
                    Ok(settled) => self.settled(settled).await,
                    Err(_) => Ok(()),
                },
                () = timer => self.expired().await,
                () = listing => self.read_terminals(false).await,
                () = relist.notified() => self.read_terminals(true).await,
                () = retrying => self.retry().await,
            };
            if let Err(error) = result {
                eprintln!("Codex conversation {}: {error}", self.session);
            }
        }
    }

    fn route(&self) {
        let mut routes = self.shared.routes();
        if let Some(route) = routes.get_mut(&self.session) {
            route.native = self.native.clone();
            let server = self.server.as_ref().map(|server| server.id);
            if route.server != server {
                route.server = server;
                // The wait belonged to the old server even when the new
                // one happens to list the same work.
                route.background.send_replace(None);
            }
        }
        drop(routes);
        if let (Some(server), Some(parent), Some(known)) = (
            &self.server,
            &self.native,
            self.state.get("codexSubagents").and_then(Value::as_object),
        ) {
            for child in known.keys() {
                server.child_of(child, parent);
            }
        }
        self.shared.note_activity();
    }

    async fn command(&mut self, command: Command) -> io::Result<()> {
        match command {
            Command::RestoreIdle(saved, store, feed, owner, parent_active, reply) => {
                let result = self
                    .restore_idle(saved, store, feed, owner, parent_active)
                    .await;
                let _ = reply.send(result);
            }
            Command::Start(input, sink, reply) => {
                let result = self.start(*input, sink).await;
                let _ = reply.send(result);
            }
            Command::Steer(turn, prompt, reply) => {
                let result = self.steer(&turn, prompt, false).await;
                let _ = reply.send(result);
            }
            Command::ResumeRoutine(turn, prompt, reply) => {
                let result = self.steer(&turn, prompt, true).await;
                let _ = reply.send(result);
            }
            Command::Interrupt(turn, reply) => {
                let result = self.interrupt(&turn).await;
                let _ = reply.send(result);
            }
            Command::Resolve(receipt, reply) => {
                let _ = reply.send(self.resolve(receipt).await);
            }
            Command::Has(message, reply) => {
                let _ = reply.send(self.has(&message).await);
            }
            Command::ChildStop(child, reply) => {
                let stop = if let Some((native, lane)) = self
                    .children
                    .iter()
                    .find(|(_, lane)| lane.handle.id() == child)
                    && let Some(turn) = lane.turn_id.as_ref()
                    && let Some(server) = self.server.as_ref().filter(|server| !server.closed())
                {
                    server
                        .rpc
                        .request(
                            "turn/interrupt",
                            Some(json!({"threadId":native,"turnId":turn})),
                            Some(STOP),
                        )
                        .await
                        .is_ok()
                } else {
                    false
                };
                let _ = reply.send(Ok(stop));
            }
            Command::ChildRoute(child, answer, reply) => {
                let native = self
                    .state
                    .get("codexSubagents")
                    .and_then(Value::as_object)
                    .and_then(|map| {
                        map.iter().find_map(|(native, value)| {
                            let known = serde_json::from_value::<KnownSpawn>(value.clone()).ok()?;
                            (known.session_id == child && known.accepts(answer))
                                .then(|| native.clone())
                        })
                    });
                let _ = reply.send(Ok(native));
            }
            Command::ChildPrompt(native, prompt, resume, reply) => {
                // A direct child prompt can use a cached (retired) server too.
                self.shared.set_busy(&self.busy, true);
                let result = self.child_prompt(&native, prompt, resume).await;
                self.set_busy();
                let _ = reply.send(result);
            }
            Command::PrepareChildren(reply) => {
                self.note_background().await;
                let _ = reply.send(Ok(()));
            }
            Command::Handover(reply) => {
                // The next resident goes on with the turn: this one answers nothing more of it.
                let mut result = Ok(());
                for (_, child) in self.children.drain() {
                    if let Err(error) = child.handle.detach().await {
                        result = Err(error);
                    }
                }
                if let Some(active) = self.active.take() {
                    lock(&self.handed).push(active.sink);
                }
                for (_, ask) in self.asks.drain() {
                    ask.task.abort();
                }
                self.closing = true;
                let _ = reply.send(result);
            }
            Command::LetGo(note, reply) => {
                let result = self.let_go(note).await;
                let _ = reply.send(result);
            }
            Command::Close(signed_out, reply) => {
                let _used = self.shared.using();
                self.shared.set_busy(&self.busy, true);
                // Its account signed out (Codex stopped under it), or removed, or the box
                // stopping (the turn ends as stopped, without Stop).
                self.closing = true;
                if self.active.is_some() {
                    self.stop_native().await?;
                    let outcome = if signed_out {
                        Outcome::Failed(failure("Codex stopped."))
                    } else {
                        Outcome::Interrupted
                    };
                    self.finish(outcome).await?;
                }
                if let Some(server) = self.server.clone().filter(|server| !server.closed())
                    && let Some(native) = self.native.clone().filter(|_| self.loaded)
                {
                    let _ = server
                        .rpc
                        .request(
                            "thread/unsubscribe",
                            Some(json!({ "threadId": native })),
                            Some(STOP),
                        )
                        .await;
                }
                if let Some(relay) = &self.relay {
                    relay.drop_relayed(&self.session, self.holder);
                }
                self.terminals.reset();
                if let Some(server) = self.server.clone().filter(|server| !server.closed()) {
                    server.note_background(&self.session, None).await;
                }
                self.closing = true;
                let _ = reply.send(Ok(()));
            }
        }
        Ok(())
    }

    /// Loaded in the app-server now, with what it's given now: again when that changed.
    async fn ensure_thread(
        &mut self,
        model: &str,
        instructions: &str,
        bot: bool,
        sink: &Arc<dyn TurnSink>,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> io::Result<Arc<Server>> {
        let _used = self.shared.using();
        // A failed replacement startup must not borrow death proof from the
        // previous process. Keep only the server actually used by this attempt.
        if let Some(old) = self.server.as_ref().filter(|old| old.closed()) {
            // Retiring stops the holder asynchronously. Its rollout must
            // actually be free before a replacement resumes it.
            if !old.rpc.is_closed() && !old.rpc.ended(STOP).await {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "Codex is still stopping."));
            }
            self.server = None;
            self.loaded = false;
            self.terminals.reset();
            self.route();
        }
        let server = self.shared.server_cancellable(cancel).await?;
        if let Some(old) = self.server.as_ref().filter(|old| old.id != server.id && !old.closed()) {
            // The line waits before starting a turn. If credentials changed
            // during the start itself, never detach a newly busy thread.
            if self.terminals.keeps_working() || !self.children.is_empty() {
                return Err(stopped());
            }
            // Other threads can keep the old process alive.
            if self.loaded && let Some(native) = &self.native {
                old.rpc.request("thread/unsubscribe", Some(json!({"threadId": native})), Some(STOP)).await?;
                self.loaded = false;
            }
        }
        if self.server.as_ref().is_none_or(|old| old.id != server.id) {
            self.server = Some(server.clone());
            self.loaded = false;
            self.terminals.reset();
        }
        self.route();
        // The MCP servers Kuvo gives this thread, by name.
        let mut given = Map::new();
        let mut tools_key = None;
        let mut servers_key = String::new();
        if let Some(relay) = &self.relay {
            let wiring = Wiring { servers: true, brief: false };
            let wired = relay.wire(&self.session, self.holder, &self.directory, wiring).await?;
            tools_key = wired.tools_key().map(str::to_owned);
            servers_key = wired.servers_key;
            // Kuvo's own tools, as the engine's models have them (for this thread alone).
            if let Some(AgentTools { command, args, env, timeout, .. }) = wired.tools {
                let env: Map<String, Value> =
                    env_text(env).into_iter().map(|(name, value)| (name, json!(value))).collect();
                given.insert(
                    super::projection::TOOLS_SERVER.into(),
                    json!({ "command": command, "args": args_text(&args), "env": env, "tool_timeout_sec": timeout.as_secs_f64().ceil() as u64 }),
                );
            }
            // The computer's MCP servers, through the relay, which keeps their keys.
            for crate::tool_relay::RelayedServer { name, program } in wired.servers {
                given.insert(name, json!({
                    "command": program.command, "args": program.args, "env": program.env,
                    "tool_timeout_sec": program.timeout.as_secs_f64().ceil() as u64, "startup_timeout_sec": 120,
                }));
            }
        }
        // What the project would start by itself waits for the person's yes, asked about anew each
        // turn: a yes or a change counts from the next one.
        let project = codex_start::at_turn(&self.shared.program.home, &self.directory, &self.session, self.shared.program.codex_home(), given.clone()).await?;
        let instructions = [instructions, ASKING_WORDS, &project.instructions]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let compaction = Compaction::for_session(self.shared.program.home.root(), &self.session, bot);
        let subagents = sink.custom_subagents().await?;
        let home = self.shared.program.home.root().to_owned();
        let subagents = tokio::task::spawn_blocking(move || subagents.codex(&home))
            .await?
            .unwrap_or_default();
        let skill_set =
            crate::skills::for_turn(&self.shared.program.home, &self.directory, sink.as_ref()).await?;
        let (plugin, disabled_skills) = skill_set.codex_plugin(&self.shared.program.home).await?;
        let skills = plugin.map(|folder| folder.join("skills"));
        server.use_skills(skills.clone()).await?;
        // (An agent of Kuvo's counts before the project's of that name.)
        let mut config: Map<_, _> = given.into_iter().map(|(name, server)| (format!("mcp_servers.{name}"), server)).collect();
        config.extend(project.config.clone());
        config.extend(subagents.clone());
        // Codex caps this at 90% of the model window. Without it, Codex chooses its limit.
        if let Compaction::At(tokens) = compaction {
            config.insert("model_auto_compact_token_limit".into(), json!(tokens));
        }
        config.insert(
            "shell_environment_policy.set.OPENCODE_SESSION_ID".into(),
            json!(self.session),
        );
        // (Codex reads the person's shell profile, which may put OpenCode's own folder first.)
        #[cfg(unix)]
        if let Some(path) = crate::login_path::agent_path() {
            config.insert("shell_environment_policy.set.PATH".into(), json!(path));
        }
        // A bot has one memory, Kuvo's, whichever agent runs it: Codex's own memories are
        // off for its thread (neither used nor made from it), and only for bots.
        if bot {
            config.insert("features.memories".into(), json!(false));
            config.insert("memories.use_memories".into(), json!(false));
            config.insert("memories.generate_memories".into(), json!(false));
        }
        let ssh_socket = if let Some(process) = server.holder_process.clone() {
            let home = self.shared.program.home.root();
            let registration = kuvo_store::vault_ssh::Registration::Thread {
                holder: server.holder_id.clone(),
                process,
                session: self.session.clone(),
            };
            let socket = kuvo_store::vault_ssh::register(home, &registration).ok();
            if let Some(path) = &socket {
                kuvo_store::vault_ssh::ready(home, path).await;
                config.insert("shell_environment_policy.set.SSH_AUTH_SOCK".into(), json!(path));
            }
            socket
        } else { None };
        // (With no tools of Kuvo's there's no one its hook could ask.)
        let weighs = match tools_key.is_some() && sink.said().await? {
            true => server.weighs(&self.directory).await?,
            false => None,
        };
        if let Some(trust) = &weighs {
            config.insert("hooks.state".into(), trust.clone());
        }
        let loaded = Loaded {
            instructions: instructions.clone(),
            tools: tools_key,
            servers: servers_key,
            compaction: compaction.id(),
            subagents,
            ssh_socket,
            skills,
            disabled_skills,
            bot,
            weighs,
            project,
        };
        if self.native.is_some()
            && self.loaded
            && self.loaded_with.as_ref() == Some(&loaded)
            && !self.state.contains_key(super::rewind::KEY)
        {
            return Ok(server);
        }
        // An already-loaded thread can keep its previous native configuration on resume.
        // Reload this thread alone, not its account's server or its other conversations.
        // A shared app-server can outlive the resident with idle threads still
        // loaded. They have no turn or background work in the holder inventory,
        // so their old tool keys were retired. Resume alone can ignore the new
        // configuration. Unsubscribe before the first resume on that server.
        let inherited = server.holder_generation > 1 && self.loaded_with.is_none();
        if (self.loaded || self.loaded_with.is_some() || inherited)
            && self.loaded_with.as_ref().is_none_or(|old| old.compaction != loaded.compaction || old.weighs != loaded.weighs || old.project != loaded.project)
            && let Some(native) = self.native.as_ref()
        {
            // Like a changed server setting, a thread with background work stays alive
            // until it can be reloaded without stopping that work.
            if self.terminals.keeps_working() || !self.children.is_empty() {
                return Ok(server);
            }
            server.rpc.request("thread/unsubscribe", Some(json!({"threadId": native})), Some(STOP)).await?;
            self.loaded = false;
        }
        if !loaded.disabled_skills.is_empty()
            || self.loaded_with.as_ref().is_some_and(|old| !old.disabled_skills.is_empty())
        {
            // A thread override replaces the native list, so keep Codex's own settings.
            let native = server.rpc
                .request("config/read", Some(json!({"includeLayers": false})), Some(LOAD))
                .await?;
            let mut rules = native["config"]["skills"]["config"]
                .as_array().cloned().unwrap_or_default();
            rules.extend(loaded.disabled_skills.iter().map(|path| json!({"path": path, "enabled": false})));
            config.insert("skills.config".into(), json!(rules));
        }
        let common = json!({
            "cwd": self.directory, "model": model, "developerInstructions": instructions, "config": config,
        });
        if let Some(native) = self.native.clone() {
            let mut resume = common.clone();
            resume["threadId"] = json!(native);
            resume["excludeTurns"] = json!(true);
            let resumed = match resume_thread(&server.rpc, resume.clone()).await {
                Ok(answer) => Some(answer),
                Err(Failure::Refused(error))
                    if error.message.to_lowercase().contains("archived")
                        || error.message.to_lowercase().contains("unarchive") =>
                {
                    let _ = server
                        .rpc
                        .request(
                            "thread/unarchive",
                            Some(json!({ "threadId": native })),
                            Some(LOAD),
                        )
                        .await;
                    Some(
                        server
                            .rpc
                            .request("thread/resume", Some(resume), Some(LOAD))
                            .await?,
                    )
                }
                // Gone (deleted, or another Codex's): a new thread, without what came before.
                Err(Failure::Refused(_)) => None,
                Err(error) => return Err(error.into()),
            };
            if let Some(answer) = resumed {
                if super::rewind::apply(
                    &server.rpc,
                    &native,
                    answer["thread"]["historyMode"] == "paginated",
                    &mut self.state,
                    sink.as_ref(),
                )
                .await?
                {
                    if remember_thread_effort(&mut self.state, &answer, model) {
                        sink.save_state(self.state.clone()).await?;
                        self.shared.account.thinking_changed();
                    }
                    self.loaded = true;
                    self.loaded_with = Some(loaded);
                    return Ok(server);
                }
                // There was no exact native cut. Don't let this thread take another turn.
                let _ = server
                    .rpc
                    .request(
                        "thread/unsubscribe",
                        Some(json!({"threadId": native})),
                        Some(STOP),
                    )
                    .await;
            }
        }
        let mut start = common;
        if loaded.project.trusted.is_some() {
            // (For a thread that may write, Codex notes the folder as trusted by itself. Each turn
            // says its own sandbox: `policy`.)
            start["sandbox"] = json!("read-only");
        }
        let started = server
            .rpc
            .request("thread/start", Some(start), Some(LOAD))
            .await?;
        let id = started["thread"]["id"]
            .as_str()
            .ok_or_else(|| io::Error::other("Codex didn't start a thread."))?
            .to_owned();
        if self.native.as_ref().is_some_and(|native| *native != id) {
            self.terminals.reset();
        }
        let mut saved = self.state.clone();
        saved.insert("codexThread".into(), json!(id));
        saved.remove(super::rewind::KEY);
        // A new thread has the instructions it's given now.
        saved.insert("codexTold".into(), json!(instructions));
        let effort_changed = remember_thread_effort(&mut saved, &started, model);
        sink.save_fresh_state(saved.clone()).await?;
        if effort_changed {
            self.shared.account.thinking_changed();
        }
        self.state = saved;
        self.native = Some(id.clone());
        self.route();
        self.loaded = true;
        self.loaded_with = Some(loaded);
        Ok(server)
    }

    async fn start(&mut self, input: TurnInput, sink: Arc<dyn TurnSink>) -> io::Result<()> {
        if self.active.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Codex is already answering.",
            ));
        }
        let start = TurnStart {
            provider: input.model.provider.clone(),
            model: input.model.id.clone(),
            effort: input.model.variant.clone(),
            plan: input.plan,
            approve_all: input.permissions == PermissionMode::ApproveAll,
            compact: matches!(input.kind, TurnKind::Compact { .. }),
            bot: input.bot,
        };
        if let TurnKind::Recover { note } = input.kind {
            return self.recover(input.id, note, start, sink).await;
        }
        let prompt = match input.kind {
            TurnKind::Prompt(prompt) => Some(prompt),
            TurnKind::Compact { .. } => None,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "This Codex turn requires a prompt.",
                ));
            }
        };
        self.turned_down = 0;
        self.answers.clear();
        self.shared.set_busy(&self.busy, true);
        let result = self
            .begin(
                input.id,
                prompt,
                start,
                input.instructions,
                sink,
                &input.start_cancel,
            )
            .await;
        if let Err(error) = result {
            self.set_busy();
            return Err(if error.kind() == io::ErrorKind::ConnectionAborted
                && self.server.as_ref().is_some_and(|server| server.rpc.confirmed_gone())
            {
                crate::session::process_lost(error)
            } else {
                error
            });
        }
        Ok(())
    }

    async fn begin(
        &mut self,
        id: String,
        prompt: Option<Prompt>,
        start: TurnStart,
        instructions: String,
        sink: Arc<dyn TurnSink>,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> io::Result<()> {
        let previous = self.native.clone();
        self.ensure_thread(&start.model, &instructions, start.bot, &sink, cancel)
            .await?;
        let mut prompt = prompt;
        if let Some(prompt) = &mut prompt {
            sink.handover(&prompt.id, previous.is_none() || previous != self.native)
                .await?
                .apply(prompt);
        }
        let mut active = Active {
            id: id.clone(),
            sink,
            lane: Lane::new(&id, &start.model, start.compact),
            spawning: Vec::new(),
            input: start,
            turn: None,
            from: None,
            between: false,
            routine_window: None,
            routine: false,
            replay_cards: HashSet::new(),
            legacy_cards: false,
            stopping: false,
            stopped_asking: false,
            billing: None,
            problem: None,
            limit: None,
            took_prompt: false,
            told: None,
        };
        let message = prompt.map(|mut prompt| {
            // A thread it goes on with keeps the instructions it started with: what changed is
            // said ahead of the message, once.
            let loaded = self
                .loaded_with
                .as_ref()
                .map(|loaded| loaded.instructions.clone())
                .unwrap_or_default();
            if let Some(note) =
                instructions_note(self.state.get("codexTold").and_then(Value::as_str), &loaded)
            {
                prompt.text = format!("{note}\n\n{}", prompt.text);
                active.told = Some(loaded);
            }
            prompt
        });
        self.active = Some(active);
        // Retire the previous turn's stop offer even if this turn has
        // no terminal events and leaves the same processes running.
        self.set_busy();
        self.native_turn(message.map(|prompt| (prompt.text, prompt.files, Some(prompt.id))), Vec::new(), false)
            .await
    }

    /// A native turn of the turn under way: with your message, an answer, or a summary. `reads`:
    /// the messages sent during that turn that this one begins with.
    async fn native_turn(
        &mut self,
        message: Option<(String, Vec<PromptFile>, Option<String>)>,
        reads: Vec<String>,
        routine: bool,
    ) -> io::Result<()> {
        let server = self.server.clone().ok_or_else(stopped)?;
        let native = self.native.clone().ok_or_else(stopped)?;
        // (Each native turn its own: what went into the last isn't this one's to tell again.)
        self.answered.clear();
        self.woke_up();
        let active = self.active.as_mut().ok_or_else(stopped)?;
        active.turn = None;
        active.between = false;
        active.routine_window = None;
        active.routine = routine;
        let start = active.input.clone();
        let continuation = message
            .as_ref()
            .and_then(|(_, _, id)| id.as_ref())
            .filter(|_| !reads.is_empty())
            .cloned();
        let request = match message {
            None => ("thread/compact/start", json!({ "threadId": native })),
            Some((text, files, message)) => {
                // (After a message sent meanwhile, its step begins once Codex has that.)
                if reads.is_empty() {
                    active.lane.start_step();
                }
                let mut params = json!({
                    "threadId": native, "input": codex_input(&text, &files), "cwd": self.directory,
                    "model": start.model, "summary": "detailed", "approvalsReviewer": "user",
                    "collaborationMode": {"mode": if start.plan { "plan" } else { "default" }, "settings": {
                        "model": start.model, "reasoning_effort": start.effort, "developer_instructions": null,
                    }},
                });
                if let Some(message) = message {
                    if reads.is_empty() {
                        active.lane.starts_with(&message);
                    }
                    params["clientUserMessageId"] = json!(message);
                }
                let (approval, sandbox) = policy(start.plan, start.approve_all);
                params["approvalPolicy"] = json!(approval);
                params["sandboxPolicy"] = sandbox;
                if let Some(effort) = &start.effort {
                    params["effort"] = json!(effort);
                }
                if let Some(tier) = self.service_tier(&start.model).await {
                    params["serviceTier"] = tier;
                }
                ("turn/start", params)
            }
        };
        if let (Some(native), Some(active)) = (&self.native, self.active.as_ref().filter(|active| !active.stopping)) {
            self.answering.answers(native, active.sink.clone());
        }
        let compact = request.0 == "thread/compact/start";
        let events = self
            .active
            .as_mut()
            .map(|active| active.lane.take())
            .unwrap_or_default();
        self.emit_all(events).await?;
        if !compact && let Some(active) = self.active.as_ref().filter(|a| !a.took_prompt)
            && let Err(error) = active.sink.sending().await
        {
            self.answering.none();
            self.active = None;
            return Err(error);
        }
        // Under its holder: where this turn's lines begin, for a resident taking it up.
        let from = server.rpc.seen();
        let mut turn_note = self.active.as_ref().filter(|_|!compact).map(|active|json!({
            "session":self.session,"from":from,"turn":active.id,
            "state":{"postedQuestions":!active.legacy_cards,"model":crate::session::ModelRef{provider:active.input.provider.clone(),id:active.input.model.clone(),variant:active.input.effort.clone()}}
        }));
        let previous = server.turn_note(&native);
        if !self.cards.is_empty() && let (Some(note), Some(old)) = (&mut turn_note, &previous) {
            // A handover must still replay the questions, even after this
            // continuation. Keep only their IDs alongside the native cursor.
            note["from"] = old["from"].clone();
            note["state"]["nativeFrom"] = json!(from);
            note["state"]["openCards"] = json!(self.cards.keys().collect::<Vec<_>>());
        }
        let answer = if let Some(note) = &turn_note {
            // Starting a new native turn to deliver a card answer changes the
            // replay boundary. Keep the old one until native acceptance is
            // known; otherwise a crash before turn/start would lose its card.
            let pending = continuation.as_ref().and_then(|message| {
                let mut prior = previous.clone()?;
                let mut pending = json!({"message":message,"from":from});
                if let Some(cards) = note["state"].get("openCards") {
                    pending["openCards"] = cards.clone();
                }
                prior["state"]["pendingAnswer"] = pending;
                Some(prior)
            });
            server.start_noted(&native, pending.unwrap_or_else(|| note.clone()), request.0, request.1, LOAD).await
        } else {
            server.rpc.request(request.0, Some(request.1), Some(LOAD)).await
        };
        match answer {
            Ok(result) => {
                if let Some(active) = self.active.as_mut() {
                    if let Some(model) = result["turn"]["model"]
                        .as_str()
                        .or_else(|| result["model"].as_str())
                    {
                        active.lane.note_reported_model(model);
                    }
                    if let Some(turn) = result["turn"]["id"].as_str() {
                        active.turn.get_or_insert_with(|| turn.to_owned());
                        active.took_prompt = true;
                        let turn = active.turn.clone().unwrap_or_default();
                        *lock(&self.current) =
                            Some((native.clone(), turn.clone(), server.answer_source()));
                        if let Some(mut note) = turn_note.take() {
                            note["state"]["codexTurn"] = json!(turn);
                            if !reads.is_empty() {
                                note["state"]["startsWith"] = json!(reads);
                            }
                            server.note_turn(&native, Some(note)).await;
                        }
                        if !reads.is_empty() {
                            for message in &reads {
                                active.lane.read(message);
                            }
                            active.lane.start_step();
                            for event in active.lane.take() {
                                active.sink.event(envelope(event)).await?;
                            }
                        }
                        if !compact {
                            // The native turn ID is positive evidence of
                            // start, unlike the display step opened earlier.
                            active.sink.event(envelope(TurnEvent::PromptStarted)).await?;
                        }
                    }
                }
                Ok(())
            }
            Err(error @ Failure::TookTooLong(_)) if routine => {
                // A late native start can still arrive. Keep both the card and
                // the uncertain receipt until we have evidence of acceptance.
                if let Some(active) = self.active.as_mut() {
                    active.lane.notice(error.to_string());
                }
                self.flush().await
            }
            Err(error @ Failure::Refused(_)) if routine => {
                // The news stays queued until the next turn. A refusal cannot
                // answer or dismiss the outstanding question.
                server.note_turn(&native, previous).await;
                if let Some(active) = self.active.as_mut() {
                    active.between = true;
                    active.lane.notice(error.to_string());
                    active.lane.end_step(None);
                }
                self.flush().await
            }
            Err(error) => {
                if !compact {
                    server.note_turn(&native, None).await;
                }
                if matches!(&error, Failure::Closed(_)) {
                    // The server can disappear before its turn/start answer arrives. Keep the
                    // attempt's completion on the same path as an exit during streamed output.
                    let outcome = if server.rpc.confirmed_gone_after_loss().await {
                        Outcome::AgentExited(Some(failure(error.to_string())))
                    } else {
                        Outcome::Failed(lost_connection())
                    };
                    return self.finish(outcome).await;
                }
                let first = self
                    .active
                    .as_ref()
                    .is_some_and(|active| !active.took_prompt);
                if first {
                    if let Some(active) = self.active.take()
                        && matches!(error, Failure::Refused(_))
                    {
                        active.sink.refused();
                    }
                    self.answering.none();
                    return Err(error.into());
                }
                self.finish(Outcome::Failed(failure(error.to_string())))
                    .await
            }
        }
    }

    /// The speed you picked for this account, as each turn starts: that speed where the model
    /// lists it, null for Standard, nothing where none was picked or Codex can't say.
    async fn service_tier(&self, model: &str) -> Option<Value> {
        let file = self.shared.program.home.root().join("box/models.json");
        let saved: Value = serde_json::from_slice(&tokio::fs::read(file).await.ok()?).ok()?;
        let picked = saved["speeds"]
            .as_object()?
            .get(&self.shared.program.provider)?
            .clone();
        let Some(picked) = picked.as_str() else {
            return picked.is_null().then_some(Value::Null);
        };
        let models = self.shared.account.models(&self.shared, false).await.ok()?;
        let listed = models.models.iter().find(|each| each.id == model)?;
        Some(if listed.speeds.iter().any(|speed| speed.id == picked) {
            json!(picked)
        } else {
            Value::Null
        })
    }

    /// A turn an earlier resident left under way in its held app-server: taken up as it is,
    /// sending nothing; what Codex said since it began comes again.
    async fn recover(
        &mut self,
        id: String,
        mut note: TurnNote,
        start: TurnStart,
        sink: Arc<dyn TurnSink>,
    ) -> io::Result<()> {
        let native = self
            .native
            .clone()
            .ok_or_else(|| io::Error::other("This conversation has no Codex thread."))?;
        let server = self
            .shared
            .for_turn(&native, &note.session)
            .await
            .ok_or_else(stopped)?;
        if self.server.as_ref().is_none_or(|old| old.id != server.id) {
            self.terminals.reset();
        }
        self.server = Some(server.clone());
        self.loaded = true;
        self.route();
        self.shared.set_busy(&self.busy, true);
        // A card's turn/start may have reached Codex just before this
        // resident died. Its own tagged user message identifies the new
        // native turn, even if the holder didn't get the new boundary yet.
        let pending = note.state.as_ref().and_then(|state| {
            let answer = &state["pendingAnswer"];
            Some((
                answer["message"].as_str()?.to_owned(),
                answer["from"].as_u64()?,
            ))
        });
        if let Some((message, from)) = pending {
            let history = server
                .rpc
                .request(
                    "thread/read",
                    Some(json!({"threadId":native,"includeTurns":true})),
                    Some(STOP),
                )
                .await;
            // An exit can already be behind the actual answer in our mailbox.
            let history = match history {
                Ok(history) => history,
                Err(_) if server.closed() => Value::Null,
                Err(error) => return Err(error.into()),
            };
            if let Some(turn) = answer_turn(&history["thread"], &message) {
                // The saved native turn already proves this request succeeded.
                note.request = None;
                if let Some(state) = note.state.as_mut().and_then(Value::as_object_mut) {
                    state.insert("codexTurn".into(), json!(turn));
                    state.insert("startsWith".into(), json!([message]));
                    let pending = state.remove("pendingAnswer").unwrap_or_default();
                    if let Some(cards) = pending.get("openCards") {
                        state.insert("openCards".into(), cards.clone());
                        state.insert("nativeFrom".into(), json!(from));
                    } else {
                        state.remove("openCards");
                        state.remove("nativeFrom");
                        note.from = from;
                    }
                }
                server
                    .note_turn(&native, Some(serde_json::to_value(&note)?))
                    .await;
            }
        }
        let turn = note
            .state
            .as_ref()
            .and_then(|state| state["codexTurn"].as_str())
            .map(str::to_owned);
        if let Some(turn) = &turn {
            *lock(&self.current) = Some((native.clone(), turn.clone(), server.answer_source()));
        }
        let mut lane = Lane::new(&id, &start.model, false);
        // turn/start proves these messages were read even when Codex never echoes them.
        // Replay that boundary before opening the continuation's first step.
        if let Some(messages) = note.state.as_ref().and_then(|s| s["startsWith"].as_array()) {
            for (i, message) in messages.iter().filter_map(Value::as_str).enumerate() {
                lane.starts_with(message);
                let read = if i == 0 { MessageRead::ReplayStart } else { MessageRead::Now };
                sink.event(EventEnvelope {
                    position: None,
                    delivery: Delivery::Replay,
                    event: TurnEvent::Message { id: message.into(), read },
                }).await?;
            }
        }
        lane.start_step();
        let events = lane.take();
        self.active = Some(Active {
            id,
            sink,
            lane,
            spawning: Vec::new(),
            input: start,
            turn,
            from: Some(note.state.as_ref().and_then(|s| s["nativeFrom"].as_u64()).unwrap_or(note.from)),
            legacy_cards: !note.state.as_ref().is_some_and(|s| s["postedQuestions"] == true),
            replay_cards: note.state.as_ref().and_then(|s| s["openCards"].as_array())
                .into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect(),
            between: false,
            routine_window: None,
            routine: note.state.as_ref().is_some_and(|s| s["openCards"].is_array()),
            stopping: false,
            stopped_asking: false,
            billing: None,
            problem: None,
            limit: None,
            took_prompt: true,
            told: None,
        });
        self.set_busy();
        self.emit_all(events).await?;
        self.shared.listen(server.id, &self.session);
        Ok(())
    }

    async fn let_go(&mut self, note: TurnNote) -> io::Result<()> {
        let Some(native) = self.native.clone() else {
            return Ok(());
        };
        let Some(server) = self.shared.for_turn(&native, &note.session).await else {
            return Ok(());
        };
        self.shared.discard_mail(server.id, &self.session).await;
        server.note_turn(&native, None).await;
        if let Some(turn) = note
            .state
            .as_ref()
            .and_then(|state| state["codexTurn"].as_str())
        {
            let _ = server
                .rpc
                .request(
                    "turn/interrupt",
                    Some(json!({ "threadId": native, "turnId": turn })),
                    Some(STEER),
                )
                .await;
        }
        Ok(())
    }

    async fn emit_all(&mut self, events: Vec<TurnEvent>) -> io::Result<()> {
        let Some(sink) = self.active.as_ref().map(|active| active.sink.clone()) else {
            return Ok(());
        };
        for event in events {
            sink.event(envelope(event)).await?;
        }
        Ok(())
    }

    async fn flush(&mut self) -> io::Result<()> {
        let events = self
            .active
            .as_mut()
            .map(|active| active.lane.take())
            .unwrap_or_default();
        self.emit_all(events).await
    }

    async fn event(&mut self, event: Event) -> io::Result<()> {
        match event {
            Event::Gap => self.emit_all(vec![TurnEvent::ReplayGap]).await,
            Event::StartAnswer { server, request, answer } => {
                self.recovered_start(server, request, answer).await
            }
            Event::Stopped { server, gap } => {
                if self
                    .server
                    .as_ref()
                    .is_none_or(|current| current.id != server)
                {
                    return Ok(());
                }
                let gone = match self.server.as_ref() {
                    Some(server) if self.active.is_some() => server.rpc.confirmed_gone_after_loss().await,
                    _ => false,
                };
                self.loaded = false;
                self.server = None;
                self.terminals.reset();
                for (_, child) in self.children.drain() {
                    child.handle.finish(Outcome::Interrupted).await?;
                }
                self.set_busy();
                self.route();
                if self.active.as_ref().is_some_and(|active| active.stopping) {
                    return self.finish(Outcome::Interrupted).await;
                }
                if let Some(active) = &self.active {
                    let why = active
                        .problem
                        .clone()
                        .or(gap)
                        .unwrap_or_else(|| "Codex stopped.".into());
                    let outcome = if gone {
                        Outcome::AgentExited(Some(failure(why)))
                    } else {
                        Outcome::Failed(lost_connection())
                    };
                    return self.finish(outcome).await;
                }
                Ok(())
            }
            Event::Request {
                server,
                id,
                method,
                params,
                sequence,
            } => self.request(server, id, method, params, sequence).await,
            Event::Notification {
                server,
                method,
                params,
                sequence,
                sign_in,
            } => {
                if self
                    .server
                    .as_ref()
                    .is_some_and(|current| current.id != server)
                    && method != "serverRequest/resolved"
                {
                    return Ok(());
                }
                self.notification(&method, &params, sequence, sign_in).await
            }
        }
    }

    /// The holder can have the reply even when the resident that asked
    /// never got to save the native turn. Recheck ownership in the actor
    /// in case another turn started after the server routed this line.
    async fn recovered_start(&mut self, source: u64, request: Value, answer: Result<Value, RpcError>) -> io::Result<()> {
        let Some(server) = self.server.clone().filter(|s| s.id == source) else { return Ok(()) };
        let (Some(native), Some(active)) = (self.native.clone(), self.active.as_mut()) else { return Ok(()) };
        let Some(mut note) = server.turn_note(&native).filter(|note|
            note.get("request") == Some(&request) && note["turn"] == active.id)
        else { return Ok(()) };
        note.as_object_mut().expect("turn note").remove("request");
        let continuation = note["state"].get("pendingAnswer").is_some();
        match answer {
            Err(error) if continuation => {
                // A refused follow-up leaves the earlier question open.
                note["state"].as_object_mut().expect("pending answer").remove("pendingAnswer");
                active.between = true;
                active.lane.notice(error.message);
                active.lane.end_step(None);
                server.note_turn(&native, Some(note)).await;
                self.flush().await
            }
            Err(error) => {
                active.took_prompt = false;
                active.sink.refused();
                self.finish(Outcome::Failed(failure(error.message))).await
            }
            Ok(result) => {
                if let Some(id) = result["turn"]["id"].as_str() {
                    active.turn = Some(id.into());
                    active.took_prompt = true;
                    *lock(&self.current) = Some((native.clone(), id.into(), server.answer_source()));
                    note["state"]["codexTurn"] = json!(id);
                    active.sink.event(envelope(TurnEvent::PromptStarted)).await?;
                }
                server.note_turn(&native, Some(note)).await;
                Ok(())
            }
        }
    }

    async fn request(
        &mut self,
        server: Arc<Server>,
        id: Value,
        method: String,
        params: Value,
        sequence: u64,
    ) -> io::Result<()> {
        let key = (server.id, sequence);
        // (The same line again, as it's taken up from its holder: the one ask.)
        if self.asks.contains_key(&key) {
            return Ok(());
        }
        // Its number given to another ask: the earlier one is over, and no answer to it may
        // reach this one.
        self.withdraw(|(on, _), ask| *on == server.id && ask.request == id)
            .await?;
        let item = params["itemId"].as_str().unwrap_or_default();
        let child = params["threadId"]
            .as_str()
            .filter(|native| self.native.as_deref() != Some(*native));
        let (sink, changes, planning) = if let Some(native) = child {
            let Some(lane) = self.children.get(native) else {
                server
                    .rpc
                    .answer(Asked { id, sequence }, asks::unasked(&method))
                    .await;
                return Ok(());
            };
            let Some(sink) = lane.handle.direct_asks() else {
                server
                    .rpc
                    .answer(Asked { id, sequence }, asks::unasked(&method))
                    .await;
                return Ok(());
            };
            (
                sink,
                lane.lane.changes.get(item).cloned().unwrap_or_default(),
                false,
            )
        } else {
            let Some(active) = self.active.as_ref().filter(|active| !active.stopping) else {
                server
                    .rpc
                    .answer(Asked { id, sequence }, asks::unasked(&method))
                    .await;
                return Ok(());
            };
            let sink: Arc<dyn crate::session::AskSink> = active.sink.clone();
            (
                sink,
                active.lane.changes.get(item).cloned().unwrap_or_default(),
                active.input.plan,
            )
        };
        if let Some(at) = self.allowed.iter().position(|step| super::weigh::same(step, &method, &params)) {
            self.allowed.remove(at);
            server.rpc.answer(Asked { id, sequence }, Ok(json!({"decision": "accept"}))).await;
            return Ok(());
        }
        let owner = child.map(str::to_owned);
        // Stable across residents, including a child that outlives the parent.
        let stable = server.ask_name(sequence);
        let task = self.replies.spawn({
            let stable = stable.clone();
            let sink = sink.clone();
            async move {
                let answer = asks::answer(sink, stable, &method, params, changes, planning).await;
                Settled::Request(key, answer)
            }
        });
        self.asks.insert(
            key,
            Ask {
                request: id,
                child: owner,
                sink,
                stable,
                task,
                weigh: None,
            },
        );
        Ok(())
    }

    /// Answers its hook about a step it's about to take, by what you said yourself: Codex asks about
    /// the rest on its own.
    fn weigh(&mut self, step: crate::tool_relay::Weigh) {
        let ask = super::weigh::ask(&step.params);
        let child = step.params["_meta"]["threadId"].as_str().filter(|native| self.native.as_deref() != Some(*native));
        // (A subagent's first step can come before Codex says there is one: by the turn's then.)
        let theirs = child.and_then(|native| Some((native.to_owned(), self.children.get(native)?.handle.direct_asks()?)));
        let (child, sink) = match (theirs, &self.active) {
            (Some((native, sink)), _) => (Some(native), sink),
            (None, Some(active)) if active.stopping => {
                let _ = step.answer.send(Some("Kuvo stopped this.".into()));
                return;
            }
            (None, Some(active)) => (None, active.sink.clone() as Arc<dyn crate::session::AskSink>),
            // (A turn an earlier resident left, not taken up yet: it's asked again in a moment.)
            (None, None) => return,
        };
        if let Some(thread) = step.params["_meta"]["threadId"].as_str() {
            self.answering.answers(thread, sink.clone());
        }
        self.weighed += 1;
        let key = (WEIGHED, self.weighed);
        let task = self.replies.spawn({
            let (ask, sink) = (ask.clone(), sink.clone());
            async move {
                let refused = |why: Option<String>| Some(why.unwrap_or_else(|| crate::permissions::NOT_ALLOWED.into()));
                let answer = async {
                    Ok(match sink.by_what_you_said(ask.clone()).await? {
                        Preflight::NoOverride => (None, false),
                        Preflight::Deny => (refused(None), false),
                        Preflight::PathRefused => (Some(kuvo_os::given_path::REFUSAL.into()), false),
                        Preflight::Ask => {
                            let reply = sink.permission(ask).await?;
                            let why = (reply.decision == Decision::Reject)
                                .then(|| reply.words().map(str::to_owned).unwrap_or_else(|| "The user declined this.".into()));
                            (why, true)
                        }
                    })
                };
                Settled::Weighed(key, answer.await)
            }
        });
        let stable = ask.id.clone();
        self.asks.insert(key, Ask { request: Value::Null, child, sink, stable, task, weigh: Some((ask, step.answer)) });
    }

    /// Shows a step that was refused before it was taken, in the conversation it's of.
    async fn refused(&mut self, child: Option<&str>, ask: &crate::session::PermissionAsk, why: &str) -> io::Result<()> {
        if let Some(child) = child.and_then(|native| self.children.get_mut(native)) {
            child.lane.tool_refused(ask, why);
            for event in child.lane.take() {
                child.handle.event(event).await?;
            }
            return Ok(());
        }
        if let Some(active) = self.active.as_mut() {
            active.lane.tool_refused(ask, why);
        }
        self.flush().await
    }

    /// Takes back the asks under way that `over` names, unanswered.
    async fn withdraw(&mut self, over: impl Fn(&(u64, u64), &Ask) -> bool) -> io::Result<()> {
        let over: Vec<_> = self
            .asks
            .iter()
            .filter(|(key, ask)| over(key, ask))
            .map(|(key, _)| *key)
            .collect();
        for key in over {
            if let Some(ask) = self.asks.remove(&key) {
                ask.task.abort();
                ask.sink.cancel_ask(&ask.stable).await?;
            }
        }
        Ok(())
    }

    async fn settled(&mut self, settled: Settled) -> io::Result<()> {
        match settled {
            Settled::Weighed(key, answer) => {
                let Some(Ask { weigh: Some((ask, hook)), child, .. }) = self.asks.remove(&key) else {
                    return Ok(());
                };
                match answer {
                    Ok((why, asked)) => {
                        match &why {
                            Some(why) => self.refused(child.as_deref(), &ask, why).await?,
                            None if asked => self.allowed.push(ask),
                            None => {}
                        }
                        let _ = hook.send(why);
                        Ok(())
                    }
                    // (The resident is going away: the hook asks the next one.)
                    Err(_) if self.closing => Ok(()),
                    Err(error) => {
                        let why = "Kuvo couldn't check this step against your settings.";
                        let shown = self.refused(child.as_deref(), &ask, why).await;
                        let _ = hook.send(Some(why.into()));
                        shown.and(Err(error))
                    }
                }
            }
            Settled::Request(key, answer) => {
                let Some(ask) = self.asks.remove(&key) else {
                    return Ok(());
                };
                // The resident going away: left unanswered for the next one, which asks again.
                if matches!(&answer, Err(error) if error.code == -32603 && self.closing) {
                    return Ok(());
                }
                if let Some(current) = self.server.clone().filter(|current| current.id == key.0) {
                    let asked = Asked {
                        id: ask.request,
                        sequence: key.1,
                    };
                    current.rpc.answer(asked, answer).await;
                }
                Ok(())
            }
            Settled::Card(stable, answer) => {
                if let Ok(Answer::Queued { message, .. }) = &answer {
                    // The resident's durable message line owns the delivery.
                    // Keep the internal card until the steer closes it (the
                    // published card has already gone). On replay an answer
                    // the native thread has taken must not hold the turn open.
                    let current = lock(&self.current).clone();
                    if self.cards.contains_key(&stable)
                        && self
                            .active
                            .as_ref()
                            .is_some_and(|active| active.from.is_some())
                        && let Some((thread, turn, holder)) = current
                    {
                        let receipt = SteerReceipt {
                            thread,
                            turn,
                            message: message.clone(),
                            holder: Some(holder),
                        };
                        if self.resolve(receipt).await? == Some(true) {
                            self.cards.remove(&stable);
                            if self.active.as_ref().is_some_and(|active| active.between) {
                                self.settle_between().await?;
                            }
                        }
                    }
                    return Ok(());
                }
                if self.cards.remove(&stable).is_none() {
                    return Ok(());
                }
                let said = match answer {
                    Ok(Answer::Submitted(values)) => Some(Said {
                        text: field_text(values.get("text")),
                        files: Vec::new(),
                        declined: false,
                        message: None,
                    }),
                    Ok(Answer::Dismissed {
                        reason: Some(words),
                    }) => Some(Said {
                        text: words,
                        files: Vec::new(),
                        declined: true,
                        message: None,
                    }),
                    _ => None,
                };
                self.deliver(said).await
            }
        }
    }

    /// What Codex hears of a question settled: into the turn under way, or kept for the next.
    async fn deliver(&mut self, said: Option<Said>) -> io::Result<()> {
        let Some(active) = self.active.as_mut() else {
            return Ok(());
        };
        if active.stopping {
            return Ok(());
        }
        // Turned down by its box and asking again and again, with no work in between: no more.
        if said.as_ref().is_some_and(|said| said.declined) {
            self.turned_down += 1;
            let limit = if active.between {
                TURNED_DOWN_TURNS
            } else {
                TURNED_DOWN_IN_TURN
            };
            if self.turned_down > limit {
                active.stopped_asking = true;
                self.answers.clear();
                if active.between {
                    return self.settle_between().await;
                }
                return self.stop_native().await;
            }
        }
        // Dismissed: a turn at work hears so rather than wait on it; one that's over just ends.
        let dismissed = said.is_none();
        let said = match said {
            Some(said) => said,
            None if active.between => return self.settle_between().await,
            None => Said {
                text: "The user dismissed this question without answering it. Don't wait for an answer.".into(),
                files: Vec::new(),
                declined: false,
                message: None,
            },
        };
        if !active.between && active.turn.is_some() {
            return self.steer_answer(said, dismissed).await;
        }
        // (A dismissal its turn didn't take isn't kept: there's nothing to tell a next turn.)
        if !dismissed {
            self.answers.push(said);
        }
        if self.active.as_ref().is_some_and(|active| active.between) {
            return self.settle_between().await;
        }
        Ok(())
    }

    /// An answer into the turn under way, which ends a sleep it's in; turned down while it sleeps,
    /// tried again into that sleep; otherwise kept, for when it goes on or for its next turn.
    async fn steer_answer(&mut self, said: Said, dismissed: bool) -> io::Result<()> {
        // (Noted first: a sleep that starts after it is told again. One under way, this ends.)
        let noted = self.sleep.is_none().then(|| {
            let id = self.next_answer();
            self.answered.push(Answered {
                id,
                text: said.text.clone(),
                files: said.files.clone(),
                heard: false,
            });
            id
        });
        if self.steer_in(&said.text, &said.files, said.message.as_deref()).await {
            return Ok(());
        }
        if let Some(id) = noted {
            self.answered.retain(|each| each.id != id);
        }
        let (text, files) = (said.text.clone(), said.files.clone());
        let then = Retried::Answer((!dismissed).then_some(said));
        self.retry_into_sleep(text, files, then);
        self.after_retries().await
    }

    fn next_answer(&mut self) -> u64 {
        self.sleeps += 1;
        self.sleeps
    }

    /// Turned down while it sleeps: nothing else would reach it, as it says nothing that could set
    /// off another try, so tried again for a while. With no sleep, what's left goes as it can.
    fn retry_into_sleep(&mut self, text: String, files: Vec<PromptFile>, then: Retried) {
        match self.sleep {
            Some(sleep) => self.retries.push(Retry {
                sleep,
                wait: STEER_AGAIN,
                at: Instant::now() + STEER_AGAIN,
                text,
                files,
                then,
            }),
            None => self.gave_up(then),
        }
    }

    /// Words no sleep took: an answer is kept, for when it goes on or for its next turn; of
    /// answers told again, one it heard waits for the next sleep, and one it never took is kept.
    fn gave_up(&mut self, then: Retried) {
        match then {
            Retried::Answer(Some(said)) => self.answers.push(said),
            Retried::Answer(None) => {}
            Retried::Retell(ids) => {
                let (said, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.retelling)
                    .into_iter()
                    .partition(|each| ids.contains(&each.id));
                self.retelling = rest;
                for each in said {
                    if each.heard {
                        self.answered.push(each);
                    } else {
                        self.answers.push(Said {
                            text: each.text,
                            files: each.files,
                            declined: false,
                            message: None,
                        });
                    }
                }
            }
        }
    }

    /// Words a sleep turned down, tried again: into the sleep they were for, or one that started as
    /// it ended; past the last try, or with no sleep left, given up.
    async fn retry(&mut self) -> io::Result<()> {
        let now = Instant::now();
        let (due, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.retries)
            .into_iter()
            .partition(|retry| retry.at <= now);
        self.retries = waiting;
        for mut retry in due {
            let going = self
                .active
                .as_ref()
                .is_some_and(|active| !active.stopping && !active.between && active.turn.is_some());
            if !going {
                self.gave_up(retry.then);
                continue;
            }
            if self.sleep != Some(retry.sleep) {
                match self.sleep {
                    Some(sleep) => {
                        retry.sleep = sleep;
                        retry.wait = STEER_AGAIN;
                        retry.at = Instant::now() + STEER_AGAIN;
                        self.retries.push(retry);
                    }
                    None => self.gave_up(retry.then),
                }
                continue;
            }
            let message = match &retry.then {
                Retried::Answer(Some(said)) => said.message.as_deref(),
                _ => None,
            };
            if self.steer_in(&retry.text, &retry.files, message).await {
                if let Retried::Retell(ids) = &retry.then {
                    self.retelling.retain(|each| !ids.contains(&each.id));
                }
                continue;
            }
            retry.wait *= 2;
            if retry.wait > STEER_AGAIN_LAST {
                self.gave_up(retry.then);
            } else {
                retry.at = Instant::now() + retry.wait;
                self.retries.push(retry);
            }
        }
        self.after_retries().await
    }

    /// With nothing more being tried, between native turns: settled, as questions are.
    async fn after_retries(&mut self) -> io::Result<()> {
        if self.retries.is_empty() && self.active.as_ref().is_some_and(|active| active.between) {
            return self.settle_between().await;
        }
        Ok(())
    }

    /// Its sleep is over (or its turn): words tried into it look, a breath later, for one that
    /// started in its place.
    fn woke_up(&mut self) {
        if let Some(sleep) = self.sleep.take() {
            let soon = Instant::now() + BREATH;
            for retry in self.retries.iter_mut().filter(|retry| retry.sleep == sleep) {
                retry.at = retry.at.min(soon);
            }
        }
    }

    /// What an item says of the answers in its turn.
    async fn answers_on_item(&mut self, method: &str, item: &Value) -> io::Result<()> {
        let kind = item["type"].as_str().unwrap_or_default();
        if kind == "sleep" && method == "item/completed" {
            self.woke_up();
        }
        if method != "item/started" {
            return Ok(());
        }
        let stopped = self
            .active
            .as_ref()
            .is_none_or(|active| active.stopping || active.between);
        match kind {
            "sleep" => {
                let sleep = self.next_answer();
                self.sleep = Some(sleep);
                // One that starts after its answer went in isn't cut short by it, as one under way
                // is, and the model may be sleeping on that question: told again once, which ends
                // the sleep. (Past that, it's a sleep of its own.)
                let said = std::mem::take(&mut self.answered);
                if !said.is_empty() && !stopped {
                    let words = said
                        .iter()
                        .map(|each| each.text.as_str())
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    let text = format!("{ANSWERED}\n\n{words}");
                    let ids: Vec<u64> = said.iter().map(|each| each.id).collect();
                    self.retelling.extend(said);
                    if self.steer_in(&text, &[], None).await {
                        self.retelling.retain(|each| !ids.contains(&each.id));
                    } else {
                        self.retry_into_sleep(text, Vec::new(), Retried::Retell(ids));
                    }
                }
            }
            "userMessage" => {
                // (Its words first: what it attached, Codex may be told of after them. One being
                // told again as a sleep started counts too: Codex may take it as first sent.)
                let text = item["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|part| part["type"] == "text")
                    .and_then(|part| part["text"].as_str());
                if let Some(text) = text
                    && let Some(each) = self
                        .retelling
                        .iter_mut()
                        .chain(self.answered.iter_mut())
                        .find(|each| !each.heard && text.starts_with(&each.text))
                {
                    each.heard = true;
                }
            }
            "commandExecution"
            | "fileChange"
            | "mcpToolCall"
            | "dynamicToolCall"
            | "webSearch"
            | "imageGeneration"
            | "imageView"
            | "collabAgentToolCall" => {
                self.turned_down = 0;
                // (Reasoning doesn't let it go: it's what comes before the sleep that needs ending.)
                self.answered.retain(|each| !each.heard);
            }
            _ => {}
        }
        // One its turn turned down a moment ago (as it compacted, say) goes in as it goes on.
        if !self.answers.is_empty() && !stopped {
            for said in std::mem::take(&mut self.answers) {
                self.steer_answer(said, false).await?;
            }
        }
        Ok(())
    }

    /// `text` into the native turn under way: a message's, or Kuvo's own words. Whether Codex
    /// took it.
    async fn steer_in(&mut self, text: &str, files: &[PromptFile], message: Option<&str>) -> bool {
        let (Some(server), Some(native), Some(turn)) = (
            self.server.clone(),
            self.native.clone(),
            self.active.as_ref().and_then(|active| active.turn.clone()),
        ) else {
            return false;
        };
        let mut params = json!({ "threadId": native, "input": codex_input(text, files), "expectedTurnId": turn });
        if let Some(message) = message {
            params["clientUserMessageId"] = json!(message);
        }
        let taken = server.rpc.request("turn/steer", Some(params), Some(STEER)).await.is_ok();
        if let Some(message) = message.filter(|_| taken) {
            let _ = self.took(message).await;
        }
        taken
    }

    /// Codex took a message into the turn under way. It says when it reads one by the ID it went
    /// with, unless it's from before it kept those.
    async fn took(&mut self, message: &str) -> io::Result<()> {
        let read = if self.names_messages { MessageRead::Later } else { MessageRead::AfterStep };
        self.emit_all(vec![TurnEvent::Message { id: message.to_owned(), read }]).await
    }

    /// Between native turns with questions open: once they're settled, an answer no turn took
    /// starts the next, and with none the turn is over.
    async fn settle_between(&mut self) -> io::Result<()> {
        if !self.cards.is_empty() && self.retries.is_empty() && self.answers.is_empty()
            && self.asks.values().all(|ask| ask.child.is_some())
            && let Some(active) = self.active.as_mut().filter(|a| a.between && !a.stopping)
        {
            let waiting = active.routine_window.get_or_insert_with(|| Arc::new(()));
            self.own_turns.between_turns(&self.session, waiting);
        }
        if !self.cards.is_empty() || !self.retries.is_empty() {
            return Ok(());
        }
        let stopped = self
            .active
            .as_ref()
            .is_some_and(|active| active.stopping || active.stopped_asking);
        if self.answers.is_empty() || stopped {
            return self.finish(Outcome::Succeeded).await;
        }
        let said = std::mem::take(&mut self.answers);
        let reads = said.iter().filter_map(|each| each.message.clone()).collect();
        let message = if said.len() == 1 {
            said[0].message.clone()
        } else {
            None
        };
        let text = said
            .iter()
            .map(|each| each.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        let files = said.into_iter().flat_map(|each| each.files).collect();
        self.native_turn(Some((text, files, message)), reads, false).await
    }

    async fn spawn_item(&mut self, method: &str, params: &Value, sequence: u64) -> io::Result<()> {
        let item = &params["item"];
        let Some(id) = item["id"].as_str() else {
            return Ok(());
        };
        let Some(active) = &mut self.active else {
            return Ok(());
        };
        if item["type"] == "collabAgentToolCall" && item["tool"] == "spawnAgent" {
            if !active.lane.has_tool(id) {
                active.lane.notification("item/started", params);
            }
            if !active.spawning.iter().any(|call| call == id)
                && !self
                    .children
                    .values()
                    .any(|child| child.call == id && child.parent_turn == active.id)
            {
                active.spawning.push(id.into());
            }
            if let Some(native) = item["receiverThreadIds"]
                .as_array()
                .and_then(|list| list.first())
                .and_then(Value::as_str)
            {
                self.link_spawned(native, Some(id), sequence).await?;
            }
        } else if item["type"] == "subAgentActivity" {
            let Some(native) = item["agentThreadId"].as_str() else {
                return Ok(());
            };
            match item["kind"].as_str() {
                Some("started") => {
                    if !active.lane.has_tool(id) {
                        active.lane.tool_start(
                            id,
                            "subagent",
                            json!({"description":agent_title(item["agentPath"].as_str()).unwrap_or_else(||"A spawned agent's task".into()),"background":true}),
                        );
                    }
                    self.link_spawned(native, Some(id), sequence).await?;
                    if let Some(model) = item["model"].as_str().filter(|model| !model.is_empty())
                        && let Some(child) = self.children.get(native)
                    {
                        child.handle.event(TurnEvent::RanOn(model.into())).await?;
                    }
                    if let Some(active) = &mut self.active {
                        active.lane.tool_succeeded(
                            id,
                            vec![crate::session::ToolOutput::Text("Started.".into())],
                            None,
                        );
                    }
                }
                Some("completed" | "interrupted") => {
                    let outcome = if item["kind"] == "completed" {
                        Outcome::Succeeded
                    } else {
                        Outcome::Interrupted
                    };
                    self.end_child(native, outcome).await?;
                }
                _ => {}
            }
        }
        let _ = method;
        Ok(())
    }

    async fn link_spawned(
        &mut self,
        native: &str,
        call: Option<&str>,
        sequence: u64,
    ) -> io::Result<()> {
        if let Some(child) = self.children.get(native) {
            if let Some(active) = self
                .active
                .as_mut()
                .filter(|active| active.id == child.parent_turn)
            {
                active.spawning.retain(|waiting| waiting != &child.call);
                active.lane.child_link(&child.call, child.handle.id());
            }
            return Ok(());
        }
        let Some(active) = &mut self.active else {
            return Ok(());
        };
        let Some(call) = call
            .map(str::to_owned)
            .or_else(|| active.spawning.first().cloned())
        else {
            return Ok(());
        };
        let previous = known_spawn(&self.state, native);
        if let Some(known) = &previous
            && active.from.is_none()
        {
            active.spawning.retain(|waiting| waiting != &call);
            active.lane.child_link(&call, &known.session_id);
            return Ok(());
        }
        let Some(input) = active.lane.tool_input(&call).cloned() else {
            return Ok(());
        };
        let model = crate::session::ModelRef {
            provider: active.input.provider.clone(),
            id: active.input.model.clone(),
            variant: active.input.effort.clone(),
        };
        let handle = active
            .sink
            .subagent(crate::subagent::Task {
                native_id: None,
                requested_model: None,
                call: call.clone(),
                title: input["description"]
                    .as_str()
                    .unwrap_or("A spawned agent's task")
                    .into(),
                prompt: input["prompt"].as_str().map(str::to_owned),
                agent: None,
                model,
                background: true,
                messages: child_messages(None),
            })
            .await?;
        active.spawning.retain(|waiting| waiting != &call);
        active.lane.child_link(&call, handle.id());
        let lane = Lane::new(handle.id(), &active.input.model, false);
        let known = previous.unwrap_or_else(|| KnownSpawn {
            call: call.clone(),
            title: input["description"]
                .as_str()
                .unwrap_or("A spawned agent's task")
                .into(),
            session_id: handle.id().into(),
            direct: None,
        });
        if remember_spawn(&mut self.state, native, known)? {
            active.sink.save_state(self.state.clone()).await?;
        }
        self.children.insert(
            native.into(),
            ChildLane {
                from: sequence.saturating_sub(1),
                call,
                parent_turn: active.id.clone(),
                turn_id: None,
                handle,
                lane,
            },
        );
        self.set_busy();
        Ok(())
    }

    async fn child_prompt(
        &mut self,
        native: &str,
        prompt: Prompt,
        resume: crate::subagent::ResumeChild,
    ) -> io::Result<ChildTook> {
        let Some(known) =
            known_spawn(&self.state, native).filter(|known| known.accepts(prompt.card_answer))
        else {
            return Ok(ChildTook::No);
        };
        let Some(parent) = self.native.clone() else {
            return Ok(ChildTook::No);
        };
        let _used = self.shared.using();
        let retained = self.server.clone().filter(|server| !server.closed());
        let busy =
            self.active.is_some() || !self.children.is_empty() || self.terminals.keeps_working();
        let current = self.shared.current().await;
        let server = match retained {
            Some(server)
                if busy
                    || current
                        .as_ref()
                        .is_some_and(|current| current.id == server.id) =>
            {
                server
            }
            // A quiet, retired server must not start another turn. A live
            // child or parent can still use the server it belongs to.
            _ => self.shared.server().await?,
        };
        self.server = Some(server.clone());
        self.route();
        server.child_of(native, &parent);
        // An answer goes once. One sent before (noted in the subagent's conversation) that wasn't
        // seen taken is looked up first; a first one goes straight.
        let answer = prompt.card_answer.is_some();
        let mut mark = SentAnswer {
            at: crate::turn_projection::now(),
            words: SentAnswer::digest(&prompt.text),
            client: prompt.id.clone(),
            turned_down: false,
        };
        let mut before = None;
        let earlier = match answer {
            true => resume.sent_answer(&prompt.id).await?,
            false => None,
        };
        if let Some(earlier) = &earlier {
            let doubting = mark.at < earlier.at.saturating_add(in_doubt_for());
            match self.heard_before(&server, native, &prompt.id).await {
                Heard::Before { words, running } => match running {
                    // (Its turn goes on as this resident follows it, or is over.)
                    Some(turn) if !self.children.contains_key(native) => {
                        before = Some((words, turn));
                    }
                    _ => return Ok(ChildTook::Before(words)),
                },
                // Codex turned it down and its thread hasn't it: it wasn't taken. (Its holder keeps
                // Codex's reply to the ID it went with, so these words go with another.)
                Heard::NotThere if earlier.turned_down => {
                    mark.client = next_client(&prompt.id, &earlier.client);
                }
                // No telling yet. The same words go again as they went: its holder sends one ID once.
                _ if doubting && earlier.words == mark.words => {
                    mark.client = earlier.client.clone();
                    mark.at = earlier.at;
                }
                _ if doubting => return Err(answer_in_doubt()),
                // No telling for too long: these words go, with an ID of their own (its holder may
                // keep the first one's reply, or wait on it, for good).
                _ => mark.client = next_client(&prompt.id, &earlier.client),
            }
        }
        if answer && before.is_none() {
            resume.note_sent_answer(&prompt.id, &mark).await?;
        }
        // Codex refusing a request it didn't take (by its holder's rule) leaves it untaken; anything
        // else leaves an answer in doubt.
        let untaken = |failure: Failure| {
            let (resume, mark, earlier, message) = (&resume, &mark, &earlier, &prompt.id);
            async move {
                if !answer {
                    return Ok(ChildTook::No);
                }
                let Failure::Refused(error) = failure else {
                    return Err(answer_in_doubt());
                };
                if (-32602..=-32600).contains(&error.code) {
                    // (Not this one: one sent before may still have been taken.)
                    match earlier {
                        Some(earlier) => resume.note_sent_answer(message, earlier).await?,
                        None => {
                            crate::subagent::forget_sent_answer(&resume.store, &resume.id, message)
                                .await
                        }
                    }
                    return Ok(ChildTook::No);
                }
                // (Codex answered: its thread will say whether it took it.)
                let refused = SentAnswer { turned_down: true, ..mark.clone() };
                resume.note_sent_answer(message, &refused).await?;
                Err(answer_in_doubt())
            }
        };
        let items = codex_input(&prompt.text, &prompt.files);
        if before.is_none()
            && let Some(turn) = self
                .children
                .get(native)
                .and_then(|child| child.turn_id.as_ref())
        {
            match server.rpc.request("turn/steer",Some(json!({"threadId":native,"expectedTurnId":turn,"input":items,"clientUserMessageId":mark.client})),Some(STEER)).await {
                Ok(_)=>{
                    if let Some(child) = self.children.get(native) {
                        let named = self.names_messages && mark.client == prompt.id;
                        let read = if named { MessageRead::Later } else { MessageRead::AfterStep };
                        child.handle.event(TurnEvent::Message { id: prompt.id.clone(), read }).await?;
                    }
                    return Ok(ChildTook::Later);
                }
                Err(Failure::Refused(_))=>{},
                Err(failure)=>return untaken(failure).await,
            }
        }
        let params = json!({"threadId":native,"input":items,"clientUserMessageId":mark.client});
        let from = server.rpc.seen();
        server.note_pending_replay(native, Some(from)).await;
        let result = async {
            let (turn, took) = match before {
                Some((words, turn)) => (Some(turn), ChildTook::Before(words)),
                None => {
                    let turn = match server
                        .rpc
                        .request("turn/start", Some(params.clone()), Some(STEER))
                        .await
                    {
                        Ok(reply) => reply,
                        Err(Failure::Refused(error)) => {
                            if server
                                .rpc
                                .request(
                                    "thread/resume",
                                    Some(json!({"threadId":native,"excludeTurns":true})),
                                    Some(LOAD),
                                )
                                .await
                                .is_err()
                            {
                                return untaken(Failure::Refused(error)).await;
                            }
                            match server
                                .rpc
                                .request("turn/start", Some(params), Some(STEER))
                                .await
                            {
                                Ok(reply) => reply,
                                Err(failure) => return untaken(failure).await,
                            }
                        }
                        Err(failure) => return untaken(failure).await,
                    };
                    (turn["turn"]["id"].as_str().map(str::to_owned), ChildTook::Now)
                }
            };
            if let Some(old) = self.children.remove(native) {
                old.handle.finish(Outcome::Succeeded).await?;
            }
            let handle = resume.start(prompt.id.clone()).await?;
            let model = resume
                .store
                .read(handle.id())
                .await?
                .and_then(|header| {
                    Value::Object(header.into_fields())["model"]["id"]
                        .as_str()
                        .map(str::to_owned)
                })
                .unwrap_or_default();
            let lane = Lane::new(handle.id(), &model, false);
            self.children.insert(
                native.into(),
                ChildLane {
                    from,
                    call: known.call,
                    parent_turn: self
                        .active
                        .as_ref()
                        .map(|active| active.id.clone())
                        .unwrap_or_default(),
                    turn_id: turn,
                    handle,
                    lane,
                },
            );
            self.note_background().await;
            self.set_busy();
            Ok(took)
        }
        .await;
        server.note_pending_replay(native, None).await;
        result
    }

    /// Its subagent works again: what its turns before took and never read goes into this one.
    async fn give_unread(&mut self, native: &str) -> io::Result<()> {
        let (Some(server), Some(child)) = (self.server.clone(), self.children.get(native)) else { return Ok(()) };
        let Some(turn) = child.turn_id.clone() else { return Ok(()) };
        for input in child.handle.unread(&turn).await? {
            let prompt = input.prompt();
            let text = format!("You didn't get to this message before your last turn ended:\n\n{}", prompt.text);
            let params = json!({"threadId":native,"expectedTurnId":turn,"input":codex_input(&text,&prompt.files),"clientUserMessageId":prompt.id});
            // (Not taken: its next turn is given it.)
            if server.rpc.request("turn/steer", Some(params), Some(STEER)).await.is_err() {
                break;
            }
            child.handle.given_again(&prompt.id, &turn).await?;
            if !self.names_messages {
                child.handle.event(TurnEvent::Message { id: prompt.id, read: MessageRead::AfterStep }).await?;
            }
        }
        Ok(())
    }

    /// What Codex's thread for its subagent `native` says of the answer `message` sent before.
    async fn heard_before(&self, server: &Server, native: &str, message: &str) -> Heard {
        match server
            .rpc
            .request(
                "thread/read",
                Some(json!({ "threadId": native, "includeTurns": true })),
                Some(STOP),
            )
            .await
        {
            Ok(read) => heard_in(&read["thread"], native, message),
            Err(_) => Heard::Unknown,
        }
    }
    async fn child_notification(
        &mut self,
        native: &str,
        method: &str,
        params: &Value,
        sequence: u64,
    ) -> io::Result<()> {
        if !self.children.contains_key(native)
            && method == "turn/started"
            && let Some(native_turn) = params["turn"]["id"].as_str()
            && let Some(known) = known_spawn(&self.state, native)
            && let Some(active) = self.active.as_ref()
        {
            let logical =
                crate::subagent::continued_turn(&known.session_id, &active.id, native_turn);
            let handle = active
                .sink
                .resume_subagent(&known.session_id, logical, true)
                .await?;
            let lane = Lane::new(handle.id(), &active.input.model, false);
            self.children.insert(
                native.into(),
                ChildLane {
                    from: sequence.saturating_sub(1),
                    call: known.call,
                    parent_turn: active.id.clone(),
                    turn_id: Some(native_turn.into()),
                    handle,
                    lane,
                },
            );
            self.set_busy();
        }
        let Some(child) = self.children.get_mut(native) else {
            return Ok(());
        };
        if sequence <= child.from {
            return Ok(());
        }
        if let Some(turn) = params["turn"]["id"]
            .as_str()
            .or_else(|| params["turnId"].as_str())
        {
            child.turn_id = Some(turn.into());
        }
        if let Some((item, questions)) = message_questions(method, params)
            && let Some(sink) = child.handle.direct_asks()
        {
            let card = question_card(format!("codex-question-{item}"), &questions);
            sink.post_question(card).await?;
        }
        if method == "turn/started" {
            child.lane.start_step();
        } else {
            child.lane.notification(method, params);
        }
        for event in child.lane.take() {
            child.handle.event(event).await?;
        }
        if method == "turn/started" {
            self.give_unread(native).await?;
        }
        if method == "turn/completed" {
            let outcome = match params["turn"]["status"].as_str() {
                Some("failed") => Outcome::Failed(failure(
                    params["turn"]["error"]["message"]
                        .as_str()
                        .unwrap_or("The agent stopped with an error."),
                )),
                Some("interrupted") => Outcome::Interrupted,
                _ => Outcome::Succeeded,
            };
            self.end_child(native, outcome).await?;
            self.note_background().await;
            self.set_busy();
        }
        Ok(())
    }

    async fn notification(
        &mut self,
        method: &str,
        params: &Value,
        sequence: u64,
        sign_in: Option<String>,
    ) -> io::Result<()> {
        if method == "thread/started" {
            if let Some(native) = params["thread"]["id"].as_str() {
                self.link_spawned(native, None, sequence).await?;
                if let Some(child) = self.children.get(native) {
                    let direct = params["thread"]["canAcceptDirectInput"].as_bool();
                    child.handle.messages(child_messages(direct)).await?;
                    if let Some(mut known) = known_spawn(&self.state, native) {
                        known.direct = direct;
                        if remember_spawn(&mut self.state, native, known)? {
                            if let Some(active) = &self.active {
                                active.sink.save_state(self.state.clone()).await?;
                            } else {
                                child
                                    .handle
                                    .save_parent_state(
                                        &self.session,
                                        &self.shared.program.provider,
                                        self.state.clone(),
                                    )
                                    .await?;
                            }
                        }
                    }
                }
            }
            return self.flush().await;
        }
        let thread = params["threadId"].as_str();
        if let Some(native) = thread.filter(|native| self.native.as_deref() != Some(*native)) {
            return self
                .child_notification(native, method, params, sequence)
                .await;
        }
        if thread.is_none_or(|thread| self.native.as_deref() == Some(thread)) {
            self.terminals.heard(method, params, sequence);
        }
        if method == "serverRequest/resolved" {
            // Codex settled an ask itself: its card goes.
            return self
                .withdraw(|_, ask| ask.request == params["requestId"])
                .await;
        }
        if method == "thread/closed" {
            self.loaded = false;
            return Ok(());
        }
        let Some(active) = self.active.as_mut() else {
            return Ok(());
        };
        // Taken up from its holder: what came before its own turn began isn't this turn's.
        let replay_card = active.from.is_some_and(|from| sequence <= from);
        if replay_card {
            let id = params["item"]["id"].as_str().unwrap_or("question");
            if method != "item/completed" || params["item"]["type"] != "agentMessage"
                || !active.replay_cards.remove(&format!("codex-question-{id}"))
            {
                return Ok(());
            }
        }
        let turn = params["turnId"]
            .as_str()
            .or_else(|| params["turn"]["id"].as_str());
        if !replay_card && let (Some(mine), Some(turn)) = (&active.turn, turn)
            && mine != turn
        {
            return Ok(());
        }
        if active.between && method != "turn/started" {
            return Ok(());
        }
        if let Some((item, titles)) = message_questions(method, params) {
            let already_heard = active.from.is_some()
                && thread.zip(turn).is_some_and(|(thread, turn)| {
                    self.server.as_ref().is_some_and(|server| {
                        server.settled_questions.contains(thread, turn, &item)
                    })
                });
            // (What it heard before asking this isn't what a sleep from here on is about.)
            self.answered.retain(|each| !each.heard);
            if !already_heard {
                self.ask(item, titles).await?;
            }
        }
        if replay_card { return Ok(()); }
        if params["item"]["type"] == "userMessage" && params["item"]["clientId"].is_string() {
            self.names_messages = true;
        }
        if matches!(method, "item/started" | "item/completed") {
            self.spawn_item(method, params, sequence).await?;
            self.answers_on_item(method, &params["item"]).await?;
        }
        let Some(active) = self.active.as_mut() else {
            return Ok(());
        };
        match method {
            "turn/started" => {
                if let Some(model) = params["turn"]["model"].as_str() {
                    active.lane.note_reported_model(model);
                }
                if let Some(turn) = params["turn"]["id"].as_str() {
                    if active.turn.is_none() {
                        active.sink.event(envelope(TurnEvent::PromptStarted)).await?;
                    }
                    active.turn.get_or_insert_with(|| turn.to_owned());
                    if let (Some(native), Some(server)) =
                        (self.native.clone(), self.server.as_ref())
                    {
                        *lock(&self.current) =
                            Some((native, turn.to_owned(), server.answer_source()));
                    }
                }
                active.between = false;
                active.routine_window = None;
                Ok(())
            }
            "thread/tokenUsage/updated" => {
                let window = params["tokenUsage"]["modelContextWindow"].as_u64();
                self.shared.account.note_context(&active.lane.model, window);
                active.lane.notification(method, params);
                self.flush().await
            }
            "error" => {
                let error = &params["error"];
                let retrying = params["willRetry"] == true;
                let limit = self.shared.account.limit_of(error, &active.input.model);
                let message = error["message"].as_str().filter(|text| !text.is_empty());
                if let Some(limit) = limit {
                    if retrying {
                        return Ok(());
                    }
                    active.limit = Some(limit);
                    active.problem = Some(
                        message
                            .unwrap_or("You've reached your Codex usage limit for now.")
                            .into(),
                    );
                    return Ok(());
                }
                if !retrying {
                    active.billing = billing(error);
                    active.problem = error["additionalDetails"]
                        .as_str()
                        .or(message)
                        .map(str::to_owned);
                } else {
                    let said = message.unwrap_or("the connection dropped");
                    active.lane.notice_once(
                        "retry",
                        format!("Codex hit a problem and is trying again: {said}."),
                    );
                }
                self.flush().await
            }
            "turn/completed" => self.turn_completed(params).await,
            "account/rateLimits/updated" => {
                // Where the plan's limits stand, for the account the turn runs on, under the
                // sign-in it was heard under.
                let windows = super::account::windows(&params["rateLimits"]);
                if windows.is_empty() || sign_in.is_none() {
                    return Ok(());
                }
                let event =
                    TurnEvent::PlanLimit(crate::session::PlanLimitReading { windows, sign_in });
                self.emit_all(vec![event]).await
            }
            _ => {
                active.lane.notification(method, params);
                self.flush().await
            }
        }
    }

    async fn turn_completed(&mut self, params: &Value) -> io::Result<()> {
        // Its sleep is over with it: what was being tried into it is kept, or given up.
        self.woke_up();
        let Some(active) = self.active.as_mut() else {
            return Ok(());
        };
        active.lane.close_plan();
        active.lane.end_step(None);
        // A question can outlive its native turn. Keep the holder checkpoint
        // until this Kuvo turn actually finishes or starts another native one.
        let status = params["turn"]["status"].as_str().unwrap_or_default();
        let error = &params["turn"]["error"];
        // A limit only when the turn didn't go through: one it got past on a retry doesn't count.
        let limit = match status {
            "failed" => active
                .limit
                .clone()
                .or_else(|| self.shared.account.limit_of(error, &active.input.model)),
            _ => None,
        };
        let message = error["message"].as_str().map(str::to_owned);
        let outcome = if status == "failed" && !active.stopping
            && let Some(refusal) = billing(error).or_else(|| active.billing.take())
        {
            Outcome::Failed(refusal)
        } else if let Some(limit) = limit.filter(|_| !active.stopping) {
            let message = active
                .problem
                .clone()
                .or(message)
                .unwrap_or_else(|| "You've reached your Codex usage limit for now.".into());
            Outcome::Failed(TurnError {
                kind: "limit".into(),
                message,
                status: None,
                limit: Some(limit),
            })
        } else if active.stopped_asking && !active.stopping {
            Outcome::Succeeded
        } else if active.stopping || status == "interrupted" {
            Outcome::Interrupted
        } else if status == "failed" {
            let message = message
                .or_else(|| active.problem.clone())
                .unwrap_or_else(|| "Codex stopped with an error.".into());
            Outcome::Failed(failure(message))
        } else {
            Outcome::Succeeded
        };
        if active.routine && !self.cards.is_empty() && !active.stopping
            && let Outcome::Failed(error) = &outcome
        {
            // This failure belongs to the news, not to the earlier question.
            // Leave the card answerable without retrying the failed turn.
            active.lane.notice(error.message.clone());
            active.problem = None;
            active.limit = None;
            active.between = true;
            active.turn = None;
            self.flush().await?;
            self.note_background().await;
            return Ok(());
        }
        // Its questions outlive the native turn that asked them: one still open is waited for, and
        // an answer no turn took starts the next.
        if matches!(outcome, Outcome::Succeeded)
            && !active.stopped_asking
            && (!self.cards.is_empty() || !self.answers.is_empty() || !self.retries.is_empty())
        {
            active.between = true;
            active.turn = None;
            // Keep the last native turn as the receipt's anchor: an answer
            // between native turns starts a new one under the same thread.
            self.flush().await?;
            self.note_background().await;
            // The outer turn still owns the async cards. Its replay cursor
            // is needed until their answers start a native turn or it ends.
            return self.settle_between().await;
        }
        self.finish(outcome).await
    }

    async fn finish(&mut self, outcome: Outcome) -> io::Result<()> {
        self.deadline = None;
        self.retries.clear();
        self.declined_cards.clear();
        self.answered.clear();
        self.allowed.clear();
        self.answering.none();
        self.retelling.clear();
        self.sleep = None;
        for (_, card) in self.cards.drain() {
            card.task.abort();
            if let Some(active) = &self.active {
                let _ = active.sink.cancel_ask(&card.stable).await;
            }
        }
        let parent_asks = self
            .asks
            .iter()
            .filter(|(_, ask)| ask.child.is_none())
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in parent_asks {
            if let Some(ask) = self.asks.remove(&key) {
                ask.task.abort();
                let _ = ask.sink.cancel_ask(&ask.stable).await;
            }
        }
        self.answers.clear();
        *lock(&self.current) = None;
        let Some(mut active) = self.active.take() else {
            self.set_busy();
            return Ok(());
        };
        if !matches!(outcome, Outcome::Succeeded) {
            let interrupted: Vec<_> = self
                .children
                .iter()
                .filter(|(_, child)| child.parent_turn == active.id)
                .map(|(native, _)| native.clone())
                .collect();
            for native in interrupted {
                self.end_child(&native, Outcome::Interrupted).await?;
            }
        }
        self.note_background().await;
        // What it left running, said before its turn's end.
        if !self.closing {
            self.read_terminals(true).await?;
        }
        self.set_busy();
        let mut events = active.lane.take();
        // What changed in its instructions was said with its message: told, once it took it.
        if let Some(told) = active.told.take()
            && (active.took_prompt || !matches!(outcome, Outcome::Failed(_)))
        {
            self.state.insert("codexTold".into(), json!(told));
            active.sink.save_state(self.state.clone()).await?;
        }
        events.push(TurnEvent::Finished(TurnResult {
            outcome,
            took_prompt: active.took_prompt,
            missed: Vec::new(),
        }));
        for event in events {
            active.sink.event(envelope(event)).await?;
        }
        if let (Some(server), Some(native)) = (&self.server, &self.native)
            && !server.closed()
        {
            server.note_turn(native, None).await;
        }
        Ok(())
    }

    /// A question Codex asked (its request_user_input_async), put to you as it's asked: its tool
    /// returns at once, and the answer goes into its turn, or starts the next.
    async fn ask(&mut self, item: String, questions: Questions) -> io::Result<()> {
        let Some(active) = &self.active else { return Ok(()) };
        let sink = active.sink.clone();
        let stable = format!("codex-question-{item}");
        if self.cards.contains_key(&stable) {
            return Ok(());
        }
        let ask = question_card(stable.clone(), &questions);
        if !active.legacy_cards {
            sink.post_question(ask).await?;
            return Ok(());
        }
        let titles: Vec<String> = questions.into_iter().map(|(title, _)| title).collect();
        let task = self.replies.spawn({
            let stable = stable.clone();
            async move {
                let answer = sink.question(ask).await.map(|answer| match answer {
                    Answer::Submitted(values) if titles.len() > 1 => {
                        let mut joined = Map::new();
                        let text = titles
                            .iter()
                            .enumerate()
                            .map(|(index, title)| {
                                format!("{title}\n{}", field_text(values.get(&format!("q{index}"))))
                            })
                            .collect::<Vec<_>>()
                            .join("\n\n");
                        joined.insert("text".into(), json!(text));
                        Answer::Submitted(joined)
                    }
                    Answer::Submitted(values) => {
                        let mut joined = Map::new();
                        joined.insert("text".into(), json!(field_text(values.get("q0"))));
                        Answer::Submitted(joined)
                    }
                    other => other,
                });
                Settled::Card(stable, answer)
            }
        });
        self.cards.insert(
            stable.clone(),
            Card {
                task: task.clone(),
                stable,
            },
        );
        Ok(())
    }

    /// Your message, into the turn under way (Codex's turn/steer): it answers its questions too.
    async fn steer(&mut self, turn: &str, prompt: Prompt, routine: bool) -> io::Result<Steer> {
        let Some(active) = self.active.as_ref().filter(|active| active.id == turn) else {
            return Ok(Steer::Declined);
        };
        if active.stopping {
            return Ok(Steer::Declined);
        }
        if active.routine && !active.between && active.turn.is_none() {
            return Ok(Steer::Declined);
        }
        let between = active.between;
        let native_turn = active.turn.clone();
        let active_id = active.id.clone();
        // A person's answer can race the queue. Never steer routine news into
        // work in progress or let it take the ordinary message path that closes cards.
        if routine && (!between || active.routine_window.is_none() || self.cards.is_empty()
            || self.asks.values().any(|ask| ask.child.is_none())
            || !self.retries.is_empty() || !self.answers.is_empty() || prompt.card_answer.is_some())
        {
            return Ok(Steer::Declined);
        }
        let card_answer = !routine && prompt.id.starts_with("msg_ask_");
        let matching_card = card_answer
            .then(|| {
                self.cards
                    .keys()
                    .find(|stable| {
                        crate::live_asks::AskKey {
                            session: self.session.clone(),
                            turn: active_id.clone(),
                            id: (*stable).clone(),
                        }
                        .answer_message()
                        .as_deref()
                            == Some(prompt.id.as_str())
                    })
                    .cloned()
            })
            .flatten();
        let answers_cards = !prompt.synthetic && !self.cards.is_empty();
        if card_answer
            && prompt.card_answer == Some(CardAnswer::Dismissed)
            && self.declined_cards.insert(prompt.id.clone())
        {
            self.turned_down += 1;
            let limit = if between {
                TURNED_DOWN_TURNS
            } else {
                TURNED_DOWN_IN_TURN
            };
            if self.turned_down > limit {
                if let Some(active) = self.active.as_mut() {
                    active.stopped_asking = true;
                }
                self.answers.clear();
                if let Some(stable) = matching_card {
                    self.close_card(&stable).await;
                }
                // (Kuvo's to act on, and it did: Codex isn't told of it, now or later.)
                self.emit_all(vec![TurnEvent::Message { id: prompt.id, read: MessageRead::NextTurn }]).await?;
                if between {
                    self.settle_between().await?;
                } else {
                    self.stop_native().await?;
                }
                return Ok(Steer::Accepted);
            }
        }
        // Between native turns, waiting on its questions: your message is the answer, and starts
        // the next.
        if between || native_turn.is_none() {
            if (card_answer || routine) && between {
                if prompt.card_answer == Some(CardAnswer::DismissedWithoutReason) {
                    if let Some(stable) = matching_card {
                        self.close_card(&stable).await;
                    }
                    self.emit_all(vec![TurnEvent::Message { id: prompt.id, read: MessageRead::Now }]).await?;
                    self.settle_between().await?;
                    return Ok(Steer::Accepted);
                }
                // A durable card answer is itself a message. Don't claim
                // acceptance while only keeping its text in this actor's
                // volatile answers vector: start the native turn now.
                let current = lock(&self.current).clone();
                let Some((thread, prior, holder)) = current else {
                    return Ok(Steer::Declined);
                };
                let receipt = SteerReceipt {
                    thread,
                    turn: if routine { String::new() } else { prior.clone() },
                    message: prompt.id.clone(),
                    holder: Some(holder),
                };
                if let Some(stable) = matching_card {
                    self.close_card(&stable).await;
                }
                let reads = vec![prompt.id.clone()];
                self.native_turn(Some((prompt.text, prompt.files, Some(prompt.id))), reads, routine)
                    .await?;
                if routine && self.active.as_ref().is_some_and(|active| active.between) {
                    return Ok(Steer::Declined);
                }
                return Ok(
                    if self
                        .active
                        .as_ref()
                        .and_then(|active| active.turn.as_deref())
                        .is_some_and(|turn| turn != prior)
                    {
                        Steer::Accepted
                    } else {
                        Steer::InDoubt(receipt)
                    },
                );
            }
            if !answers_cards {
                return Ok(Steer::Declined);
            }
            self.close_cards().await;
            // (Only noted here, for the next native turn: with none, Codex never has it.)
            self.emit_all(vec![TurnEvent::Message { id: prompt.id.clone(), read: MessageRead::Later }]).await?;
            self.answers.push(Said {
                text: prompt.text,
                files: prompt.files,
                declined: false,
                message: Some(prompt.id),
            });
            if self.active.as_ref().is_some_and(|active| active.between) {
                self.settle_between().await?;
            }
            return Ok(Steer::Accepted);
        }
        let (Some(server), Some(native), Some(codex_turn)) =
            (self.server.clone(), self.native.clone(), native_turn)
        else {
            return Ok(Steer::Declined);
        };
        let receipt = SteerReceipt {
            thread: native.clone(),
            turn: codex_turn.clone(),
            message: prompt.id.clone(),
            holder: card_answer.then(|| server.answer_source()),
        };
        let params = json!({
            "threadId": native, "expectedTurnId": codex_turn, "clientUserMessageId": prompt.id,
            "input": codex_input(&prompt.text, &prompt.files),
        });
        match server
            .rpc
            .request("turn/steer", Some(params), Some(STEER))
            .await
        {
            Ok(_) => {
                let _ = self.took(&prompt.id).await;
                if card_answer {
                    if let Some(stable) = matching_card {
                        self.close_card(&stable).await;
                    }
                    // If Codex starts a sleep after the answer reached it,
                    // keep the existing one intentional reminder behaviour.
                    if self.sleep.is_none() {
                        let id = self.next_answer();
                        self.answered.push(Answered {
                            id,
                            text: prompt.text,
                            files: prompt.files,
                            heard: false,
                        });
                    }
                } else if answers_cards {
                    self.close_cards().await;
                }
                Ok(Steer::Accepted)
            }
            // Request validation happens before it runs: refused, it didn't take it.
            Err(Failure::Refused(error)) if (-32602..=-32600).contains(&error.code) => {
                Ok(Steer::Declined)
            }
            Err(_) => Ok(Steer::InDoubt(receipt)),
        }
    }

    /// A message you typed answers its open questions: their cards go, and it hears your words.
    async fn close_card(&mut self, stable: &str) {
        if let Some(card) = self.cards.remove(stable) {
            card.task.abort();
            if let Some(active) = &self.active {
                let _ = active.sink.cancel_ask(&card.stable).await;
            }
        }
    }

    async fn close_cards(&mut self) {
        for (_, card) in self.cards.drain() {
            card.task.abort();
            if let Some(active) = &self.active {
                let _ = active.sink.cancel_ask(&card.stable).await;
            }
        }
    }

    /// Its thread as Codex keeps it, with every turn.
    async fn read_thread(&mut self, native: &str) -> io::Result<(Arc<Server>, Value)> {
        let _used = self.shared.using();
        let server = match self.server.clone().filter(|server| !server.closed()) {
            Some(server) => server,
            None => self.shared.server().await?,
        };
        let answer = server
            .rpc
            .request(
                "thread/read",
                Some(json!({ "threadId": native, "includeTurns": true })),
                Some(STOP),
            )
            .await?;
        Ok((server, answer))
    }

    /// Whether the thread has the message with this client ID. One it doesn't have was never sent
    /// only where Codex says it keeps those IDs, and nothing runs in the thread.
    async fn has(&mut self, message: &str) -> io::Result<Option<bool>> {
        let Some(native) = self.native.clone() else {
            return Ok(Some(false));
        };
        let answer = match self.read_thread(&native).await {
            Ok((_, answer)) => answer,
            // (Its words for a thread without a first message.)
            Err(error) if error.to_string().contains("is not materialized yet") => return Ok(Some(false)),
            Err(error) => return Err(error),
        };
        let thread = &answer["thread"];
        if thread["id"].as_str() != Some(&native) {
            return Ok(None);
        }
        if answer_turn(thread, message).is_some() {
            return Ok(Some(true));
        }
        let turns = thread["turns"].as_array().map(Vec::as_slice).unwrap_or_default();
        let keeps_ids = turns.iter().flat_map(|turn| turn["items"].as_array().into_iter().flatten())
            .any(|item| item["type"] == "userMessage" && item["clientId"].is_string());
        // (An older Codex, without those IDs, would have a turn there.)
        let whole = turns.iter().all(|turn| (turn["itemsView"].is_null() || turn["itemsView"] == "full")
            && matches!(turn["status"].as_str(), Some("completed" | "interrupted" | "failed")));
        Ok((turns.is_empty() || keeps_ids && whole).then_some(false))
    }

    /// Whether Codex took a steered message: its thread keeps the message's client ID.
    async fn resolve(&mut self, receipt: SteerReceipt) -> io::Result<Option<bool>> {
        let (server, answer) = self.read_thread(&receipt.thread).await?;
        let thread = &answer["thread"];
        if thread["id"].as_str() != Some(&receipt.thread) {
            return Ok(None);
        }
        // A typed reply can also start a new native turn. Check its client ID
        // across the thread before treating the previous turn's end as refusal.
        if answer_turn(thread, &receipt.message).is_some() {
            return Ok(Some(true));
        }
        if receipt.turn.is_empty() {
            return Ok(None);
        }
        if receipt.message.starts_with("msg_ask_") {
            // thread/read crossed the holder's input fence: anything the
            // preceding controller could still write was handed off before
            // this request, or discarded with its fenced connection. The
            // same holder can distinguish never-sent from sent-but-unknown.
            if let Some((holder, generation)) = receipt
                .holder
                .as_deref()
                .and_then(|source| source.split_once(':'))
                && holder == server.holder_id
                && let Ok(generation) = generation.parse::<u64>()
                && let Some(record) = crate::hold::Directory::for_home(&self.shared.program.home)
                    .record(&server.holder_id)
                && let Some(receipts) = record
                    .meta
                    .get("askAnswerReceipts")
                    .and_then(Value::as_object)
            {
                return Ok(
                    match receipts.get(&receipt.message).and_then(Value::as_str) {
                        Some("accepted") => Some(true),
                        // Do not clear a pre-send receipt while its own controller
                        // can still submit the input. Only its successor's fenced
                        // generation can establish that it was never sent.
                        None | Some("refused")
                            if record.generation == server.holder_generation
                                && record.generation > generation =>
                        {
                            Some(false)
                        }
                        _ => None,
                    },
                );
            }
            // A pre-feature holder or a different native process cannot
            // prove non-delivery on this evidence, even in a finished turn.
            return Ok(None);
        }
        let Some(turn) = thread["turns"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|turn| turn["id"].as_str() == Some(&receipt.turn))
        else {
            return Ok(None);
        };
        let Some(items) = turn["items"].as_array() else {
            return Ok(None);
        };
        let messages: Vec<&Value> = items
            .iter()
            .filter(|item| item["type"] == "userMessage")
            .collect();
        // The tagged opener says this history keeps client IDs: an older Codex may take the ID and
        // ignore it, so its absence there proves nothing.
        let full = turn["itemsView"].is_null() || turn["itemsView"] == "full";
        let ended = matches!(
            turn["status"].as_str(),
            Some("completed" | "interrupted" | "failed")
        );
        if messages
            .first()
            .is_some_and(|first| first["clientId"].is_string())
            && full
            && ended
        {
            return Ok(Some(false));
        }
        Ok(None)
    }

    async fn stop_native(&mut self) -> io::Result<()> {
        let (Some(server), Some(native)) = (self.server.clone(), self.native.clone()) else {
            return Ok(());
        };
        if let Some(turn) = self.active.as_ref().and_then(|active| active.turn.clone()) {
            let _ = server
                .rpc
                .request(
                    "turn/interrupt",
                    Some(json!({ "threadId": native, "turnId": turn })),
                    Some(STOP),
                )
                .await;
        }
        Ok(())
    }

    async fn interrupt(&mut self, turn: &str) -> io::Result<()> {
        let Some(active) = self
            .active
            .as_mut()
            .filter(|active| active.id == turn && !active.stopping)
        else {
            return Ok(());
        };
        active.stopping = true;
        self.answering.none();
        self.deadline = Some(Instant::now() + STOP);
        // Its questions go, and nothing more is sent.
        self.close_cards().await;
        self.answers.clear();
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.between || active.turn.is_none() && active.took_prompt)
        {
            return self.finish(Outcome::Interrupted).await;
        }
        self.stop_native().await
    }

    /// Its app-server is kept on for its turn, and for what it left running.
    fn set_busy(&self) {
        let open = self.server.as_ref().is_some_and(|server| !server.closed());
        let working = self.active.is_some()
            || open && (self.terminals.keeps_working() || !self.children.is_empty());
        self.shared.set_busy(&self.busy, working);
        let mut wait = (working && self.active.is_none())
            .then(|| self.terminals.turn_wait(!self.children.is_empty()));
        if let Some(route) = self.shared.routes().get(&self.session) {
            route.background.send_if_modified(|previous| {
                if let (Some(old), Some(next)) = (previous.as_ref(), wait.as_mut()) {
                    next.turn.clone_from(&old.turn);
                }
                if *previous == wait {
                    return false;
                }
                *previous = wait;
                true
            });
        }
    }

    /// Lists what it left running again (after a turn, `initial`: never during one otherwise); while
    /// any runs, again in a while.
    async fn read_terminals(&mut self, initial: bool) -> io::Result<()> {
        self.list_at = None;
        let (Some(server), Some(native)) = (self.server.clone(), self.native.clone()) else {
            return Ok(());
        };
        if server.closed() || self.active.is_some() && !initial {
            return Ok(());
        }
        match list_terminals(&server, &native).await {
            Some(listed) => {
                let relist = self.relist.clone();
                self.terminals.listed(listed, |process| {
                    terminate(
                        server.clone(),
                        native.clone(),
                        process.to_owned(),
                        relist.clone(),
                    )
                });
            }
            None => self.terminals.failed(&native, initial),
        }
        let working = self.terminals.keeps_working();
        self.note_background().await;
        if working {
            self.list_at = Some(Instant::now() + TERMINALS);
        }
        self.set_busy();
        Ok(())
    }

    /// Ends the child in the thread `native`. Its lines are kept until that's saved.
    async fn end_child(&mut self, native: &str, outcome: Outcome) -> io::Result<()> {
        let Some(child) = self.children.remove(native) else {
            return Ok(());
        };
        let checkpoint = checkpoint(native, &child);
        self.ending.end(child.handle, checkpoint, outcome).await
    }

    async fn note_background(&self) {
        let Some(server) = self.server.as_ref() else {
            return;
        };
        let children = self
            .children
            .iter()
            .filter_map(|(native, lane)| checkpoint(native, lane))
            .chain(self.ending.unsaved().filter(|child| !self.children.contains_key(&child.native)))
            .collect::<Vec<_>>();
        let mut snapshot = self.terminals.snapshot();
        if !children.is_empty() {
            snapshot.get_or_insert_with(|| json!({}))["children"] = json!(children);
        }
        server.note_background(&self.session, snapshot).await;
    }

    async fn restore_idle(
        &mut self,
        saved: Value,
        store: crate::session_store::SessionStore,
        feed: Option<crate::feed::Feed>,
        owner: Arc<dyn Thread>,
        parent_active: bool,
    ) -> io::Result<()> {
        let Some(server) = self.shared.for_background(&self.session).await else {
            return Ok(());
        };
        let Some(native) = self.native.clone() else {
            return Ok(());
        };
        self.server = Some(server.clone());
        self.loaded = true;
        if let Some(relay) = &self.relay {
            relay.resume(&self.session, self.holder);
        }
        self.route();
        for child in child_checkpoints(&saved) {
            let Some(header) = store.read(&child.id).await? else {
                continue;
            };
            if header.parent() != Some(&self.session) {
                continue;
            }
            let handle = crate::subagent::ResumeChild::start_for_replay(
                store.clone(),
                feed.clone(),
                &child.id,
                child.turn,
                true,
                server.resume_from.is_some_and(|from| child.from < from),
            )
            .await?;
            handle.attach_resumed_asks(self.session.clone(), owner.clone());
            server.child_of(&child.native, &native);
            self.children.insert(
                child.native,
                ChildLane {
                    from: child.from,
                    call: child.call,
                    parent_turn: child.parent_turn,
                    turn_id: child.native_turn,
                    lane: Lane::new(handle.id(), &child.model, false),
                    handle,
                },
            );
        }
        if !parent_active {
            let relist = self.relist.clone();
            self.terminals.restore(saved, |process| {
                terminate(
                    server.clone(),
                    native.clone(),
                    process.to_owned(),
                    relist.clone(),
                )
            });
        }
        self.set_busy();
        // During replay do not replace the saved child bindings with a newly
        // read terminal snapshot until the parent turn has been adopted.
        if !parent_active {
            self.list_at = Some(Instant::now());
        }
        Ok(())
    }

    async fn expired(&mut self) -> io::Result<()> {
        self.deadline = None;
        if self.active.as_ref().is_some_and(|active| active.stopping) {
            return self.finish(Outcome::Interrupted).await;
        }
        Ok(())
    }
}

/// Its background terminals as its app-server lists them; none when that failed.
type Questions = Vec<(String, Vec<String>)>;

fn message_questions(method: &str, params: &Value) -> Option<(String, Questions)> {
    if method != "item/completed" || params["item"]["type"] != "agentMessage" {
        return None;
    }
    item_questions(&params["item"])
}

pub(super) fn item_questions(item: &Value) -> Option<(String, Questions)> {
    let titles: Questions = item["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|question| {
            let title = question["title"]
                .as_str()
                .filter(|title| !title.is_empty())?;
            let options = question["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            Some((title.to_owned(), options))
        })
        .collect();
    let item = item["id"].as_str().unwrap_or("question");
    (!titles.is_empty()).then(|| (item.to_owned(), titles))
}

fn question_card(stable: String, questions: &[(String, Vec<String>)]) -> QuestionAsk {
    let fields = questions
        .iter()
        .enumerate()
        .map(|(index, (title, options))| Field {
            key: format!("q{index}"),
            title: Some("Question".into()),
            description: Some(title.clone()),
            required: true,
            kind: FieldKind::String {
                options: options
                    .iter()
                    .map(|option| FormOption {
                        value: option.clone(),
                        label: option.clone(),
                        description: None,
                    })
                    .collect(),
                custom: true,
                format: None,
            },
        })
        .collect();
    QuestionAsk {
        id: stable,
        title: if questions.len() == 1 {
            "Question".into()
        } else {
            "Questions".into()
        },
        fields,
        tool_call_id: None,
        metadata: Map::new(),
    }
}

async fn list_terminals(server: &Server, thread: &str) -> Option<Vec<Listed>> {
    let mut listed = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut params = json!({ "threadId": thread });
        if let Some(cursor) = &cursor {
            params["cursor"] = json!(cursor);
        }
        let answer = server
            .rpc
            .request(
                "thread/backgroundTerminals/list",
                Some(params),
                Some(TERMINALS),
            )
            .await
            .ok()?;
        listed.extend(answer["data"].as_array()?.iter().filter_map(Listed::from));
        cursor = answer["nextCursor"]
            .as_str()
            .filter(|next| !next.is_empty() && !seen.contains(*next))
            .map(str::to_owned);
        let Some(next) = cursor.clone() else {
            return Some(listed);
        };
        seen.insert(next);
        if seen.len() >= LIST_PAGES {
            return Some(listed);
        }
    }
}

/// Stops one of its terminals through Codex, and lists them again.
fn terminate(server: Arc<Server>, thread: String, process: String, relist: Arc<Notify>) -> Stop {
    Arc::new(move || {
        let (server, relist) = (server.clone(), relist.clone());
        let params = json!({ "threadId": thread, "processId": process });
        Box::pin(async move {
            let _ = server
                .rpc
                .request(
                    "thread/backgroundTerminals/terminate",
                    Some(params),
                    Some(TERMINALS),
                )
                .await;
            relist.notify_one();
        })
    })
}

/// What became of an answer sent before.
enum Heard {
    /// Taken in `words`; `running`: the turn it started or joined, still going.
    Before {
        words: String,
        running: Option<String>,
    },
    /// Not in its thread.
    NotThere,
    /// Its thread couldn't be read.
    Unknown,
}

/// How long an answer that can't be told taken stays the only one that may go, and under its ID.
const IN_DOUBT_FOR: u64 = 2 * 60 * 1000;

fn in_doubt_for() -> u64 {
    // (A test may say how long, in milliseconds.)
    std::env::var_os("KUVO_TEST_PATH_ONLY")
        .filter(|only| only == "1")
        .and_then(|_| std::env::var("KUVO_TEST_ANSWER_DOUBT_MS").ok()?.parse().ok())
        .unwrap_or(IN_DOUBT_FOR)
}

fn heard_in(thread: &Value, native: &str, message: &str) -> Heard {
    if thread["id"].as_str() != Some(native) {
        return Heard::Unknown;
    }
    // (Sent again under an ID after its own, once Codex turned it down.)
    let sent_as = |client: &str| {
        client == message
            || client
                .strip_prefix(message)
                .and_then(|rest| rest.strip_prefix('-'))
                .is_some_and(|n| n.parse::<u32>().is_ok())
    };
    let found = thread["turns"].as_array().into_iter().flatten().find_map(|turn| {
        let item = turn["items"].as_array()?.iter().find(|item| {
            item["type"] == "userMessage" && item["clientId"].as_str().is_some_and(sent_as)
        })?;
        let words = item["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let running = (turn["status"] == "inProgress")
            .then(|| turn["id"].as_str().map(str::to_owned))
            .flatten();
        Some((words, running))
    });
    match found {
        Some((words, running)) if !words.is_empty() => Heard::Before { words, running },
        // (Taken in words it doesn't show: no telling which.)
        Some(_) => Heard::Unknown,
        None => Heard::NotThere,
    }
}

/// The ID an answer goes with after Codex turned it down under `earlier`.
fn next_client(message: &str, earlier: &str) -> String {
    let tries = earlier
        .strip_prefix(message)
        .and_then(|rest| rest.strip_prefix('-'))
        .and_then(|n| n.parse::<u32>().ok())
        .unwrap_or(0);
    format!("{message}-{}", tries + 1)
}

fn answer_in_doubt() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "Kuvo couldn't tell yet whether the subagent got your answer. You can send the same answer again now, or a different one in a couple of minutes.",
    )
}

/// Native evidence for an async answer is its stable client message ID,
/// not the text (two questions can have identical answers).
fn answer_turn<'a>(thread: &'a Value, message: &str) -> Option<&'a str> {
    thread["turns"].as_array()?.iter().find_map(|turn| {
        let found = turn["items"].as_array()?.iter().any(|item| {
            item["type"] == "userMessage" && item["clientId"].as_str() == Some(message)
        });
        found.then(|| turn["id"].as_str()).flatten()
    })
}


/// The approval policy and sandbox a turn starts with: Approve All asks so your rules can answer
/// what Codex's own rules ask about, Ask First and Plan ask before all but a look.
fn policy(plan: bool, approve_all: bool) -> (&'static str, Value) {
    if plan {
        return (
            "untrusted",
            json!({ "type": "readOnly", "networkAccess": true }),
        );
    }
    if approve_all {
        return ("on-request", json!({ "type": "dangerFullAccess" }));
    }
    // Ask First: what it runs can write in the project and in the bots' folders.
    let roots: Vec<String> = std::env::var("KUVO_BOTS").ok().filter(|root| !root.is_empty()).into_iter().collect();
    (
        "untrusted",
        json!({ "type": "workspaceWrite", "writableRoots": roots, "networkAccess": true }),
    )
}

/// Your message as Codex takes it: its words, its pictures, and the paths of other files.
fn codex_input(text: &str, files: &[PromptFile]) -> Vec<Value> {
    let mut words = text.to_owned();
    let mut items = Vec::new();
    let mut others = Vec::new();
    for file in files {
        let image = file.mime.starts_with("image/");
        match (&file.path, &file.data) {
            (Some(path), _) if image => items.push(json!({ "type": "localImage", "path": path })),
            (None, Some(data)) if image => items.push(
                json!({ "type": "image", "url": format!("data:{};base64,{data}", file.mime) }),
            ),
            (Some(path), _) => others.push(path.to_string_lossy().into_owned()),
            _ => {}
        }
    }
    if !others.is_empty() {
        words.push_str("\n\nAttached files:\n");
        words.push_str(
            &others
                .iter()
                .map(|path| format!("- {path}"))
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    std::iter::once(json!({ "type": "text", "text": words, "text_elements": [] }))
        .chain(items)
        .collect()
}


// Codex's thread answer can override the model catalog's default for its own configuration.
// Keep it with the model it belongs to, not in the user's selected ModelRef.
fn remember_thread_effort(state: &mut crate::session::VendorState, answer: &Value, model: &str) -> bool {
    let was = state.remove("codexEffectiveEffort");
    let effort = answer["reasoningEffort"].as_str().filter(|effort| !effort.trim().is_empty());
    if let Some(effort) = effort {
        let actual = answer["model"].as_str().unwrap_or(model);
        state.insert("codexEffectiveEffort".into(), json!({"model": actual, "effort": effort}));
    }
    was.as_ref() != state.get("codexEffectiveEffort")
}
