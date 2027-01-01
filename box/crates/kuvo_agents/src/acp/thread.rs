//! A conversation's session in its agent: opened in the process its launch shares with others,
//! its turns prompted, what the agent says made the turn's events, and what it asks put to you.
//! One task owns it; what its process says comes to it as events.

use kuvo_os::timer_fires::{self, Timer};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex as Plain,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use base64::Engine as _;
use serde_json::{Map, Value, json};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinSet,
    time::Instant,
};
use tokio_util::sync::CancellationToken;

use crate::{
    hold::TurnNote,
    rpc::{Asked, Failure, RpcError},
    runtime::AdapterCall,
    session::{
        ActiveTurn, Answer, AskSink, Decision, Delivery, EventEnvelope, Field, FieldKind, FormOption, Limit,
        Outcome, OwnTurns, PermissionAsk, PermissionMode, Preflight, Prompt, PromptFile,
        Leave, QuestionAsk, SessionContext, Steer, Thread, TurnError, TurnEvent, TurnInput, TurnKind,
        TurnResult, TurnSink, VendorState,
    },
    tool_relay::{AgentTools, Holder, ToolRelay, Wiring, args_text, env_text},
};

use super::{
    flavour::Mode,
    projection::{Context, Projection, Served},
    server::{Event, Exit, Process, Route, Shared, lock, stopped},
    tools::{self, Call, KnownTools},
    wire::{self, SessionUpdate, Setup},
};

/// How long opening a session, choosing its model, or a stop is waited for.
const OPEN: Duration = Duration::from_secs(120);
const STOP: Duration = Duration::from_secs(15);
/// A turn the agent began on its own that goes this long with nothing from it is over; one
/// turned away is let go after as long.
pub(super) const OWN_QUIET: Duration = Duration::from_secs(20);
/// Told to carry on after a refusal of Kuvo's own at most this many times a turn.
const CARRY_ON: u32 = 3;
/// The attached-files note's headings (the message block's): what's in the files came with the
/// message, or the agent opens them.
const INCLUDED_NOTE: &str =
    "The attached files are on disk here (what's in them is in this message already):";
const OPEN_NOTE: &str = "Open these attached files with your tools if you need them:";
/// An agent's words for a usage limit (agy's own: "Individual quota reached. … Resets in 3h30m45s.").
const LIMIT_WORDS: [&str; 8] = [
    "resource_exhausted",
    "individual quota reached",
    "usage limit reached",
    "usage limit exceeded",
    "quota exceeded",
    "exceeded your quota",
    "rate limit exceeded",
    "too many requests",
];

type Reply<T> = oneshot::Sender<io::Result<T>>;

enum Command {
    Start(Box<TurnInput>, Arc<dyn TurnSink>, Reply<()>),
    /// A message for the turn under way, while it waits on what it left running.
    Steer(String, Box<Prompt>, Reply<Steer>),
    Interrupt(String, Reply<()>),
    /// Whether stopping the turn now ends nothing it left running.
    Leave(String, Reply<Leave>),
    DiscardOwn(Reply<bool>),
    RestoreIdle(Arc<Process>, Value, Reply<()>),
    PrepareRecords(Reply<()>),
    UnprepareRecords(Reply<()>),
    Handover(Reply<()>),
    LetGo(TurnNote, Reply<()>),
    /// `signed_out`: its account signed out (a turn under way fails); otherwise removed, or the
    /// box stopping (it ends as stopped).
    Close(bool, Reply<()>),
}

#[derive(Clone)]
pub(super) struct Conversation {
    commands: mpsc::Sender<Command>,
    /// Where a turn handed to the next resident reports, kept open while this one is here.
    _handed: Arc<Plain<Vec<Arc<dyn TurnSink>>>>,
    /// Its turn takes a message now: it only waits on what it left running (#5776).
    steerable: Arc<AtomicBool>,
}

impl Conversation {
    pub fn spawn(shared: Arc<Shared>, relay: Option<ToolRelay>, holder: Holder, context: SessionContext) -> Self {
        let (commands, receiver) = mpsc::channel(16);
        let (events_in, events) = mpsc::unbounded_channel();
        let busy = Arc::new(AtomicBool::new(false));
        let steerable = Arc::new(AtomicBool::new(false));
        let native = context
            .state
            .get("acpSession")
            .and_then(Value::as_str)
            .map(str::to_owned);
        shared.routes().insert(
            context.session_id.clone(),
            Route {
                native: None,
                process: None,
                busy: busy.clone(),
                events: events_in,
            },
        );
        let handed = Arc::new(Plain::new(Vec::new()));
        let records = shared
            .flavour
            .record_brain()
            .map(super::records::Records::new);
        tokio::spawn(
            Actor {
                shared,
                holder,
                relay,
                session: context.session_id,
                directory: context.directory,
                state: context.state,
                background: context.background,
                person_waits: context.person_waits,
                own_turns: context.own_turns,
                native,
                process: None,
                opened_with: None,
                setup: Setup::default(),
                stale: false,
                busy,
                steerable: steerable.clone(),
                handed: handed.clone(),
                active: None,
                last_rules: None,
                records,
                own: None,
                asks: JoinSet::new(),
                known: KnownTools::default(),
                closing: false,
                deadline: None,
            }
            .run(receiver, events),
        );
        Self {
            commands,
            _handed: handed,
            steerable,
        }
    }

    async fn send<T>(&self, build: impl FnOnce(Reply<T>) -> Command) -> io::Result<T> {
        let (reply, answer) = oneshot::channel();
        self.commands
            .send(build(reply))
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        answer
            .await
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?
    }

    pub(crate) async fn prepare_records(&self) -> io::Result<()> {
        self.send(Command::PrepareRecords).await
    }
    pub(crate) async fn unprepare_records(&self) -> io::Result<()> {
        self.send(Command::UnprepareRecords).await
    }
    pub async fn handover(&self) -> io::Result<()> {
        self.send(Command::Handover).await
    }

    pub async fn restore_idle(&self, process: Arc<Process>, note: Value) -> io::Result<()> {
        self.send(|reply| Command::RestoreIdle(process, note, reply))
            .await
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

    fn discard_own(&self) -> AdapterCall<'_, bool> {
        Box::pin(self.send(Command::DiscardOwn))
    }

    /// ACP v1 has no accepted mid-prompt submission: a message waits for the prompt's own end,
    /// except that Antigravity takes another prompt while it only waits on work it left running (#5776).
    fn takes_steers(&self) -> bool {
        self.steerable.load(Ordering::Relaxed)
    }
}

struct Turn {
    id: String,
    conversation: Conversation,
}

impl ActiveTurn for Turn {
    fn steer(&self, prompt: Prompt) -> AdapterCall<'_, Steer> {
        Box::pin(
            self.conversation
                .send(|reply| Command::Steer(self.id.clone(), Box::new(prompt), reply)),
        )
    }

    fn interrupt(&self) -> AdapterCall<'_, ()> {
        Box::pin(
            self.conversation
                .send(|reply| Command::Interrupt(self.id.clone(), reply)),
        )
    }

    fn leave(&self) -> AdapterCall<'_, Leave> {
        Box::pin(self.conversation.send(|reply| Command::Leave(self.id.clone(), reply)))
    }
}

/// A turn under way.
struct Active {
    /// A session_info_update can be a shortened copy of the prompt before the title arrives.
    opening: Option<String>,
    title: Option<String>,
    id: String,
    start_cancel: CancellationToken,
    sink: Arc<dyn TurnSink>,
    projection: Projection,
    children: std::collections::HashMap<String, ChildLane>,
    provider: String,
    process: Arc<Process>,
    model: String,
    variant: Option<String>,
    mode: Mode,
    compact: bool,
    /// The prompt under way (each "carry on" is another): an older one's answer isn't the end.
    prompt: u64,
    /// Its prompt's request under way (one taken up from its holder: the earlier resident's).
    request: Option<Value>,
    /// Its earlier prompts' requests: what their answers say they used is the turn's too.
    earlier: Vec<Value>,
    /// The instructions this message carries, kept as told once the agent took it.
    instructed: Option<String>,
    /// It asked Kuvo for something since its prompt was sent: it has the message.
    asked: bool,
    answered: bool,
    renewed: bool,
    /// The process it was renewed from: what that one says isn't the turn's end.
    replaced: Option<u64>,
    own: bool,
    stopping: bool,
    /// What Kuvo last refused it on its own (your settings, not you), since it was told.
    refused: Option<String>,
    carried_on: u32,
    /// An own turn's quiet end, or a stop's last wait.
    quiet: Option<Instant>,
    /// The agent's own record, looked at for this prompt's end: where it stood as it was sent,
    /// when, the answer seen last look, and when to look next.
    record: Option<Record>,
    record_position: u64,
}

struct ChildLane {
    handle: crate::subagent::ChildTurn,
    projection: Projection,
}

impl Active {
    /// `input`'s turn on `process`, nothing yet sent, told or answered.
    fn new(
        input: &TurnInput,
        session: &str,
        sink: Arc<dyn TurnSink>,
        process: Arc<Process>,
        projection: Projection,
    ) -> Self {
        Self {
            opening: match &input.kind {
                TurnKind::Prompt(prompt) if !prompt.synthetic && !input.bot
                    && !kuvo_store::message_origin::has_automated_opening(&prompt.text) =>
                    Some(prompt.text.trim_start().chars().take(120).collect()),
                _ => None,
            },
            title: None,
            id: input.id.clone(),
            start_cancel: input.start_cancel.clone(),
            sink,
            projection,
            children: Default::default(),
            provider: input.model.provider.clone(),
            process,
            model: input.model.id.clone(),
            variant: input.model.variant.clone(),
            mode: Actor::mode(input, session),
            compact: false,
            prompt: 0,
            request: None,
            earlier: Vec::new(),
            instructed: None,
            asked: false,
            answered: false,
            renewed: false,
            replaced: None,
            own: false,
            stopping: false,
            refused: None,
            carried_on: 0,
            quiet: None,
            record: None,
            record_position: 0,
        }
    }
}

/// A recovered turn's prompt request and the earlier ones it had: each answered request's usage
/// counted once, never twice.
fn recovered_requests(note: &TurnNote) -> (Option<Value>, Vec<Value>) {
    let request = note
        .request
        .as_ref()
        .map(|request| serde_json::to_value(request).unwrap_or(Value::Null));
    let mut earlier = Vec::new();
    for id in &note.earlier {
        if Some(id) != request.as_ref() && !earlier.contains(id) {
            earlier.push(id.clone());
        }
    }
    (request, earlier)
}

/// A turn that ends before its prompt is sent, failed with `error`'s words.
async fn unsent(sink: &dyn TurnSink, provider: &str, error: io::Error) -> io::Result<()> {
    eprintln!("Kuvo could not start {provider}: {error}");
    let outcome = Outcome::Failed(TurnError::starting(provider, &error));
    let result = TurnResult {
        outcome,
        took_prompt: false,
        missed: vec![],
    };
    sink.event(envelope(TurnEvent::Finished(result))).await
}

struct Record {
    /// Where its record stood as the turn's first prompt went: what was left running since is
    /// the turn's, whichever of its prompts is the latest.
    from: i64,
    mark: i64,
    sent: u64,
    candidate: Option<i64>,
    next: Instant,
}

/// How often an agent's own record is looked at for a prompt's end.
const RECORD_LOOK: Duration = Duration::from_secs(1);

/// A turn the agent began on its own, until a turn here takes it, or it's turned away.
struct Own {
    updates: Vec<SessionUpdate>,
    turned_away: bool,
    started: u64,
    /// Let go of once quiet this long.
    forget_at: Option<Instant>,
}

/// What an ask came back with, for the agent and the turn.
enum Settled {
    Asked {
        process: Arc<Process>,
        id: Asked,
        answer: Result<Value, RpcError>,
        after: After,
        cancellable: bool,
    },
    /// Whether the resident took a turn the agent began on its own.
    Offered(bool),
}

impl Settled {
    /// An answer that leaves nothing for the turn.
    fn plain(process: Arc<Process>, id: Asked, answer: Value) -> Self {
        let after = After::default();
        Self::Asked {
            process,
            id,
            answer: Ok(answer),
            after,
            cancellable: false,
        }
    }
}

/// What a settled ask leaves for the turn.
#[derive(Default)]
struct After {
    /// A read Kuvo did for the agent.
    served: Option<(PathBuf, Served)>,
    /// A call it was told no to, and the words its step shows.
    declined: Option<(String, String)>,
    /// What Kuvo refused on its own.
    refused: Option<String>,
}

struct Actor {
    shared: Arc<Shared>,
    relay: Option<ToolRelay>,
    holder: Holder,
    session: String,
    directory: PathBuf,
    state: VendorState,
    background: crate::background::Background,
    person_waits: crate::person_waits::PersonWaits,
    own_turns: OwnTurns,
    /// Its session in the agent.
    native: Option<String>,
    process: Option<Arc<Process>>,
    /// What the session was opened with: the process and its servers.
    opened_with: Option<(u64, String)>,
    setup: Setup,
    /// Its process can't go on for it (stopped mid-turn): the next turn starts another.
    stale: bool,
    busy: Arc<AtomicBool>,
    steerable: Arc<AtomicBool>,
    handed: Arc<Plain<Vec<Arc<dyn TurnSink>>>>,
    active: Option<Active>,
    /// The last turn's rules, for the files it reads or writes through Kuvo between turns.
    last_rules: Option<Arc<dyn AskSink>>,
    records: Option<super::records::Records>,
    own: Option<Own>,
    asks: JoinSet<Settled>,
    known: KnownTools,
    closing: bool,
    deadline: Option<Instant>,
}

fn envelope(event: TurnEvent) -> EventEnvelope {
    EventEnvelope {
        position: None,
        delivery: Delivery::Live,
        event,
    }
}

fn billing(error: &RpcError) -> Option<TurnError> {
    let data = error.data.as_ref().unwrap_or(&Value::Null);
    let status = data["status"].as_u64().and_then(|value| u16::try_from(value).ok())
        .or_else(|| u16::try_from(error.code).ok());
    let code = data["code"].as_str().or_else(|| data["type"].as_str());
    TurnError::billing(code, status, data["message"].as_str().unwrap_or(&error.message))
}

fn failure(message: impl Into<String>) -> TurnError {
    TurnError {
        kind: "agent".into(),
        message: message.into(),
        status: None,
        limit: None,
    }
}

use kuvo_store::now_ms_u64 as now;

impl Actor {
    async fn run(
        mut self,
        mut commands: mpsc::Receiver<Command>,
        mut events: mpsc::UnboundedReceiver<Event>,
    ) {
        while !self.closing {
            let deadline = self.next_deadline();
            let timer = async {
                match deadline {
                    Some(at) => timer_fires::sleep_until(Timer::AcpTurnDeadline, at).await,
                    None => std::future::pending().await,
                }
            };
            let result = tokio::select! {
                command = commands.recv() => match command {
                    Some(command) => self.command(command).await,
                    None => break,
                },
                Some(event) = events.recv() => self.event(event).await,
                Some(settled) = self.asks.join_next() => match settled {
                    Ok(settled) => self.settled(settled).await,
                    Err(_) => Ok(()),
                },
                () = timer => self.expired().await,
            };
            if let Err(error) = result {
                eprintln!(
                    "{} conversation {}: {error}",
                    self.shared.name(),
                    self.session
                );
            }
        }
        self.shared.routes().remove(&self.session);
        if let Some(process) = &self.process {
            process.touch();
        } else {
            self.shared.note_activity();
        }
    }

    fn next_deadline(&self) -> Option<Instant> {
        [
            self.active.as_ref().and_then(|active| active.quiet),
            self.active
                .as_ref()
                .and_then(|active| active.record.as_ref())
                .map(|record| record.next),
            self.own.as_ref().and_then(|own| own.forget_at),
            self.deadline,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn set_busy(&self) {
        let busy = self.active.is_some();
        if self.busy.swap(busy, Ordering::Relaxed) != busy {
            if let Some(process) = &self.process {
                process.touch();
            } else {
                self.shared.note_activity();
            }
        }
    }

    async fn command(&mut self, command: Command) -> io::Result<()> {
        match command {
            Command::Start(input, sink, reply) => {
                let result = self.start(*input, sink).await;
                let _ = reply.send(result);
            }
            Command::DiscardOwn(reply) => {
                let had = self.own.is_some();
                if had {
                    self.turn_away().await;
                }
                let _ = reply.send(Ok(had));
            }
            Command::Steer(turn, prompt, reply) => {
                let result = self.steer(&turn, *prompt).await;
                let _ = reply.send(result);
            }
            Command::Interrupt(turn, reply) => {
                let result = self.interrupt(&turn).await;
                let _ = reply.send(result);
            }
            Command::Leave(turn, reply) => {
                let result = self.leave(&turn).await;
                let _ = reply.send(result);
            }
            Command::RestoreIdle(process, note, reply) => {
                self.restore_idle(process, note).await;
                let _ = reply.send(Ok(()));
            }
            Command::PrepareRecords(reply) => {
                let result = self.prepare_records().await;
                let _ = reply.send(result);
            }
            Command::UnprepareRecords(reply) => {
                if let Some(records) = &mut self.records {
                    records.unprepare();
                }
                let _ = reply.send(Ok(()));
            }
            Command::Handover(reply) => {
                let mut result = Ok(());
                if let Some(records) = self.records.as_mut() {
                    result = records.detach().await;
                }
                // The next resident goes on with the turn: this one answers nothing more of it.
                self.steerable.store(false, Ordering::Relaxed);
                if let Some(mut active) = self.active.take() {
                    for (_, child) in active.children.drain() {
                        if let Err(error) = child.handle.detach().await {
                            result = Err(error);
                        }
                    }
                    lock(&self.handed).push(active.sink);
                }
                self.asks.abort_all();
                self.closing = true;
                let _ = reply.send(result);
            }
            Command::LetGo(note, reply) => {
                let result = self.shared.let_go(&note.session).await;
                let _ = reply.send(result);
            }
            Command::Close(signed_out, reply) => {
                self.closing = true;
                if self.active.is_some() {
                    self.cancel_native().await;
                    let outcome = if signed_out {
                        Outcome::Failed(failure(format!("{} stopped.", self.shared.name())))
                    } else {
                        Outcome::Interrupted
                    };
                    self.finish(outcome).await?;
                }
                if let (Some(process), Some(native)) = (self.live_process(), self.native.clone()) {
                    if process.capabilities().close {
                        let _ = process
                            .rpc
                            .request(
                                "session/close",
                                Some(json!({"sessionId": native})),
                                Some(STOP),
                            )
                            .await;
                    }
                    process.note_session(&native, None).await;
                }
                if let Some(relay) = &self.relay {
                    relay.drop_relayed(&self.session, self.holder);
                }
                self.background.set_tasks(&self.session, Vec::new());
                let _ = reply.send(Ok(()));
            }
        }
        Ok(())
    }

    fn live_process(&self) -> Option<Arc<Process>> {
        self.process.clone().filter(|process| !process.closed())
    }

    /// A conversation saved in plan mode goes on in the normal one: the plan setting stays saved,
    /// unread here.
    fn mode(input: &TurnInput, session: &str) -> Mode {
        Mode {
            approve_all: input.permissions == PermissionMode::ApproveAll,
            read_only: false,
            bot: input.bot,
            session: session.to_owned(),
            ..Mode::default()
        }
    }

    /// The servers the session is given: Kuvo's tools, and the computer's MCP servers through the
    /// relay; and what tells them apart.
    async fn servers(&self) -> io::Result<(Vec<Value>, String)> {
        let Some(relay) = &self.relay else {
            return Ok((Vec::new(), String::new()));
        };
        // (Their starts brief: an ACP agent gives up its whole session when one doesn't start.)
        let wiring = Wiring { servers: true, brief: true };
        let wired = relay.wire(&self.session, self.holder, &self.directory, wiring).await?;
        let key = wired.key();
        let mut servers = Vec::new();
        let named = |env: Vec<(String, String)>| env.into_iter()
            .map(|(name, value)| json!({"name": name, "value": value})).collect::<Vec<_>>();
        if let Some(AgentTools { command, args, env, .. }) = wired.tools {
            servers.push(json!({"name": crate::tool_relay::TOOL_SERVER_NAME, "command": command, "args": args_text(&args), "env": named(env_text(env))}));
        }
        for crate::tool_relay::RelayedServer { name, program } in wired.servers {
            servers.push(json!({"name": name, "command": program.command, "args": program.args, "env": named(program.env.into_iter().collect())}));
        }
        Ok((servers, key))
    }

    /// Its session open in a process its launch now shares: the one it's in, or (that one
    /// outdated, stale, or started another way) another, its conversation taken up there.
    /// Whether it started over (its conversation couldn't be taken up).
    async fn ensure_open(
        &mut self,
        model: &str,
        mode: &Mode,
        cancel: &CancellationToken,
        sink: &dyn TurnSink,
    ) -> io::Result<bool> {
        let flavour = self.shared.flavour.clone();
        let key = {
            let (flavour, mode, directory, model) = (
                flavour.clone(),
                mode.clone(),
                self.directory.clone(),
                model.to_owned(),
            );
            tokio::task::spawn_blocking(move || flavour.launch_key(&mode, &directory, &model))
                .await
                .map_err(io::Error::other)??
        };
        let current = self
            .live_process()
            .filter(|process| process.key == key && !process.outdated() && !self.stale);
        let (process, _used) = match current {
            Some(process) => {
                let used = process.using();
                (process, used)
            }
            None => {
                self.stale = false;
                let (flavour, mode, directory, model) = (
                    flavour.clone(),
                    mode.clone(),
                    self.directory.clone(),
                    model.to_owned(),
                );
                self.shared
                    .process(
                        &key,
                        move || flavour.launch(&mode, &directory, &model),
                        cancel,
                    )
                    .await?
            }
        };
        let (servers, servers_key) = self.servers().await?;
        if self.opened_with.as_ref() == Some(&(process.id, servers_key.clone())) {
            return Ok(false);
        }
        let started_over = match self.open_session(&process, servers.clone(), sink).await {
            Err(error)
                if error.kind() == io::ErrorKind::PermissionDenied
                    && !flavour.authenticates_first() =>
            {
                self.shared.authenticate(&process).await?;
                self.open_session(&process, servers, sink).await?
            }
            other => other?,
        };
        self.process = Some(process.clone());
        self.opened_with = Some((process.id, servers_key));
        let native = self.native.clone().unwrap_or_default();
        let note = json!({"session": self.session, "setup": self.setup.portable()});
        process.note_session(&native, Some(note)).await;
        flavour.note_setup(&self.setup, process.credential.as_deref());
        Ok(started_over)
    }

    /// Opens its session in `process`: takes up the one it had (resumed, or loaded with what it
    /// replays dropped), or a new one in its place.
    async fn open_session(
        &mut self,
        process: &Arc<Process>,
        servers: Vec<Value>,
        sink: &dyn TurnSink,
    ) -> io::Result<bool> {
        let flavour = self.shared.flavour.clone();
        let capabilities = process.capabilities();
        let previous = self.native.clone();
        // (Its session's updates come from this process from now on, those said before it's known
        // too.)
        self.process = Some(process.clone());
        let cwd = self.directory.to_string_lossy().into_owned();
        let attempts: Vec<&str> = match &previous {
            Some(_) if flavour.resumes() && capabilities.resume => {
                vec!["session/resume", "session/load"]
            }
            Some(_) => vec!["session/load"],
            None => vec![],
        };
        for method in attempts {
            if method == "session/load" && !capabilities.load {
                continue;
            }
            process.opening();
            let params = json!({"sessionId": previous, "cwd": cwd, "mcpServers": servers});
            let answer = process.rpc.request(method, Some(params), Some(OPEN)).await;
            // (What a load replays is in the conversation already.)
            self.shared
                .opened(process, &self.session, previous.as_deref(), false);
            match answer {
                Ok(answer) => {
                    self.setup = Setup::read(&answer);
                    return Ok(false);
                }
                Err(Failure::Refused(error)) if error.code == -32000 && is_auth(&error) => {
                    return Err(auth_needed());
                }
                Err(Failure::Closed(_)) => {
                    return Err(self.shared.failed(process, Failure::Closed(String::new())));
                }
                Err(_) => {}
            }
        }
        process.opening();
        let answer = process
            .rpc
            .request(
                "session/new",
                Some(json!({"cwd": cwd, "mcpServers": servers})),
                Some(OPEN),
            )
            .await;
        let answer = match answer {
            Ok(answer) => answer,
            Err(failed) => {
                self.shared.opened(process, &self.session, None, false);
                if let Failure::Refused(error) = &failed {
                    if let Some(refusal) = billing(error) {
                        return Err(io::Error::other(refusal));
                    }
                    if error.code == -32000 {
                        return Err(auth_needed());
                    }
                }
                return Err(self.shared.failed(process, failed));
            }
        };
        let native = answer["sessionId"].as_str().map(str::to_owned);
        let started_over = previous.is_some() && previous != native;
        let mut state = self.state.clone();
        if started_over {
            // In place of one it had: its instructions go again.
            state.remove("acpInstructions");
            state.remove("acpInstructed");
        }
        state.insert("acpSession".into(), native.clone().into());
        let saved = if previous.is_none() || started_over {
            sink.save_fresh_state(state.clone()).await
        } else {
            sink.save_state(state.clone()).await
        };
        if let Err(error) = saved {
            self.shared.opened(process, &self.session, None, false);
            // Never publish or use a native session whose identity was not committed.
            self.opened_with = None;
            return Err(io::Error::other(format!(
                "Could not save {}'s conversation state: {error}",
                self.shared.name()
            )));
        }
        let early = self
            .shared
            .opened(process, &self.session, native.as_deref(), true);
        self.setup = Setup::read(&answer);
        // (A conversation of its own from here: what it is to be on is set once, as it starts.)
        self.setup.set("kuvoFresh", true);
        self.native = native;
        self.state = state;
        for (update, sequence) in early {
            Box::pin(self.event(Event::Update {
                process: process.id,
                update,
                sequence,
            }))
            .await?;
        }
        Ok(started_over)
    }

    async fn start(&mut self, input: TurnInput, sink: Arc<dyn TurnSink>) -> io::Result<()> {
        self.last_rules = sink.after_turn();
        match &input.kind {
            TurnKind::Recover { note } => {
                return self
                    .recover(input.id.clone(), note.clone(), &input, sink)
                    .await;
            }
            TurnKind::AgentStarted => return self.take_own(input, sink).await,
            TurnKind::Prompt(_) | TurnKind::Compact { .. } => {}
        }
        self.own = None;
        let mut mode = Self::mode(&input, &self.session);
        let custom = sink.custom_subagents().await?;
        let flavour = self.shared.flavour.clone();
        mode.custom = tokio::task::spawn_blocking(move || flavour.custom_subagents(&custom))
            .await?
            .unwrap_or_default();
        let skills =
            crate::skills::for_turn(&self.shared.home, &self.directory, sink.as_ref()).await?;
        let flavour = self.shared.flavour.clone();
        (mode.skills, mode.skills_key) =
            tokio::task::spawn_blocking(move || flavour.skills(&skills)).await??;
        let model = input.model.id.clone();
        let previous = self.native.clone();
        if let Err(error) = self
            .ensure_open(&model, &mode, &input.start_cancel, sink.as_ref())
            .await
        {
            if input.start_cancel.is_cancelled() {
                return Err(error);
            }
            return unsent(sink.as_ref(), &input.model.provider, error).await;
        }
        let process = self
            .process
            .clone()
            .ok_or_else(|| stopped(self.shared.name()))?;
        let native = self.native.clone().unwrap_or_default();
        let flavour = self.shared.flavour.clone();
        let credential = process.credential.clone();
        let _ = flavour
            .select_model(
                &process.rpc,
                &native,
                &model,
                input.model.variant.as_deref(),
                &mut self.setup,
                credential.as_deref(),
            )
            .await;
        if let Err(error) = flavour
            .select_mode(&process.rpc, &native, &mode, &mut self.setup)
            .await
        {
            return unsent(sink.as_ref(), &input.model.provider, error).await;
        }
        let compact = matches!(input.kind, TurnKind::Compact { .. });
        let (content, instructed) = match &input.kind {
            TurnKind::Prompt(prompt) => {
                let images = process.capabilities().images;
                let mut prompt = prompt.clone();
                sink.handover(&prompt.id, previous.is_none() || previous != self.native)
                    .await?
                    .apply(&mut prompt);
                self.prompt_content(&prompt, &input.instructions, images)
                    .await
            }
            _ => (vec![json!({"type": "text", "text": "/compact"})], None),
        };
        sink.event(envelope(TurnEvent::StepStarted {
            model: Some(input.model.clone()),
        }))
        .await?;
        if !compact {
            sink.sending().await?;
        }
        // (A summary asked for has its row from the turn itself: none of the agent's.)
        process.touch();
        if let Some(records) = self.records.as_mut() {
            records.start_turn();
        }
        self.active = Some(Active {
            compact,
            instructed,
            mode,
            ..Active::new(&input, &self.session, sink, process, Projection::new(now(), compact))
        });
        self.set_busy();
        self.prompt(content).await
    }

    /// The prompt a message makes: its words (with the app's instructions when they're new or
    /// changed), its pictures (to an agent that takes them), and the paths of its other files.
    async fn prompt_content(
        &mut self,
        prompt: &Prompt,
        instructions: &str,
        images: bool,
    ) -> (Vec<Value>, Option<String>) {
        let mut content = Vec::new();
        let mut others = Vec::new();
        let mut text = prompt.text.clone();
        // (The message's note lists what it kept on disk; a picture this agent can't take isn't in
        // the message, so the note says to open the files instead.)
        if !images
            && prompt
                .files
                .iter()
                .any(|file| file.mime.starts_with("image/"))
        {
            text = text.replacen(INCLUDED_NOTE, OPEN_NOTE, 1);
        }
        for file in &prompt.files {
            let data = if images { picture(file).await } else { None };
            if let Some(data) = data {
                content.push(json!({"type": "image", "data": data, "mimeType": file.mime}));
            } else if let Some(path) = &file.path {
                others.push(path.to_string_lossy().into_owned());
            }
        }
        let sent = match self.state.get("acpInstructions") {
            Some(Value::String(sent)) => Some(sent.clone()),
            _ if self.state.get("acpInstructed").is_some() => None,
            _ => Some(String::new()),
        };
        let mut instructed = None;
        if sent.as_deref() != Some(instructions)
            && (!instructions.is_empty() || sent.as_ref().is_some_and(|sent| !sent.is_empty()))
        {
            // (All of them again, not only what's new: its own summary may have taken the rest.)
            let said = match sent.as_deref().filter(|sent| !sent.is_empty()) {
                Some(sent) => crate::told::whole_note(sent, instructions),
                None => Some(instructions.to_owned()),
            };
            if let Some(said) = said {
                text = format!("{said}\n\n{text}");
            }
            instructed = Some(instructions.to_owned());
        }
        if !others.is_empty() {
            text.push_str("\n\nAttached files:\n");
            text.push_str(
                &others
                    .iter()
                    .map(|path| format!("- {path}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        content.insert(0, json!({"type": "text", "text": text}));
        (content, instructed)
    }

    /// Sends a prompt of the turn's: its answer ends the turn, unless a newer one went meanwhile.
    async fn prompt(&mut self, content: Vec<Value>) -> io::Result<()> {
        let native = self.native.clone().unwrap_or_default();
        let Some(active) = self.active.as_mut() else {
            return Ok(());
        };
        active.prompt += 1;
        active.projection.said.clear();
        active.projection.said_length = 0;
        let params = json!({"sessionId": native, "prompt": content});
        if let Some(mark) = self.records.as_mut().map(|records| records.begin(&native)) {
            let from = active.record.as_ref().map_or(mark, |record| record.from);
            active.record = Some(Record {
                from,
                mark,
                sent: now(),
                candidate: None,
                next: Instant::now() + RECORD_LOOK,
            });
        }
        let process = active.process.clone();
        let from = process
            .turn_note(&native)
            .and_then(|note| note["from"].as_u64())
            .filter(|_| active.prompt > 1)
            .unwrap_or_else(|| process.rpc.seen());
        let (number, compact) = (active.prompt, active.compact);
        if let Some(earlier) = active.request.take()
            && !active.earlier.contains(&earlier)
        {
            active.earlier.push(earlier);
        }
        let turn_note=(!compact).then(||{
            let mut note=json!({
                "session":self.session,"from":from,"turn":active.id,
                "state":{"model":crate::session::ModelRef{provider:active.provider.clone(),id:active.model.clone(),variant:active.variant.clone()}}
            });
            if !active.earlier.is_empty() {
                note["earlier"] = json!(active.earlier);
            }
            note
        });
        let sent = match turn_note {
            Some(mut note) => {
                note["sentAt"] = json!(now());
                process.prompt(&native, params, note).await
            }
            None => process.rpc.send("session/prompt", Some(params)).await,
        };
        match sent {
            Ok(id) => {
                // (Its answer comes in order with what it says, as an event.)
                if let Some(active) = self
                    .active
                    .as_mut()
                    .filter(|active| active.prompt == number)
                {
                    active.request = Some(json!(id));
                }
                Ok(())
            }
            // Gone before it could be sent: the stop event also says why it ended. Let
            // that event classify a process loss rather than treating it as a prompt failure.
            Err(Failure::Closed(_)) => Ok(()),
            Err(error) => Box::pin(self.end(Outcome::Failed(failure(error.to_string())))).await,
        }
    }

    /// A turn an earlier resident left under way in this conversation's process, taken up as it
    /// is: what it said since comes again, and the answer to the prompt sent then ends it.
    async fn recover(
        &mut self,
        id: String,
        note: TurnNote,
        input: &TurnInput,
        sink: Arc<dyn TurnSink>,
    ) -> io::Result<()> {
        let native = self
            .native
            .clone()
            .ok_or_else(|| io::Error::other("This conversation has no session in its agent."))?;
        let process = match self.shared.mail.process(&self.session) {
            Some(process) => Some(process),
            None => self.shared.running().await.into_iter().find(|process| process.turn_note(&native).is_some()),
        }
            .ok_or_else(|| stopped(self.shared.name()))?;
        if let Some(saved) = process.session_note(&native) {
            self.setup = Setup::read(&saved["setup"]);
        }
        self.shared
            .opened(&process, &self.session, Some(&native), false);
        self.process = Some(process.clone());
        self.opened_with = None;
        sink.event(envelope(TurnEvent::StepStarted {
            model: Some(input.model.clone()),
        }))
        .await?;
        let (request, earlier) = recovered_requests(&note);
        let projection = Projection::new(note.sent_at.unwrap_or_else(now), false);
        self.active = Some(Active {
            id,
            prompt: 1,
            request,
            earlier,
            ..Active::new(input, &self.session, sink, process.clone(), projection)
        });
        if let (Some(active), Some(records), Some(sent)) =
            (self.active.as_mut(), self.records.as_mut(), note.sent_at)
        {
            let mark = note
                .state
                .as_ref()
                .and_then(|state| state["recordMark"].as_i64())
                .unwrap_or(-1);
            let checkpoint = note
                .state
                .as_ref()
                .and_then(|state| state.get("records"))
                .cloned();
            if let Some(checkpoint) = checkpoint {
                records
                    .restore(
                        &native,
                        serde_json::from_value(checkpoint)?,
                        active.sink.as_ref(),
                    )
                    .await?;
            } else {
                records.start_turn();
                records.begin(&native);
            }
            active.record_position = note.from;
            let from = note
                .state
                .as_ref()
                .and_then(|state| state["recordFrom"].as_i64())
                .unwrap_or(mark);
            active.record = Some(Record {
                from,
                mark,
                sent,
                candidate: None,
                next: Instant::now() + RECORD_LOOK,
            });
            if records
                .replay_through(note.from, active.sink.as_ref())
                .await?
            {
                active.projection.external_tool();
            }
        }
        self.set_busy();
        self.shared.listen(process.id, &self.session);
        Ok(())
    }

    /// A turn the agent began on its own, taken here with what it said so far.
    async fn take_own(&mut self, input: TurnInput, sink: Arc<dyn TurnSink>) -> io::Result<()> {
        if input.start_cancel.is_cancelled() {
            self.turn_away().await;
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "The turn was stopped before it was taken.",
            ));
        }
        let own = self.own.take();
        let process = self.live_process();
        let (Some(own), Some(process)) = (own.filter(|own| !own.turned_away), process) else {
            let done = TurnResult {
                outcome: Outcome::Succeeded,
                took_prompt: false,
                missed: vec![],
            };
            sink.event(envelope(TurnEvent::Finished(done))).await?;
            return Ok(());
        };
        sink.event(envelope(TurnEvent::StepStarted {
            model: Some(input.model.clone()),
        }))
        .await?;
        self.active = Some(Active {
            own: true,
            record: self.records.as_mut().map(|records| {
                records.start_turn();
                records.begin(self.native.as_deref().unwrap_or_default());
                Record {
                    from: i64::MAX,
                    mark: i64::MAX,
                    sent: now(),
                    candidate: None,
                    next: Instant::now() + RECORD_LOOK,
                }
            }),
            quiet: Some(Instant::now() + OWN_QUIET),
            ..Active::new(&input, &self.session, sink, process, Projection::new(own.started, false))
        });
        self.set_busy();
        for update in own.updates {
            self.update(update).await?;
        }
        Ok(())
    }

    async fn restore_idle(&mut self, process: Arc<Process>, note: Value) {
        let Some(native) = self.native.clone() else {
            return;
        };
        self.setup = Setup::read(&note["setup"]);
        if let Some(relay) = &self.relay {
            relay.resume(&self.session, self.holder);
        }
        self.shared
            .opened(&process, &self.session, Some(&native), false);
        self.process = Some(process.clone());
        self.set_busy();
    }

    async fn event(&mut self, event: Event) -> io::Result<()> {
        match event {
            Event::Update {
                process,
                update,
                sequence,
            } => {
                if self
                    .process
                    .as_ref()
                    .is_some_and(|current| current.id == process)
                {
                    self.replay_records(sequence.saturating_sub(1)).await?;
                    self.update(update).await?;
                    self.replay_records(sequence).await?;
                    if let Some(active) = self.active.as_mut() {
                        active.record_position = sequence;
                    }
                }
            }
            Event::Request {
                process,
                id,
                method,
                params,
                sequence,
            } => self.request(process, id, method, params, sequence).await,
            Event::Answer {
                process,
                id,
                answer,
            } => {
                let ours = self.active.as_ref().is_some_and(|active| {
                    active.process.id == process && active.request.as_ref() == Some(&id)
                });
                if ours {
                    let answer = answer.map_err(|error| Failure::Refused(error));
                    self.prompt_answered(answer).await?;
                } else if let (Some(active), Ok(answer)) = (self.active.as_mut(), &answer)
                    && active.process.id == process
                    && active.earlier.contains(&id)
                    && self.shared.flavour.reports_prompt_usage()
                {
                    active.projection.answered(answer);
                }
            }
            Event::Gap => {
                if let Some(active) = &self.active {
                    active.sink.event(envelope(TurnEvent::ReplayGap)).await?;
                }
            }
            Event::Stopped { process, exit } => self.stopped(process, exit).await?,
        }
        Ok(())
    }

    /// An update of its session's, or a subagent's session.
    async fn update(&mut self, update: SessionUpdate) -> io::Result<()> {
        if update.replay {
            return Ok(());
        }
        let ours = match (&update.session, &self.native) {
            (Some(session), Some(native)) => session == native,
            _ => true,
        };
        if let wire::Update::Title(title) = &update.update {
            if ours && let Some(active) = &mut self.active
                && let Some(opening) = &active.opening
                && !opening.starts_with(title.trim_end_matches(['.', '…']).trim_end())
            {
                active.title = Some(title.clone());
            }
            return Ok(());
        }
        if ours {
            match &update.update {
                crate::acp::wire::Update::ConfigOptions(options) => {
                    self.setup.set("configOptions", options.clone())
                }
                crate::acp::wire::Update::Mode(mode) => self.setup.set("kuvoMode", mode.clone()),
                _ => {}
            }
        }
        if ours && matches!(update.update, crate::acp::wire::Update::Chunk { .. } | crate::acp::wire::Update::Tool(_)) {
            // (At work again: what's sent now waits for the next look at its record.)
            self.steerable.store(false, Ordering::Relaxed);
        }
        let Some(active) = self.active.as_mut() else {
            if ours && self.native.is_some() {
                self.own_update(update).await;
            }
            return Ok(());
        };
        let events = if ours {
            let native = self.native.clone().unwrap_or_default();
            let flavour = self.shared.flavour.clone();
            let cx = Context {
                flavour: flavour.as_ref(),
                directory: &self.directory,
                model: &active.model,
                native: &native,
                known: &self.known,
            };
            active.projection.update(&update.update, &cx)
        } else {
            let native = update.session.as_deref().unwrap_or("");
            let mut events = active.projection.child(native, &update.update);
            for event in &mut events {
                if let TurnEvent::Tool {
                    id,
                    state: crate::session::ToolState::Running { input },
                    metadata,
                    ..
                } = event
                {
                    let handle = active
                        .sink
                        .subagent(crate::subagent::Task {
                            native_id: None,
                            requested_model: None,
                            call: id.clone(),
                            title: input["description"]
                                .as_str()
                                .unwrap_or("A subagent's task")
                                .into(),
                            prompt: input["prompt"].as_str().map(str::to_owned),
                            agent: None,
                            model: crate::session::ModelRef {
                                provider: active.provider.clone(),
                                id: active.model.clone(),
                                variant: active.variant.clone(),
                            },
                            background: false,
                            messages: crate::subagent::Messages::unavailable(),
                        })
                        .await?;
                    metadata.insert("sessionID".into(), json!(handle.id()));
                    active
                        .projection
                        .associate_child(native, handle.id().into());
                    active.children.insert(
                        native.into(),
                        ChildLane {
                            handle,
                            projection: Projection::new(now(), false),
                        },
                    );
                }
            }
            if let Some(child) = active.children.get_mut(native) {
                let cx = Context {
                    flavour: self.shared.flavour.as_ref(),
                    directory: &self.directory,
                    model: &active.model,
                    native,
                    known: &self.known,
                };
                for event in child.projection.update(&update.update, &cx) {
                    child.handle.event(event).await?;
                }
            }
            events
        };
        if let Some(active) = self.active.as_mut().filter(|active| active.own && !active.stopping) {
            // (A call of it can say nothing for long: that's no end.)
            let calls = active.projection.calls_run()
                || active.children.values().any(|child| child.projection.calls_run());
            active.quiet = (!calls).then(|| Instant::now() + OWN_QUIET);
        }
        self.emit(events).await
    }

    async fn emit(&mut self, events: Vec<TurnEvent>) -> io::Result<()> {
        let Some(sink) = self.active.as_ref().map(|active| active.sink.clone()) else {
            return Ok(());
        };
        for event in events {
            sink.event(envelope(event)).await?;
        }
        Ok(())
    }

    /// An update with no turn here: the start of one the agent began on its own asks the
    /// resident to take it.
    async fn own_update(&mut self, update: SessionUpdate) {
        if let Some(own) = &mut self.own {
            if own.turned_away {
                own.forget_at = Some(Instant::now() + OWN_QUIET);
            } else {
                own.updates.push(update);
            }
            return;
        }
        if !update.update.begins_work() {
            return;
        }
        self.own = Some(Own {
            updates: vec![update],
            turned_away: false,
            started: now(),
            forget_at: None,
        });
        let (own_turns, session, provider) = (
            self.own_turns.clone(),
            self.session.clone(),
            self.shared.provider.clone(),
        );
        self.asks.spawn(async move {
            Settled::Offered(own_turns.offer(&session, &provider).await)
        });
    }

    /// A turn it began on its own that isn't taken: it stops (nothing would show what it does).
    async fn turn_away(&mut self) {
        let Some(own) = self.own.as_mut().filter(|own| !own.turned_away) else {
            return;
        };
        own.turned_away = true;
        own.forget_at = Some(Instant::now() + OWN_QUIET);
        self.cancel_native().await;
    }

    async fn cancel_native(&self) {
        if let (Some(process), Some(native)) = (self.live_process(), &self.native) {
            process
                .rpc
                .notify("session/cancel", Some(json!({"sessionId": native})))
                .await;
        }
    }

    /// The agent's request, answered off this task so what it says meanwhile still comes.
    async fn request(
        &mut self,
        process: Arc<Process>,
        id: Value,
        method: String,
        params: Value,
        sequence: u64,
    ) {
        let id = Asked { id, sequence };
        // What it asks can be the first it says of a message, and the person's answer can take long:
        // that it has the message is saved first.
        if let Some(active) = self.active.as_mut().filter(|active| active.prompt > 0)
            && !std::mem::replace(&mut active.asked, true)
        {
            let _ = active.sink.event(envelope(TurnEvent::PromptStarted)).await;
        }
        let flavour = self.shared.flavour.clone();
        let stable = process.ask_name(sequence);
        let name = self.shared.name();
        let sink = self.active.as_ref().map(|active| active.sink.clone());
        match method.as_str() {
            "session/request_permission" => self.permission(process, id, stable, params),
            "fs/read_text_file" | "fs/write_text_file" if flavour.file_system() => {
                self.file(process, id, stable, method, params)
            }
            "elicitation/create" => {
                self.asks.spawn(async move {
                    let answer = match sink {
                        Some(sink) => crate::codex::elicitation_form(
                            sink.as_ref(),
                            stable,
                            name,
                            &params,
                        )
                        .await
                        .unwrap_or_else(|_| json!({"action": "decline"})),
                        None => json!({"action": "decline"}),
                    };
                    Settled::plain(process, id, answer)
                });
            }
            _ => {
                if let Some(active) = &self.active
                    && !method.starts_with("terminal/")
                {
                    let words =
                        format!("{name} asked Kuvo for something it can't do yet ({method}).");
                    let _ = active.sink.event(envelope(TurnEvent::Notice(words))).await;
                }
                process
                    .rpc
                    .answer(id, Err(RpcError::not_found(&method)))
                    .await;
            }
        }
    }

    /// A permission ask (`stable`: what Kuvo calls it): shown on its step, your answer told back
    /// as the option it offered (never its "always", which Kuvo keeps). Antigravity's questions
    /// come this way too.
    fn permission(&mut self, process: Arc<Process>, id: Asked, stable: String, params: Value) {
        let options: Vec<(String, String, String)> = params["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|option| {
                let id = option["optionId"].as_str()?.to_owned();
                let name = option["name"].as_str().unwrap_or(&id).to_owned();
                Some((id, option["kind"].as_str().unwrap_or("").to_owned(), name))
            })
            .collect();
        let Some(active) = &self.active else {
            self.asks
                .spawn(async move { Settled::plain(process, id, cancelled()) });
            return;
        };
        let sink = active.sink.clone();
        let mut call: Call = params["toolCall"]["toolCallId"]
            .as_str()
            .and_then(|call| active.projection.call(call))
            .cloned()
            .unwrap_or_default();
        tools::merge(
            &mut call,
            params["toolCall"].as_object().unwrap_or(&Map::new()),
        );
        let call_id = tools::id(&call).to_owned();
        if tools::is_question(&call) {
            let ask = QuestionAsk {
                id: stable,
                title: "Question".into(),
                fields: vec![Field {
                    key: "answer".into(),
                    title: Some("Question".into()),
                    description: Some(tools::title(&call).to_owned()),
                    required: true,
                    kind: FieldKind::String {
                        options: options
                            .iter()
                            .map(|(value, _, label)| FormOption {
                                value: value.clone(),
                                label: label.clone(),
                                description: None,
                            })
                            .collect(),
                        custom: false,
                        format: None,
                    },
                }],
                tool_call_id: Some(call_id.clone()),
                metadata: Map::new(),
            };
            self.asks.spawn(async move {
                let (answer, declined) = match sink.post_question(ask).await {
                    Ok(Answer::Submitted(values)) => {
                        match values.get("answer").and_then(Value::as_str) {
                            Some(chosen) => (
                                json!({"outcome": {"outcome": "selected", "optionId": chosen}}),
                                None,
                            ),
                            None => (cancelled(), None),
                        }
                    }
                    // (It can only hear cancelled: its step says what became of it.)
                    Ok(Answer::Dismissed { reason }) => {
                        (cancelled(), reason.map(|words| (call_id, words)))
                    }
                    Ok(Answer::Queued { .. }) | Err(_) => (cancelled(), None),
                };
                Settled::Asked {
                    process,
                    id,
                    answer: Ok(answer),
                    after: After {
                        declined,
                        ..After::default()
                    },
                    cancellable: true,
                }
            });
            return;
        }
        let (name, args) = tools::kuvo_tool(&call, &self.known);
        let action = crate::tool_relay::integration_action(&name, &args)
            .unwrap_or_else(|| tools::permission_action(&call, &name));
        let resources = tools::resources(&call);
        let mut metadata = Map::new();
        let files: Vec<Value> = call
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|part| part["type"] == "diff" && part["path"].is_string())
            .map(|part| {
                crate::file_change::file_change(
                    part["path"].as_str().unwrap_or(""),
                    part["oldText"].as_str(),
                    Some(part["newText"].as_str().unwrap_or("")),
                )
            })
            .collect();
        if !files.is_empty() {
            metadata.insert("files".into(), files.into());
        }
        let ask = PermissionAsk {
            id: stable,
            tool_call_id: Some(call_id.clone()),
            unclassified: !tools::classified(&action),
            action: action.clone(),
            resources: resources.clone(),
            save: Vec::new(),
            message: Some(tools::title(&call).to_owned()).filter(|title| !title.is_empty()),
            metadata,
            already_weighed: false,
        };
        self.asks.spawn(async move {
            // Refused by your settings, not by you: told why, it carries on.
            let automatic = matches!(
                sink.preflight(ask.clone(), false).await,
                Ok(Preflight::Deny | Preflight::PathRefused)
            );
            let decision = sink.permission(ask).await;
            let pick = |kinds: &[&str]| {
                kinds
                    .iter()
                    .find_map(|kind| options.iter().find(|(_, of, _)| of == kind))
                    .map(|(id, _, _)| id.clone())
            };
            let (option, after) = match decision {
                Ok(reply) if reply.decision == Decision::Reject => {
                    let refused = automatic.then(|| tools::refused_what(&action, &resources));
                    let why = reply.words().unwrap_or("Declined.").to_owned();
                    (
                        pick(&["reject_once", "reject_always"]),
                        After {
                            declined: Some((call_id, why)),
                            refused,
                            ..After::default()
                        },
                    )
                }
                Ok(_) => (pick(&["allow_once", "allow_always"]), After::default()),
                Err(_) => (None, After::default()),
            };
            let answer = option.map_or_else(
                cancelled,
                |option| json!({"outcome": {"outcome": "selected", "optionId": option}}),
            );
            Settled::Asked {
                process,
                id,
                answer: Ok(answer),
                after,
                cancellable: true,
            }
        });
    }

    /// A file the agent reads or writes through Kuvo: as your rules say, asking when they ask.
    /// Between turns it goes by the last turn's rules, with no one to ask (what they'd ask about
    /// is refused); with no turn here yet, there are no rules to go by, and it's refused.
    fn file(
        &mut self,
        process: Arc<Process>,
        id: Asked,
        stable: String,
        method: String,
        params: Value,
    ) {
        let path = self.directory.join(params["path"].as_str().unwrap_or(""));
        let rules: Option<Arc<dyn AskSink>> = match &self.active {
            Some(active) => Some(active.sink.clone()),
            None => self.last_rules.clone(),
        };
        self.asks.spawn(async move {
            let not_allowed = || RpcError::new(-32000, crate::permissions::NOT_ALLOWED);
            let resources = vec![path.to_string_lossy().into_owned()];
            let ask = |action: &str| PermissionAsk {
                id: stable.clone(),
                tool_call_id: None,
                action: action.into(),
                resources: resources.clone(),
                save: Vec::new(),
                message: None,
                metadata: Map::new(),
                already_weighed: false,
                unclassified: false,
            };
            let mut after = After::default();
            let action = if method == "fs/write_text_file" { "edit" } else { "read" };
            // What your rules say of it; with none to go by, or none read, it's refused, and said so.
            let verdict = match &rules {
                None => Err(RpcError::new(-32000, "Kuvo can't check this against your settings until your next message.")),
                Some(rules) => rules.preflight(ask(action), false).await.map(|verdict| (verdict, rules)).map_err(|error| RpcError::new(-32000, format!("Kuvo couldn't check this against your settings: {error}"))),
            };
            let answer = if method == "fs/write_text_file" {
                // (It asked before writing, as an edit: what your rules refuse still doesn't happen.)
                match verdict {
                    Err(error) => Err(error),
                    Ok((Preflight::Deny, _)) => Err(not_allowed()),
                    Ok((Preflight::PathRefused, _)) => Err(RpcError::new(-32000, kuvo_os::given_path::REFUSAL)),
                    Ok(_) => write_file(&path, params["content"].as_str().unwrap_or("")).await.map(|()| json!({})).map_err(|error| RpcError::new(-32000, error.to_string())),
                }
            } else {
                // (It doesn't ask before reading: your rules for reading, and for outside the project, do.)
                let allowed = match verdict {
                    Err(error) => Err(error),
                    Ok((Preflight::NoOverride, _)) => Ok(()),
                    Ok((Preflight::Deny, _)) => Err(not_allowed()),
                    Ok((Preflight::PathRefused, _)) => Err(RpcError::new(-32000, kuvo_os::given_path::REFUSAL)),
                    Ok((Preflight::Ask, rules)) => match rules.permission(ask("read")).await {
                        Ok(reply) if reply.decision == Decision::Reject => {
                            Err(RpcError::new(-32000, reply.words().unwrap_or("Declined.")))
                        }
                        Ok(_) => Ok(()),
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => Err(RpcError::new(-32000, e.to_string())),
                        Err(_) => Err(RpcError::new(-32000, "Declined.")),
                    },
                };
                match allowed {
                    Err(error) => Err(error),
                    Ok(()) => match tokio::fs::read_to_string(&path).await {
                        Ok(text) => {
                            let text = lines(&text, params["line"].as_u64(), params["limit"].as_u64());
                            after.served = Some((path.clone(), Served::Text(text.clone())));
                            Ok(json!({"content": text}))
                        }
                        Err(error) => {
                            let words = if error.kind() == io::ErrorKind::NotFound { "There's no such file.".to_owned() } else { error.to_string() };
                            after.served = Some((path.clone(), Served::Error(words.clone())));
                            Err(RpcError::new(-32002, words))
                        }
                    },
                }
            };
            Settled::Asked { process, id, answer, after, cancellable: false }
        });
    }

    async fn settled(&mut self, settled: Settled) -> io::Result<()> {
        match settled {
            Settled::Asked {
                process,
                id,
                answer,
                after,
                cancellable,
            } => {
                let stopping = self.active.as_ref().is_some_and(|active| active.stopping);
                // Stopped meanwhile: it hears its ask was cancelled, not that you said no.
                let answer = if cancellable && stopping {
                    Ok(cancelled())
                } else {
                    answer
                };
                process.rpc.answer(id, answer).await;
                let native = self.native.clone().unwrap_or_default();
                let flavour = self.shared.flavour.clone();
                let mut events = Vec::new();
                if let Some(active) = self.active.as_mut() {
                    if let Some((call, words)) = after.declined {
                        active.projection.declined.insert(call, words);
                    }
                    if let Some(refused) = after.refused {
                        active.refused = Some(refused);
                    } else if after.served.is_none() {
                        active.refused = None;
                    }
                    if let Some((path, served)) = after.served {
                        let cx = Context {
                            flavour: flavour.as_ref(),
                            directory: &self.directory,
                            model: &active.model,
                            native: &native,
                            known: &self.known,
                        };
                        events = active.projection.served(&path, served, &cx);
                    }
                }
                self.emit(events).await?;
            }
            Settled::Offered(taken) => {
                if !taken {
                    self.turn_away().await;
                }
            }
        }
        Ok(())
    }

    /// The answer to the turn's prompt: its end.
    async fn prompt_answered(&mut self, answer: Result<Value, Failure>) -> io::Result<()> {
        let name = self.shared.name();
        let outcome = match answer {
            Ok(result) => {
                let counts = self.shared.flavour.reports_prompt_usage();
                if let Some(active) = &mut self.active {
                    active.answered = true;
                    if counts {
                        active.projection.answered(&result);
                    }
                }
                match result["stopReason"].as_str() {
                    Some("rate_limit") => self.limited(Some(format!(
                        "You've reached your {name} usage limit for now."
                    ))),
                    Some("cancelled") => Outcome::Interrupted,
                    _ => Outcome::Succeeded,
                }
            }
            Err(Failure::Refused(error)) => {
                if let Some(active) = self.active.as_ref().filter(|a| a.prompt == 1) {
                    active.sink.refused();
                }
                let words = error
                    .data
                    .as_ref()
                    .and_then(|data| data["message"].as_str())
                    .unwrap_or(&error.message)
                    .to_owned();
                let lower = words.to_ascii_lowercase();
                if let Some(error) = billing(&error) {
                    Outcome::Failed(error)
                } else if error.code == -32003 || LIMIT_WORDS.iter().any(|limit| lower.contains(limit)) {
                    self.limited(Some(words))
                } else {
                    Outcome::Failed(failure(words))
                }
            }
            Err(Failure::TookTooLong(what)) => {
                Outcome::Failed(failure(format!("{what} took too long.")))
            }
            // (Gone: how it ended comes as it stops.)
            Err(Failure::Closed(_)) => return Ok(()),
        };
        self.end(outcome).await
    }

    /// A usage limit: the account's, or (Antigravity) the model's.
    fn limited(&self, words: Option<String>) -> Outcome {
        let name = self.shared.name();
        let scope = self.shared.flavour.limit_scope();
        let resets_at = words.as_deref().and_then(|words| {
            kuvo_store::time_labels::resets_in(
                &words.replace(['#', '*', '_', '>', '`'], " "),
                now(),
            )
        });
        let message = match scope {
            crate::session::LimitScope::Model => {
                format!("You've reached your {name} usage limit for this model.")
            }
            crate::session::LimitScope::Provider => {
                words.unwrap_or_else(|| format!("You've reached your {name} usage limit for now."))
            }
        };
        Outcome::Failed(TurnError {
            kind: "limit".into(),
            message,
            status: None,
            limit: Some(Limit {
                scope,
                resets_at,
                brief: false,
            }),
        })
    }

    /// Its process stopped: a turn on it fails (or, its access ended partway, carries on in a new
    /// one); its session is opened again for the next.
    async fn stopped(&mut self, process: u64, exit: Exit) -> io::Result<()> {
        if self
            .process
            .as_ref()
            .is_some_and(|current| current.id == process)
        {
            self.process = None;
            self.opened_with = None;
            self.set_busy();
        }
        let Some(active) = self.active.as_mut() else {
            return Ok(());
        };
        if active.process.id != process {
            return Ok(());
        }
        if exit.asks_sign_in && !exit.connection_lost && !exit.young && !active.renewed {
            active.renewed = true;
            active.replaced = Some(process);
            return self.renew().await;
        }
        let said = if exit.said.trim().is_empty() {
            format!("{} stopped.", self.shared.name())
        } else {
            exit.said
        };
        let outcome = if exit.by_itself {
            Outcome::AgentExited(Some(failure(said)))
        } else {
            let mut error = failure(said);
            if exit.connection_lost {
                error.kind = "agent-connection-lost".into();
            }
            Outcome::Failed(error)
        };
        self.end(outcome).await
    }

    /// Its access ran out partway and it asked for a new sign-in: started again, it renews it from
    /// the sign-in it keeps, takes up its conversation, and carries on.
    async fn renew(&mut self) -> io::Result<()> {
        let Some(active) = &self.active else {
            return Ok(());
        };
        let (model, variant, mode, compact, cancel) = (
            active.model.clone(),
            active.variant.clone(),
            active.mode.clone(),
            active.compact,
            active.start_cancel.clone(),
        );
        let name = self.shared.name();
        let provider = active.provider.clone();
        let sink = active.sink.clone();
        match self.ensure_open(&model, &mode, &cancel, sink.as_ref()).await {
            Err(_) if cancel.is_cancelled() => return self.end(Outcome::Interrupted).await,
            Err(error) => return self.end(Outcome::Failed(TurnError::starting(&provider, &error))).await,
            Ok(true) => return self.end(Outcome::Failed(failure(format!("{name} started again and couldn't take up this conversation. Send your message again.")))).await,
            Ok(false) => {}
        }
        let Some(process) = self.process.clone() else {
            return Ok(());
        };
        let native = self.native.clone().unwrap_or_default();
        let flavour = self.shared.flavour.clone();
        let _ = flavour
            .select_model(
                &process.rpc,
                &native,
                &model,
                variant.as_deref(),
                &mut self.setup,
                process.credential.as_deref(),
            )
            .await;
        if let Err(error) = flavour
            .select_mode(&process.rpc, &native, &mode, &mut self.setup)
            .await
        {
            return self.end(Outcome::Failed(TurnError::starting(&provider, &error))).await;
        }
        if let Some(active) = self.active.as_mut() {
            active.process = process;
        }
        let text = if compact {
            "/compact"
        } else {
            "<system-reminder>Your connection was renewed partway through your work, and what was under way then was cut off. Carry on with the task from where you were.</system-reminder>"
        };
        self.prompt(vec![json!({"type": "text", "text": text})])
            .await
    }

    /// A message for the turn under way: the answer of Kuvo's own call that waits for the person,
    /// or another prompt, while it only waits on what it left running.
    async fn steer(&mut self, turn: &str, prompt: Prompt) -> io::Result<Steer> {
        let under_way = self.active.as_ref().is_some_and(|active| {
            active.id == turn && !active.stopping && !active.own && !active.process.closed()
        });
        if under_way && self.person_waits.holds(&self.session) {
            let told = self.state.get("acpInstructions").and_then(Value::as_str).unwrap_or_default().to_owned();
            // (Its pictures as the files they're kept in: a tool's answer is words.)
            let (content, _) = self.prompt_content(&prompt, &told, false).await;
            let words = content.first().and_then(|part| part["text"].as_str()).unwrap_or_default();
            if self.person_waits.give(&self.session, words) {
                self.emit(vec![TurnEvent::Message { id: prompt.id, read: crate::session::MessageRead::AfterStep }]).await?;
                return Ok(Steer::Accepted);
            }
        }
        let taken = self.steerable.load(Ordering::Relaxed)
            && under_way;
        if !taken {
            return Ok(Steer::Declined);
        }
        // (Looked at again now: the command may have ended since, agy at work on its result.)
        self.read_children().await?;
        let still = match (&self.active, &self.records) {
            (Some(active), Some(records)) => active
                .record
                .as_ref()
                .is_some_and(|record| records.waiting_on_tasks(record.from, record.mark)),
            _ => false,
        };
        if !still {
            self.steerable.store(false, Ordering::Relaxed);
            return Ok(Steer::Declined);
        }
        // (Its next look at the record says whether it waits again: not before agy has it.)
        self.steerable.store(false, Ordering::Relaxed);
        let Some(active) = self.active.as_ref() else {
            return Ok(Steer::Declined);
        };
        let images = active.process.capabilities().images;
        // (The instructions went with the turn's first prompt: none with this one.)
        let told = self
            .state
            .get("acpInstructions")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let (content, _) = self.prompt_content(&prompt, &told, images).await;
        let message = prompt.id;
        self.prompt(content).await?;
        let sent = self
            .active
            .as_ref()
            .is_some_and(|active| active.id == turn && active.request.is_some());
        if !sent {
            return Ok(Steer::Declined);
        }
        let native = self.native.clone().unwrap_or_default();
        let flavour = self.shared.flavour.clone();
        if let Some(active) = self.active.as_mut() {
            let cx = Context {
                flavour: flavour.as_ref(),
                directory: &self.directory,
                model: &active.model,
                native: &native,
                known: &self.known,
            };
            let events = active.projection.prompted(message, &cx);
            self.emit(events).await?;
        }
        Ok(Steer::Accepted)
    }

    /// Stop: what it asks is withdrawn (it hears each was cancelled) and it's told to cancel; a
    /// turn that hasn't ended a while later ends as stopped.
    async fn interrupt(&mut self, turn: &str) -> io::Result<()> {
        let Some(active) = self.active.as_mut().filter(|active| active.id == turn) else {
            return Ok(());
        };
        active.stopping = true;
        active.quiet = Some(Instant::now() + STOP);
        let _ = active.sink.cancel_asks().await;
        self.cancel_native().await;
        Ok(())
    }

    /// Its agent ends what it left running as it's stopped, and only its own record says whether
    /// it left anything: read again now.
    async fn leave(&mut self, turn: &str) -> io::Result<Leave> {
        if !self.active.as_ref().is_some_and(|active| active.id == turn && !active.stopping && !active.own) {
            return Ok(Leave::Never);
        }
        self.read_children().await?;
        let record = self.active.as_ref().and_then(|active| active.record.as_ref());
        Ok(match self.records.as_ref().zip(record).and_then(|(records, record)| records.left_running(record.from, record.mark)) {
            Some(false) => Leave::Now,
            Some(true) => Leave::LeftRunning,
            None => Leave::Never,
        })
    }

    async fn expired(&mut self) -> io::Result<()> {
        let now = Instant::now();
        if self
            .own
            .as_ref()
            .and_then(|own| own.forget_at)
            .is_some_and(|at| at <= now)
        {
            if self.own.as_ref().is_some_and(|own| own.turned_away) {
                self.own = None;
            } else if let Some(own) = &mut self.own {
                own.forget_at = None;
            }
        }
        if self
            .active
            .as_ref()
            .and_then(|active| active.record.as_ref())
            .is_some_and(|record| record.next <= now)
        {
            self.look_at_record().await?;
        }
        let Some(active) = &self.active else {
            self.deadline = None;
            return Ok(());
        };
        if active.quiet.is_some_and(|at| at <= now) {
            if active.stopping {
                // Still not over: stopped here, and its process (if nothing else is on it) too.
                self.stale = true;
                active.process.retire();
                self.end(Outcome::Interrupted).await?;
                self.shared.stop_quiet().await;
            } else {
                // An own turn gone quiet: over.
                self.end(Outcome::Succeeded).await?;
            }
        }
        Ok(())
    }

    async fn prepare_records(&mut self) -> io::Result<()> {
        if self.active.is_none() || self.records.is_none() {
            return Ok(());
        }
        self.read_children().await?;
        let Some(records) = &mut self.records else {
            return Ok(());
        };
        let checkpoint = records.prepare();
        let Some(active) = &self.active else {
            return Ok(());
        };
        let Some(native) = self.native.as_deref() else {
            return Ok(());
        };
        if let Some(mut note) = active.process.turn_note(native) {
            if !note["state"].is_object() {
                note["state"] = json!({});
            }
            note["state"]["records"] = serde_json::to_value(checkpoint)?;
            if let Some(record) = active.record.as_ref() {
                note["state"]["recordMark"] = json!(record.mark);
                note["state"]["recordFrom"] = json!(record.from);
            }
            active.process.note_turn(native, note).await;
        }
        Ok(())
    }

    async fn replay_records(&mut self, position: u64) -> io::Result<()> {
        if let (Some(active), Some(records)) = (self.active.as_mut(), self.records.as_mut())
            && records
                .replay_through(position, active.sink.as_ref())
                .await?
        {
            active.projection.external_tool();
        }
        Ok(())
    }

    /// The same reader discovers child steps and the prompt's own durable answer.
    async fn read_children(&mut self) -> io::Result<()> {
        let (Some(records), Some(active)) = (&mut self.records, &mut self.active) else {
            return Ok(());
        };
        let native = self.native.as_deref().unwrap_or_default();
        let model = crate::session::ModelRef {
            provider: active.provider.clone(),
            id: active.model.clone(),
            variant: active.variant.clone(),
        };
        if records
            .poll(native, active.sink.as_ref(), &model, active.record_position)
            .await?
        {
            active.projection.external_tool();
        }
        Ok(())
    }
    async fn look_at_record(&mut self) -> io::Result<()> {
        self.read_children().await?;
        let (Some(active), Some(records)) = (&mut self.active, &self.records) else {
            return Ok(());
        };
        let Some(record) = active.record.as_mut() else {
            return Ok(());
        };
        // Looked at again a second from now: not on every pass of the loop, which would keep a
        // core busy for as long as the turn runs.
        record.next = Instant::now() + RECORD_LOOK;
        if active.stopping || active.own {
            return Ok(());
        }
        let waiting = self.shared.flavour.prompts_while_left_running()
            && active.request.is_some()
            && records.waiting_on_tasks(record.from, record.mark);
        if waiting && !self.steerable.swap(true, Ordering::Relaxed) {
            // (What waits to go into the turn is looked at now.)
            let sink = active.sink.clone();
            sink.event(envelope(TurnEvent::StepBoundary)).await?;
            return Ok(());
        } else if !waiting {
            self.steerable.store(false, Ordering::Relaxed);
        }
        let candidate = records.answer(
            record.from,
            record.mark,
            record.sent,
            &active.projection.said,
            active.projection.said_length,
        );
        if candidate.is_none() || candidate != record.candidate {
            record.candidate = candidate;
            return Ok(());
        }
        active.answered = true;
        active.process.retire();
        self.stale = true;
        self.end(Outcome::Succeeded).await
    }

    /// It stopped because Kuvo refused a tool by your settings (it takes any no as yours): told
    /// why, it carries on. Not after a no of yours, Stop, or a few times this turn.
    async fn carry_on(&mut self) -> io::Result<bool> {
        let Some(active) = self.active.as_mut() else {
            return Ok(false);
        };
        let Some(refused) = active.refused.take() else {
            return Ok(false);
        };
        if active.own || active.stopping || active.carried_on >= CARRY_ON {
            return Ok(false);
        }
        active.carried_on += 1;
        let text = format!(
            "<system-reminder>Kuvo didn't allow {refused}: the user's settings (Settings › Permissions, the session's agent, or read-only permissions) don't allow it here. The user didn't stop you. Carry on with the task without it, or say what you'd need.</system-reminder>"
        );
        Box::pin(self.prompt(vec![json!({"type": "text", "text": text})])).await?;
        Ok(true)
    }

    /// The turn ends as `outcome`.
    async fn end(&mut self, mut outcome: Outcome) -> io::Result<()> {
        let flavour = self.shared.flavour.clone();
        if let Some(active) = &self.active
            && matches!(outcome, Outcome::Succeeded)
            && !active.own
            && !active.projection.said.is_empty()
            && flavour.limit_reply(&active.projection.said)
        {
            // Done, with words since its last step that only say its plan is at its limit: at the
            // start of a turn, or partway through one (#5631).
            outcome = self.limited(Some(active.projection.said.clone()));
        }
        if matches!(outcome, Outcome::Interrupted) && self.carry_on().await? {
            return Ok(());
        }
        // A fast native prompt may finish before its first record deadline.
        self.replay_records(u64::MAX).await?;
        if let Err(error) = self.read_children().await {
            eprintln!("Reading Antigravity's child records: {error}");
        }
        if let Some(records) = self.records.as_mut()
            && let Err(error) = records.end(&outcome).await
        {
            eprintln!("Finishing Antigravity's child records: {error}");
        }
        let Some(mut active) = self.active.take() else {
            return Ok(());
        };
        self.steerable.store(false, Ordering::Relaxed);
        // (What a stopped call never answered with isn't a later call's answer.)
        self.person_waits.take_words(&self.session);
        let native = self.native.clone().unwrap_or_default();
        if !active.process.closed() {
            active.process.close_children(&native);
        }
        // The instructions went with a message it took.
        let failed = matches!(outcome, Outcome::Failed(_) | Outcome::AgentExited(_));
        if let Some(instructed) = active
            .instructed
            .take()
            .filter(|_| !failed || active.projection.heard || active.asked)
        {
            self.state
                .insert("acpInstructions".into(), instructed.into());
            self.state.remove("acpInstructed");
            active.sink.save_state(self.state.clone()).await?;
        }
        let cx = Context {
            flavour: flavour.as_ref(),
            directory: &self.directory,
            model: &active.model,
            native: &native,
            known: &self.known,
        };
        for (native, mut child) in active.children.drain() {
            let cx = Context {
                native: &native,
                ..cx
            };
            for event in child.projection.end(&cx) {
                child.handle.event(event).await?;
            }
            child
                .handle
                .finish(
                    if !active.stopping && matches!(outcome, Outcome::Succeeded) {
                        Outcome::Succeeded
                    } else {
                        Outcome::Interrupted
                    },
                )
                .await?;
        }
        let mut events = active.projection.end(&cx);
        if active.compact && matches!(outcome, Outcome::Succeeded) && !active.stopping {
            // (What it said it held was the conversation before: how full it is now is said with
            // the next message.)
            events.push(TurnEvent::ContextCleared);
        }
        if !active.stopping && matches!(outcome, Outcome::Succeeded) && let Some(title) = active.title.take() {
            events.push(TurnEvent::Titled(title));
        }
        let outcome = if active.stopping && !matches!(outcome, Outcome::Failed(_)) {
            Outcome::Interrupted
        } else {
            outcome
        };
        let took_prompt = active.projection.heard || active.asked || active.answered;
        events.push(TurnEvent::Finished(TurnResult {
            outcome,
            took_prompt,
            missed: vec![],
        }));
        for event in events {
            active.sink.event(envelope(event)).await?;
        }
        if !active.process.closed() {
            active.process.end_turn(&native, active.request.as_ref()).await;
            active.process.touch();
        }
        self.set_busy();
        Ok(())
    }

    /// Stops what the agent does for this conversation now.
    async fn finish(&mut self, outcome: Outcome) -> io::Result<()> {
        if let Some(active) = &mut self.active {
            active.refused = None;
        }
        self.end(outcome).await
    }
}

fn cancelled() -> Value {
    json!({"outcome": {"outcome": "cancelled"}})
}

fn is_auth(error: &RpcError) -> bool {
    let words = error.message.to_ascii_lowercase();
    words.contains("auth") || words.contains("sign in") || words.contains("login")
}

fn auth_needed() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "Authentication required")
}

/// A picture of the message's, as base64.
async fn picture(file: &PromptFile) -> Option<String> {
    if !file.mime.starts_with("image/") {
        return None;
    }
    if let Some(data) = &file.data {
        return Some(data.clone());
    }
    let bytes = tokio::fs::read(file.path.as_ref()?).await.ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(bytes))
}

/// The lines asked for: from `line` (counted from 1), at most `limit`.
fn lines(text: &str, line: Option<u64>, limit: Option<u64>) -> String {
    if line.is_none() && limit.is_none() {
        return text.to_owned();
    }
    let start = line.unwrap_or(1).saturating_sub(1) as usize;
    let taken = text.split('\n').skip(start);
    match limit {
        Some(limit) => taken.take(limit as usize).collect::<Vec<_>>().join("\n"),
        None => taken.collect::<Vec<_>>().join("\n"),
    }
}

async fn write_file(path: &Path, content: &str) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        tokio::fs::create_dir_all(folder).await?;
    }
    tokio::fs::write(path, content).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recovered_turn_counts_each_answered_request_once() {
        let note: TurnNote = serde_json::from_value(json!({
            "session": "ses_recovered",
            "from": 0,
            "turn": "turn_recovered",
            "request": 2,
            "earlier": [1, 2, 1],
            "sentAt": 1
        }))
        .unwrap();
        let (request, earlier) = recovered_requests(&note);
        assert_eq!(request, Some(json!(2)));
        assert_eq!(earlier, vec![json!(1)]);

        let answer = |id: u64| match id {
            1 => json!({"usage": {
                "inputTokens": 100, "outputTokens": 10,
                "cachedReadTokens": 5, "thoughtTokens": 3
            }}),
            2 => json!({"usage": {
                "inputTokens": 200, "outputTokens": 20,
                "cachedReadTokens": 7, "thoughtTokens": 4
            }}),
            _ => panic!("unexpected request {id}"),
        };
        let mut projection = Projection::new(0, false);
        for id in earlier
            .iter()
            .chain(request.iter())
            .filter_map(Value::as_u64)
        {
            projection.answered(&answer(id));
        }
        let used = projection.prompt_usage().expect("usage from both answers");
        assert_eq!(
            (
                used.input,
                used.output,
                used.reasoning,
                used.cache_read
            ),
            (300, 30, 7, 12)
        );
    }
}
