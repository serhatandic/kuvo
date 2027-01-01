//! A session actor owns the Claude process pipe and correlates control requests.

use kuvo_os::timer_fires::{self, Timer};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    future::pending,
    io,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
    time::{Instant, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{
    project_starts::claude_start::{self, ClaudeStart},
    hold::{
        INSTRUCTIONS,
        AgentProcess, Controller, Directory, Exit, HoldKind, Limits, Metadata, Output, Start,
        TurnNote,
    },
    rpc::link::{self, Dialect, NoteOrder, Writer},
    runtime::AdapterCall,
    session::{
        ActiveTurn, Delivery, EventEnvelope, MessageRead, ModelRef, Outcome, OwnTurns, Position, Prompt,
        SessionContext, Steer, SteerReceipt, Thread, ToolState, TurnError, TurnEvent, TurnInput,
        TurnKind, TurnResult, TurnSink, VendorState,
    },
    told::instructions_note,
    tool_relay::{AgentTools, HeldTools, Holder, ToolRelay, Wiring, args_text, env_text},
};

use super::{
    diagnostic::Said,
    model::Catalog,
    owned_paths,
    permissions::Request,
    program::Program,
    projection::Projection,
    tasks::{self, CompletionOutcome, Tasks},
    wire,
};

const CONTROL_TIMEOUT: Duration = Duration::from_secs(30);
// A result can arrive before Claude takes a steered message. Allow the same minute
// as the reference adapter before handing that message over again.
const MISSED_TIMEOUT: Duration = Duration::from_secs(60);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
/// A turn it began on its own that was turned away and then says nothing this long is over.
const OWN_QUIET: Duration = Duration::from_secs(20);
/// One the conversation said it takes but no turn took this long after is stopped.
const OWN_TAKEN: Duration = Duration::from_secs(60);
/// Give Claude Code a chance to deliver its task notification internally before supplying it.
const NOTIFICATION_GRACE: Duration = Duration::from_secs(5);

struct Pipe {
    holder_id: String,
    /// Started by a Kuvo that names its asks by their holder too (one an earlier Kuvo started
    /// named them by Claude Code's IDs alone, and answers saved then go by those).
    asks_by_holder: bool,
    /// Through the link that takes the same holder up again when only its socket drops.
    input: Writer,
    output: mpsc::Receiver<Output>,
    /// How often the link took the holder up again, and whether Claude Code is still to be asked
    /// what it asked meanwhile.
    resumed: watch::Receiver<u64>,
    reattached: bool,
    /// The `initialize` it was last sent, to send again then.
    initialize: Option<Value>,
    sequence: u64,
    task_checkpoint: Option<u64>,
    /// Native completion turn offered but not yet taken by the resident.
    pending_own_from: Option<u64>,
    replay_through: Option<u64>,
    replay_cursor: u64,
    /// It says when it takes up each message (it has said so of one).
    says_reads: bool,
    reconnect: Option<String>,
    /// That `initialize` only asks again what Claude Code asked while the socket was down: the
    /// conversation saw everything else as it happened.
    relisting: bool,
    can_reconnect: bool,
    needs_initialize: bool,
    exited: bool,
    process: AgentProcess,
    compact_at: Option<u64>,
    said: Said,
    /// The sign-in it started under, as a fingerprint: what it hears of the plan's limits counts
    /// for that one alone. None when it wasn't known (or no one was signed in that way).
    sign_in: Option<String>,
    /// The update of Claude Code it started after (one taken up: none known).
    program: Option<u64>,
    subagents: crate::custom_subagents::ClaudeSettings,
    skills: Skills,
    /// What it's started with in a project that's held, by its key: none as always.
    project: Option<String>,
    /// A bot's: started with Claude Code's own memory off.
    bot: bool,
    /// The tools this Claude Code was told, as the relay tells them apart: none yet.
    tools: Option<String>,
    /// What it asked while the box waited on a control call of its own, for the turn after it.
    deferred: Vec<(String, Value)>,
    /// Answers written to the holder, so a handover can fence the last one.
    reply_generation: u64,
}

impl Pipe {
    fn new(controller: Controller, replay: bool) -> Self {
        let (frames, output) = mpsc::channel(32);
        let (writes, written) = mpsc::channel(64);
        let process = AgentProcess::capture(&controller.welcome);
        let mut pipe = Self {
            holder_id: controller.holder_id.clone(),
            asks_by_holder: controller.welcome.meta.get("claudeAsksByHolder")
                == Some(&Value::Bool(true)),
            input: Writer::new(writes),
            output,
            resumed: watch::channel(0).1,
            reattached: false,
            initialize: None,
            sequence: controller.welcome.seq,
            task_checkpoint: controller
                .welcome
                .meta
                .get("claudeTasksThrough")
                .and_then(Value::as_u64),
            pending_own_from: controller
                .welcome
                .meta
                .get("pendingReplay")
                .and_then(|pending| pending["claudeOwn"].as_u64()),
            replay_through: replay.then_some(controller.welcome.seq),
            replay_cursor: controller.cursor,
            says_reads: false,
            reconnect: None,
            relisting: false,
            can_reconnect: controller.welcome.meta.get("claudeReconnect")
                == Some(&Value::Bool(true)),
            needs_initialize: false,
            exited: controller.welcome.exited.is_some(),
            process: process.clone(),
            compact_at: controller
                .welcome
                .meta
                .get("claudeCompactAt")
                .and_then(Value::as_u64),
            // (What it said before this resident was there, if it stopped that soon.)
            said: {
                let mut said = Said::default();
                said.add(&controller.welcome.stderr);
                said
            },
            sign_in: controller
                .welcome
                .meta
                .get("claudeSignIn")
                .and_then(Value::as_str)
                .map(str::to_owned),
            program: None,
            subagents: {
                let mut settings: crate::custom_subagents::ClaudeSettings = controller
                    .welcome
                    .meta
                    .get("claudeSubagents")
                    .cloned()
                    .and_then(|value| serde_json::from_value(value).ok())
                    .unwrap_or_default();
                settings.rules = controller
                    .welcome
                    .meta
                    .get("claudeRoleRules")
                    .cloned()
                    .and_then(|value| serde_json::from_value(value).ok())
                    .unwrap_or_default();
                settings
            },
            skills: Skills {
                plugin: controller
                    .welcome
                    .meta
                    .get("claudeSkills")
                    .and_then(Value::as_str)
                    .map(PathBuf::from),
                hidden: controller
                    .welcome
                    .meta
                    .get("claudeHiddenSkills")
                    .cloned()
                    .and_then(|value| serde_json::from_value(value).ok())
                    .unwrap_or_default(),
            },
            project: controller
                .welcome
                .meta
                .get("claudeProject")
                .and_then(Value::as_str)
                .map(str::to_owned),
            bot: controller.welcome.meta.get("claudeBot") == Some(&Value::Bool(true)),
            tools: None,
            deferred: Vec::new(),
            reply_generation: 0,
        };
        pipe.resumed = link::start(controller, process, frames, written, Dialect::Claude);
        pipe
    }

    /// What Kuvo calls the ask Claude Code names `native` (its tool call's ID, or its request's):
    /// the same when its holder says it again, and never another process's. A new process may give
    /// the same ID to another request.
    fn ask_name(&self, native: &str) -> String {
        if self.asks_by_holder {
            format!("claude-{}-{native}", self.holder_id)
        } else {
            native.to_owned()
        }
    }

    fn task_meta(&mut self, snapshot: Value, through: Option<u64>) -> Metadata {
        if let Some(through) = through {
            self.task_checkpoint = Some(
                self.task_checkpoint
                    .map_or(through, |prior| prior.max(through)),
            );
        }
        // Transport ACKs alone would let an idle holder trim these native
        // frames before the resident has written their turn. Use its existing
        // pending-replay reservation, superseded by the real turn checkpoint.
        let pending = self
            .pending_own_from
            .map_or_else(|| json!({}), |from| json!({"claudeOwn":from}));
        let mut meta = Metadata::from_iter([
            ("claudeTasks".into(), snapshot),
            ("pendingReplay".into(), pending),
        ]);
        if let Some(through) = self.task_checkpoint {
            meta.insert("claudeTasksThrough".into(), json!(through));
        }
        meta
    }

    async fn next(&mut self) -> io::Result<Output> {
        loop {
            if self.reattached {
                self.ask_again().await?;
            }
            tokio::select! {
                biased;
                Ok(()) = self.resumed.changed() => self.reattached = true,
                output = self.output.recv() => {
                    return output.ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof));
                }
            }
        }
    }

    /// Taken up again after only the socket dropped: what Claude Code asked meanwhile never comes
    /// over it (the holder doesn't keep its requests), so it's asked for them as a conversation
    /// that takes it over does. They're shown as its answer comes, each once.
    async fn ask_again(&mut self) -> io::Result<()> {
        if !self.can_reconnect {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "This Claude Code can't say what it asked while its connection was down.",
            ));
        }
        if let Some(initialize) = self.initialize.clone() {
            // (One sent to take the conversation over and still unanswered does all it did.)
            self.relisting |= self.reconnect.is_none();
            self.reconnect = Some(self.send(initialize).await?);
        }
        self.reattached = false;
        Ok(())
    }

    async fn send(&mut self, request: Value) -> io::Result<String> {
        let id = unique_id()?;
        if request["subtype"] == "initialize" {
            self.initialize = Some(request.clone());
        }
        wire::request(&mut self.input, &id, request).await?;
        Ok(id)
    }

    /// A message of the conversation, and after it a note never written before: the holder took
    /// the message if its record has the note. A message nothing shows it took is never sent again.
    async fn say(&mut self, frame: &Value, meta: Metadata, order: NoteOrder) -> io::Result<()> {
        self.input.write_noted(frame.to_string(), meta, order).await?;
        self.input
            .note(Metadata::from_iter([(
                "claudeSaid".into(),
                json!(unique_id()?),
            )]))
            .await
    }

    fn confirmed_exit(&self) -> bool {
        self.exited || self.process.gone()
    }

    fn classify_loss(&self, error: io::Error) -> io::Error {
        if crate::session::is_process_lost(&error) {
            error
        } else if self.confirmed_exit() {
            crate::session::process_lost(error)
        } else if matches!(
            error.kind(),
            io::ErrorKind::BrokenPipe
                | io::ErrorKind::UnexpectedEof
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::NotConnected
                | io::ErrorKind::ConnectionAborted
        ) {
            io::Error::new(
                io::ErrorKind::ConnectionAborted,
                format!(
                    "Claude Code's connection was lost. Kuvo could not safely resume while the previous process may still be running: {error}"
                ),
            )
        } else {
            error
        }
    }

    async fn reply(&mut self, id: &str, body: Result<Value, &str>) -> io::Result<()> {
        wire::reply(&mut self.input, id, body).await?;
        self.reply_generation += 1;
        Ok(())
    }

    /// How it stopped before answering, as Claude's SDK says it, with the last thing it said.
    fn stopped(&mut self, exit: &Exit) -> String {
        let how = match (exit.code, &exit.signal) {
            (Some(code), _) => format!("Claude Code process exited with code {code}"),
            (None, Some(signal)) => format!("Claude Code process terminated by signal {signal}"),
            (None, None) => "Claude Code stopped before answering.".to_owned(),
        };
        match self.said.last() {
            Some(said) => format!("{how}: {said}"),
            None => how,
        }
    }

    async fn stop(mut self) -> io::Result<()> {
        self.input.end().await?;
        let result = timeout(Duration::from_secs(3), async {
            while !self.exited && !matches!(self.next().await?, Output::Exited { .. }) {}
            Ok::<_, io::Error>(())
        })
        .await;
        if !matches!(result, Ok(Ok(()))) {
            self.input.signal("SIGKILL").await?;
        }
        self.input.bye().await
    }
}

pub(super) struct Recovery {
    tools: Option<HeldTools>,
    pipe: Pipe,
    note: Option<TurnNote>,
    instructions: Option<String>,
    tasks: Value,
    saved_children: Vec<ChildCheckpoint>,
    resume_from: Option<u64>,
    children: HashMap<String, ChildLane>,
    child_tasks: HashMap<String, (String, bool)>,
}

impl Recovery {
    pub fn new(
        controller: Controller,
        note: Option<TurnNote>,
        program: Option<u64>,
        tools: Option<HeldTools>,
    ) -> Self {
        let tasks = controller
            .welcome
            .meta
            .get("claudeTasks")
            .cloned()
            .unwrap_or(Value::Null);
        let instructions = controller
            .welcome
            .meta
            .get(INSTRUCTIONS)
            .and_then(Value::as_str)
            .map(str::to_owned);
        let saved_children = child_checkpoints(&controller.welcome.meta);
        let resume_from = controller.welcome.gap.then_some(controller.cursor);
        let mut pipe = Pipe::new(
            controller,
            note.is_some()
                || !saved_children.is_empty()
                || tasks::completion_replay(&tasks).is_some(),
        );
        pipe.needs_initialize = true;
        pipe.program = program;
        Self {
            tools,
            pipe,
            note,
            instructions,
            tasks,
            saved_children,
            resume_from,
            children: HashMap::new(),
            child_tasks: HashMap::new(),
        }
    }

    pub(crate) async fn restore_children(
        &mut self,
        store: &crate::session_store::SessionStore,
        feed: Option<crate::feed::Feed>,
        parent: &str,
    ) -> io::Result<()> {
        for saved in std::mem::take(&mut self.saved_children) {
            let Some(header) = store.read(&saved.id).await? else {
                continue;
            };
            if header.parent() != Some(parent) {
                continue;
            }
            let handle = crate::subagent::ResumeChild::start_for_replay(
                store.clone(),
                feed.clone(),
                &saved.id,
                saved.turn,
                saved.background,
                self.resume_from.is_some_and(|from| saved.from < from),
            )
            .await?;
            if let Some(task) = saved.task {
                self.child_tasks
                    .insert(task, (saved.call.clone(), saved.background));
            }
            self.children.insert(
                saved.call,
                ChildLane {
                    from: saved.from,
                    parent_turn: saved.parent_turn,
                    model: saved.model,
                    background: saved.background,
                    handle,
                    projection: Projection::new(false, false),
                    state: Default::default(),
                    noticed: Default::default(),
                },
            );
        }
        Ok(())
    }

    pub(crate) fn is_idle(&self) -> bool {
        self.note.is_none()
            && self.tasks.is_null()
            && self.saved_children.is_empty()
            && self.children.is_empty()
    }

    pub async fn stop(mut self) -> io::Result<()> {
        if let Some(tools) = self.tools {
            tools.stop();
        }
        self.pipe.input.unpin().await?;
        self.pipe.stop().await
    }

    /// Whether it was left under way in `note`'s turn.
    pub fn holds(&self, note: &TurnNote) -> bool {
        self.note
            .as_ref()
            .is_some_and(|held| held.session == note.session && held.turn == note.turn)
    }
}

#[derive(Clone)]
pub(super) struct Conversation {
    commands: mpsc::Sender<Command>,
    /// Stop/prepare can withdraw a start even while its actor waits for memory.
    start_stop: watch::Sender<()>,
    session: String,
    directory: PathBuf,
    config: Option<PathBuf>,
    tasks: Tasks,
    /// Where a turn handed to the next resident reports, kept open while this one is here: it
    /// isn't this resident's to end.
    _handed: Handed,
}

type Handed = Arc<std::sync::Mutex<Option<Arc<dyn TurnSink>>>>;

type Reply<T> = oneshot::Sender<io::Result<T>>;

/// Its tasks' control requests, through the conversation's actor while it's there.
struct Calls(mpsc::WeakSender<Command>);

impl tasks::Calls for Calls {
    fn call(&self, request: Value) -> futures_util::future::BoxFuture<'_, io::Result<Value>> {
        Box::pin(async move {
            let commands = self.0.upgrade().ok_or_else(stopped)?;
            let (reply, answer) = oneshot::channel();
            commands
                .send(Command::TaskCall(request, reply))
                .await
                .map_err(|_| stopped())?;
            timeout(CONTROL_TIMEOUT, answer)
                .await
                .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
                .map_err(|_| stopped())?
        })
    }
}

enum Command {
    Start(
        Box<TurnInput>,
        Arc<dyn TurnSink>,
        watch::Receiver<()>,
        Reply<()>,
    ),
    Steer(String, Prompt, Reply<Steer>),
    Interrupt(String, Reply<()>),
    Resolve(SteerReceipt, Reply<Option<bool>>),
    Prepare(Reply<()>),
    Stop(bool, Reply<()>),
    RetireIfQuiet(Reply<()>),
    LetGo(TurnNote, Reply<()>),
    RelayNote(String, String, bool, Reply<Option<String>>),
    PassedOn(String, Reply<bool>),
    ChildTask(String, Reply<Option<String>>),
    HelperTasks(Reply<Vec<String>>),
    /// A control request about its tasks (their output, Stop): its answer's `response`.
    TaskCall(Value, Reply<Value>),
    DiscardOwn(Reply<bool>),
}

impl Conversation {
    pub fn spawn(
        program: Program,
        models: Catalog,
        provider: String,
        relay: Option<ToolRelay>,
        context: SessionContext,
        recovered: Option<Recovery>,
    ) -> Self {
        let (commands, receiver) = mpsc::channel(16);
        let handed = Handed::default();
        let tasks = Tasks::new(
            &context.session_id,
            &context.directory.to_string_lossy(),
            context.background.clone(),
            Arc::new(Calls(commands.downgrade())),
        );
        let conversation = Self {
            commands,
            start_stop: watch::channel(()).0,
            session: context.session_id.clone(),
            directory: context.directory.clone(),
            config: program.config_home(&context.directory),
            tasks: tasks.clone(),
            _handed: handed.clone(),
        };
        let holder = recovered.as_ref().and_then(|old| old.tools.as_ref())
            .map_or_else(|| relay.as_ref().map_or(0, ToolRelay::allocate_holder), |tools| tools.holder);
        let (pipe, recovery, instructions, children, child_tasks) =
            recovered.map_or((None, None, None, HashMap::new(), HashMap::new()), |old| {
                tasks.restore(old.tasks);
                (
                    Some(old.pipe),
                    old.note,
                    old.instructions,
                    old.children,
                    old.child_tasks,
                )
            });

        // COMPAT(2027-03-11): Take up shell tasks saved before the per-task state. Goes once no supported old holder can remain or be resumed.
        let mut legacy_task_ids = tasks.live_ids();
        legacy_task_ids.extend(child_tasks.keys().cloned());
        let handling = recovery
            .as_ref()
            .and_then(|note| note.state.as_ref())
            .and_then(|state| state["completionIds"].as_array());
        let pending_completions = tasks
            .completing()
            .into_iter()
            .filter(|completion| {
                recovery.is_none()
                    || (!completion.handling
                        && !handling.is_some_and(|ids| {
                            ids.iter().any(|id| *id == completion.message["task_id"])
                        }))
            })
            .map(|completion| PendingCompletion {
                sequence: completion.sequence,
                message: completion.message,
            })
            .collect();
        let owner: Arc<dyn Thread> = Arc::new(conversation.clone());
        for child in children.values() {
            child
                .handle
                .attach_resumed_asks(context.session_id.clone(), owner.clone());
        }
        tokio::spawn(
            Actor {
                program,
                models,
                provider,
                holder,
                relay,
                directory: context.directory,
                session: context.session_id,
                state: context.state,
                pipe,
                recovery,
                running: None,
                children,
                ending: Default::default(),
                passed: HashSet::new(),
                child_tasks,
                role_asks: Default::default(),
                replay_sink: None,
                asks: HashMap::new(),
                answered: HashSet::new(),
                replies: JoinSet::new(),
                prepare: None,
                deadline: None,
                instructions,
                configured: None,
                closing: false,
                noticed: HashSet::new(),
                handed,
                tasks,
                pending: HashMap::new(),
                own_turns: context.own_turns,
                own: None,
                offered: JoinSet::new(),
                owns: 0,
                notification: None,
                pending_completions,
                completion_inbox: context.completion_inbox,
                fallback_at: None,
                native_notifications: HashMap::new(),
                assumed_native: None,
                legacy_task_ids,
                last_rules: None,
            }
            .run(receiver),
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

    pub fn keeps_working(&self) -> bool {
        self.tasks.keeps_working()
    }

    pub async fn prepare(&self) -> io::Result<()> {
        self.start_stop.send_replace(());
        self.send(Command::Prepare).await
    }

    pub async fn stop(&self, shutdown: bool) -> io::Result<()> {
        self.start_stop.send_replace(());
        self.send(|reply| Command::Stop(shutdown, reply)).await
    }

    /// Stop an outdated Claude Code holder right away when this conversation is quiet.
    pub(crate) async fn retire_if_quiet(&self) -> io::Result<()> {
        self.send(Command::RetireIfQuiet).await
    }

    /// The turn it was left under way in won't go on here: that Claude Code goes, and the next
    /// message starts one that resumes the conversation.
    pub async fn let_go(&self, note: TurnNote) -> io::Result<()> {
        self.send(|reply| Command::LetGo(note, reply)).await
    }
}

impl Thread for Conversation {
    fn owns_path(&self, path: &Path) -> bool {
        self.config
            .as_deref()
            .is_some_and(|config| owned_paths::owns_path(config, &self.directory, path))
    }

    fn start(
        &self,
        input: TurnInput,
        sink: Arc<dyn TurnSink>,
    ) -> AdapterCall<'_, Arc<dyn ActiveTurn>> {
        Box::pin(async move {
            let id = input.id.clone();
            let stop = self.start_stop.subscribe();
            self.send(|reply| Command::Start(Box::new(input), sink, stop, reply))
                .await?;
            Ok(Arc::new(Turn {
                id,
                conversation: self.clone(),
            }) as Arc<dyn ActiveTurn>)
        })
    }

    fn stop_child<'a>(&'a self, child: &'a str) -> AdapterCall<'a, bool> {
        Box::pin(async move {
            let Some(task) = self
                .send(|reply| Command::ChildTask(child.into(), reply))
                .await?
            else {
                return Ok(false);
            };
            self.tasks.mark_stopping(&task, true);
            let result = tasks::Calls::call(
                &Calls(self.commands.downgrade()),
                json!({"subtype":"stop_task","task_id":task}),
            )
            .await;
            if result.is_err() {
                self.tasks.mark_stopping(&task, false);
            }
            result?;
            Ok(true)
        })
    }

    fn stop_helpers(&self) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            let tasks = self.send(Command::HelperTasks).await?;
            let calls = Calls(self.commands.downgrade());
            for task in tasks {
                self.tasks.mark_stopping(&task, true);
                let result =
                    tasks::Calls::call(&calls, json!({"subtype":"stop_task","task_id":task})).await;
                if result.is_err() {
                    self.tasks.mark_stopping(&task, false);
                }
                result?;
            }
            Ok(())
        })
    }

    fn relay_note<'a>(
        &'a self,
        child: &'a str,
        text: String,
        running: bool,
    ) -> AdapterCall<'a, Option<String>> {
        Box::pin(self.send(move |reply| Command::RelayNote(child.into(), text, running, reply)))
    }

    fn passed_on<'a>(&'a self, child: &'a str) -> AdapterCall<'a, bool> {
        Box::pin(self.send(move |reply| Command::PassedOn(child.into(), reply)))
    }

    fn discard_own(&self) -> AdapterCall<'_, bool> {
        Box::pin(self.send(Command::DiscardOwn))
    }
    /// Claude Code keeps the message's own UUID in its transcript once it takes it.
    fn resolve_steer(&self, receipt: SteerReceipt) -> AdapterCall<'_, Option<bool>> {
        Box::pin(self.send(|reply| Command::Resolve(receipt, reply)))
    }

    fn says_what_it_has(&self) -> bool {
        true
    }

    fn has_message<'a>(&'a self, id: &'a str) -> AdapterCall<'a, Option<bool>> {
        self.resolve_steer(SteerReceipt {
            thread: self.session.clone(),
            turn: String::new(),
            message: prompt_id(&self.session, id.to_owned()),
            holder: None,
        })
    }
}

struct Turn {
    id: String,
    conversation: Conversation,
}

impl ActiveTurn for Turn {
    /// The UUID Claude Code acknowledges it by, derived from the message before it's sent.
    fn steer_receipt(&self, prompt: &Prompt) -> Option<SteerReceipt> {
        let session = &self.conversation.session;
        Some(SteerReceipt {
            thread: session.clone(),
            turn: self.id.clone(),
            message: prompt_id(session, prompt.id.clone()),
            holder: None,
        })
    }

    fn steer(&self, prompt: Prompt) -> AdapterCall<'_, Steer> {
        Box::pin(
            self.conversation
                .send(|reply| Command::Steer(self.id.clone(), prompt, reply)),
        )
    }

    fn interrupt(&self) -> AdapterCall<'_, ()> {
        Box::pin(
            self.conversation
                .send(|reply| Command::Interrupt(self.id.clone(), reply)),
        )
    }
}

struct Actor {
    program: Program,
    /// The account's models, for how much each holds.
    models: Catalog,
    provider: String,
    /// The resident's, for Kuvo's tools and the computer's MCP servers.
    relay: Option<ToolRelay>,
    /// Its hold on them there.
    holder: Holder,
    directory: PathBuf,
    session: String,
    state: VendorState,
    pipe: Option<Pipe>,
    recovery: Option<TurnNote>,
    running: Option<Running>,
    children: HashMap<String, ChildLane>,
    ending: crate::subagent::Ending<ChildCheckpoint>,
    passed: HashSet<String>,
    child_tasks: HashMap<String, (String, bool)>,
    role_asks: std::collections::VecDeque<(String, Vec<crate::permissions::Rule>)>,
    replay_sink: Option<Arc<dyn TurnSink>>,
    asks: HashMap<String, Ask>,
    answered: HashSet<String>,
    replies: JoinSet<(String, io::Result<Value>)>,
    prepare: Option<Preparing>,
    deadline: Option<Instant>,
    instructions: Option<String>,
    configured: Option<(ModelRef, bool)>,
    closing: bool,
    /// What this Claude Code has said once already (a retry, a limit's warning).
    noticed: HashSet<String>,
    handed: Handed,
    /// What it keeps going besides its turn.
    tasks: Tasks,
    /// Its control requests about tasks, waiting on their answers.
    pending: HashMap<String, Reply<Value>>,
    /// Where it offers a turn it began on its own, and that turn until it's taken.
    own_turns: OwnTurns,
    own: Option<Own>,
    /// Each offer's answer, by the number of the turn it was made for.
    offered: JoinSet<(u64, bool)>,
    owns: u64,
    /// A background completion Claude has not yet started answering on its own.
    notification: Option<Notification>,
    pending_completions: Vec<PendingCompletion>,
    completion_inbox: Option<crate::session_store::SessionStore>,
    fallback_at: Option<Instant>,
    /// Native task-notification delivery may precede the task lifecycle event: each task's, by
    /// the frame it began at, until its turn ends. The holder keeps those after that.
    native_notifications: HashMap<String, u64>,
    /// Older native state frames say a follow-up began, but not which task it is for.
    /// Assume its first completion only if no explicit native task ID arrives before its result.
    assumed_native: Option<String>,
    legacy_task_ids: HashSet<String>,
    /// The last turn's rules, for its hooks between turns.
    last_rules: Option<Arc<dyn crate::session::AskSink>>,
}

struct Notification {
    at: Instant,
    tasks: Vec<Value>,
}

/// A task that ended as a preceding turn was still underway, for the turn after it.
struct PendingCompletion {
    sequence: u64,
    message: Value,
}

struct Preparing {
    reply: Reply<()>,
    from: u64,
    /// A turn, a child or an answer has to reach the next resident.
    open: bool,
    reply_generation: u64,
}

/// A turn Claude Code began on its own between turns here (a command it left running ended, and
/// it carries on): what it said and asked, in order, until a turn here takes it; or turned away.
struct Own {
    /// Which of the turns it began on its own this is, for the answer to its offer.
    number: u64,
    said: Vec<OwnFrame>,
    notifications: Vec<Value>,
    routed_native: bool,
    turned_away: bool,
    /// The holder sequence just before it began.
    from: u64,
    /// Turned away: let go of once quiet this long; taken: stopped if no turn took it by then.
    forget_at: Option<Instant>,
}

enum OwnFrame {
    Message(u64, Value),
    Ask(String, Value),
}

impl Own {
    fn has_completion(&self) -> bool {
        self.routed_native || !self.notifications.is_empty()
    }

    fn spoke(&self) -> bool {
        self.said.iter().any(|said| match said {
            OwnFrame::Message(_, message) => main_turn_frame(message) || asks_the_model(message),
            OwnFrame::Ask(_, request) => matches!(
                request["subtype"].as_str(),
                Some("can_use_tool" | "hook_callback")
            ),
        })
    }

    /// Whether its last turn is still under way: one began (its main conversation spoke) after
    /// the last that ended.
    fn unfinished(&self) -> bool {
        self.said.iter().fold(false, |open, said| match said {
            OwnFrame::Message(_, message)
                if main_turn_frame(message) || asks_the_model(message) =>
            {
                message["type"] != "result"
            }
            _ => open,
        })
    }
}

struct Ask {
    child: bool,
    sink: Option<Arc<dyn crate::session::AskSink>>,
    stable: String,
    task: tokio::task::AbortHandle,
    /// What Claude Code is told if the turn is stopped while it asks.
    stopped: Option<Value>,
}

struct Running {
    id: String,
    model: ModelRef,
    plan: bool,
    sink: Arc<dyn TurnSink>,
    projection: Projection,
    note: TurnNote,
    steered: Vec<Steered>,
    explicit_compaction: bool,
    took_prompt: bool,
    stop: StopRequest,
    /// The instructions said ahead of its message, kept as told once it took it.
    told: Option<String>,
    /// Its message's UUID, as Claude Code acknowledges it.
    prompt: Option<String>,
    /// Claude Code was still finishing a turn of its own as this one started: that turn's end
    /// isn't this one's.
    after_own: bool,
}

enum StopRequest {
    Running,
    User,
}
impl StopRequest {
    fn stopping(&self) -> bool {
        !matches!(self, Self::Running)
    }
    fn outcome(&self) -> Option<Outcome> {
        match self {
            Self::Running => None,
            Self::User => Some(Outcome::Interrupted),
        }
    }
}

struct ChildLane {
    from: u64,
    parent_turn: String,
    model: ModelRef,
    background: bool,
    handle: crate::subagent::ChildTurn,
    projection: Projection,
    state: VendorState,
    noticed: HashSet<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct ChildCheckpoint {
    pub from: u64,
    call: String,
    id: String,
    turn: String,
    parent_turn: String,
    model: ModelRef,
    background: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    task: Option<String>,
}
fn checkpoint(tasks: &HashMap<String, (String, bool)>, call: &str, child: &ChildLane) -> Option<ChildCheckpoint> {
    Some(ChildCheckpoint {
        from: child.from,
        call: call.to_owned(),
        id: child.handle.id().into(),
        turn: child.handle.running_turn()?.into(),
        parent_turn: child.parent_turn.clone(),
        model: child.model.clone(),
        background: child.background,
        task: tasks.iter().find(|(_, (id, _))| id == call).map(|(task, _)| task.clone()),
    })
}

async fn end_child(
    children: &mut HashMap<String, ChildLane>,
    ending: &mut crate::subagent::Ending<ChildCheckpoint>,
    tasks: &HashMap<String, (String, bool)>,
    call: &str,
    outcome: Outcome,
) -> io::Result<()> {
    let Some(child) = children.remove(call) else {
        return Ok(());
    };
    let checkpoint = checkpoint(tasks, call, &child);
    ending.end(child.handle, checkpoint, outcome).await
}

pub(super) fn child_checkpoints(meta: &Metadata) -> Vec<ChildCheckpoint> {
    meta.get("claudeChildren")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default()
}

#[derive(Deserialize, Serialize)]
struct Steered {
    native: String,
    kuvo: String,
}

impl Actor {
    /// Control replies and conversation output share the native pipe. Even while
    /// configuring it, project every intervening frame in holder order before
    /// acknowledging it. No raw output is kept in another unbounded buffer.
    async fn control(&mut self, request: Value) -> io::Result<wire::ReplyBody> {
        let child = self.pipe.as_ref().ok_or_else(stopped)?.process.child();
        let step = request["subtype"].as_str().unwrap_or("control request").to_owned();
        let result = tokio::select! {
            result = self.control_inner(request) => result,
            () = crate::moving::startup_stalled(child) => Err(io::Error::new(
                io::ErrorKind::TimedOut, format!("Claude Code timed out waiting for {step}"),
            )),
        };
        result.map_err(|error| match &self.pipe {
            Some(pipe) => pipe.classify_loss(error),
            None => error,
        })
    }

    async fn control_inner(&mut self, request: Value) -> io::Result<wire::ReplyBody> {
        let id = self
            .pipe
            .as_mut()
            .ok_or_else(stopped)?
            .send(request)
            .await?;
        loop {
            let output = tokio::select! {
                output = self.pipe.as_mut().ok_or_else(stopped)?.next() => output?,
                Some(reply) = self.replies.join_next() => {
                    if let Ok((id, body)) = reply {
                        self.answer(id, body).await?;
                    }
                    continue;
                }
            };
            match output {
                Output::Line { sequence, line, .. } => {
                    let answer = match serde_json::from_str::<wire::Frame>(&line) {
                        Ok(wire::Frame::ControlResponse { response })
                            if response.request_id == id =>
                        {
                            Some(response.body)
                        }
                        _ => None,
                    };
                    self.line(sequence, &line, true).await?;
                    if let Some(answer) = answer {
                        return Ok(answer);
                    }
                }
                Output::Stderr { text } => {
                    self.output(Output::Stderr { text }).await?;
                }
                Output::Exited { exit } => {
                    let pipe = self.pipe.as_mut().ok_or_else(stopped)?;
                    pipe.exited = true;
                    let reason = pipe.stopped(&exit);
                    self.output(Output::Exited { exit }).await?;
                    return Err(crate::session::process_lost(TurnError {
                        kind: "agent".into(), message: reason, status: None, limit: None,
                    }));
                }
                other => {
                    let error =
                        self.pipe
                            .as_ref()
                            .ok_or_else(stopped)?
                            .classify_loss(io::Error::new(
                                io::ErrorKind::ConnectionAborted,
                                "Claude Code stopped before answering.",
                            ));
                    self.output(other).await?;
                    return Err(error);
                }
            }
        }
    }

    /// Kuvo's tools and the computer's MCP servers, told to its Claude Code over its pipe
    /// (never on its command line, where any process could read their keys): once for each
    /// Claude Code, and again when they change.
    async fn tell_tools(&mut self) -> io::Result<()> {
        let Some(relay) = &self.relay else {
            return Ok(());
        };
        let (servers, key) =
            tool_servers(relay, &self.session, self.holder, &self.directory).await?;
        let Some(pipe) = self.pipe.as_mut() else {
            return Ok(());
        };
        if pipe.tools.as_deref() == Some(key.as_str()) {
            return Ok(());
        }
        let request = json!({ "subtype":"mcp_set_servers", "servers":servers });
        // Claude can accept the request but time out connecting to one server.
        // Never remember that as a working connection on the following turn.
        let connected = match self.control(request).await? {
            wire::ReplyBody::Success { response, .. } => {
                !response["errors"].as_object().is_some_and(|errors| errors.contains_key(crate::tool_relay::TOOL_SERVER_NAME))
            }
            wire::ReplyBody::Error => false,
        };
        if !connected {
            eprintln!("Claude Code didn't connect to Kuvo's tools during mcp_set_servers.");
        }
        self.pipe.as_mut().ok_or_else(stopped)?.tools = connected.then_some(key);
        Ok(())
    }

    /// Its Claude Code gone: the relay keeps nothing for it.
    fn release_tools(&self) {
        if let Some(relay) = &self.relay {
            relay.drop_relayed(&self.session, self.holder);
        }
    }

    async fn run(mut self, mut commands: mpsc::Receiver<Command>) {
        if self.recovery.is_none()
            && self.keeps_working()
            && let Some(pipe) = &mut self.pipe
            && pipe.needs_initialize
            && let Err(error) =
                reinitialize(pipe, self.instructions.as_deref().unwrap_or_default()).await
        {
            eprintln!("Claude Code could not reconnect: {error}");
        }
        self.recover_routed().await;
        if self.recovery.is_none() {
            let native_from = self
                .pipe
                .as_ref()
                .and_then(|pipe| pipe.pending_own_from)
                .or_else(|| {
                    self.tasks
                        .routed()
                        .iter()
                        .filter_map(|completion| completion.native_from)
                        .min()
                        .map(|sequence| sequence.saturating_sub(1))
                });
            if let Some(from) = native_from {
                // A native turn was already observed but not taken before the
                // previous resident detached. Replay it as a native turn, not a prompt.
                if self.pending_completions.is_empty() {
                    self.offer_own(from.saturating_add(1), false);
                } else {
                    self.offer_pending_now(Some(from));
                }
                if let Some(own) = &mut self.own {
                    own.routed_native = true;
                }
            } else if !self.pending_completions.is_empty() {
                self.schedule_pending(None);
            }
        }
        let mut line_changes = self.completion_inbox.as_ref().map(|store| store.line_changes());
        let mut routed_checked = false;
        let mut routed_retry = false;
        while !self.closing {
            let deferred = self
                .pipe
                .as_mut()
                .map(|pipe| std::mem::take(&mut pipe.deferred))
                .unwrap_or_default();
            for (id, request) in deferred {
                if self.ask(id, request).await.is_err() {
                    let _ = self.ended().await;
                }
            }
            let replaying = self
                .pipe
                .as_ref()
                .is_some_and(|pipe| pipe.replay_through.is_some());
            let read = async {
                match &mut self.pipe {
                    Some(pipe) => pipe.next().await,
                    None => pending().await,
                }
            };
            let timer = async {
                match self.deadline {
                    Some(at) => timer_fires::sleep_until(Timer::AgentTurnDeadline, at).await,
                    None => pending().await,
                }
            };
            let quiet = self.own.as_ref().and_then(|own| own.forget_at);
            let forget = async {
                match quiet {
                    Some(at) => timer_fires::sleep_until(Timer::AgentTurnDeadline, at).await,
                    None => pending().await,
                }
            };
            let notification = async {
                match self
                    .notification
                    .as_ref()
                    .map(|notification| notification.at)
                {
                    Some(at) if !replaying => {
                        timer_fires::sleep_until(Timer::AgentTurnDeadline, at).await
                    }
                    _ => pending().await,
                }
            };
            let fallback = async {
                match self.fallback_at {
                    Some(at) if !replaying && self.running.is_none() && self.own.is_none() => {
                        timer_fires::sleep_until(Timer::AgentTurnDeadline, at).await
                    }
                    _ => pending().await,
                }
            };
            let routed_idle = !replaying
                && self.running.is_none()
                && self.own.is_none()
                && self.tasks.has_routed();
            if !routed_idle {
                routed_checked = false;
            }
            let check_routed = async {
                if routed_idle {
                    if !routed_checked {
                        return;
                    }
                    if routed_retry {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    } else if let Some(changes) = line_changes.as_mut() {
                        if changes.changed().await.is_err() {
                            pending::<()>().await;
                        }
                    } else {
                        pending::<()>().await;
                    }
                } else {
                    pending::<()>().await;
                }
            };
            let output = tokio::select! {
                command = commands.recv() => match command {
                    Some(command) => self.command(command).await,
                    None => break,
                },
                frame = read, if self.recovery.is_none() => match frame {
                    Ok(frame) => self.output(frame).await,
                    Err(error) => Err(error),
                },
                Some(reply) = self.replies.join_next() => match reply {
                    Ok((id, body)) => self.answer(id, body).await,
                    Err(_) => Ok(()),
                },
                Some(answer) = self.offered.join_next() => match answer {
                    Ok((number, true)) => {
                        if let Some(own) = self.own.as_mut().filter(|own| own.number == number && !own.turned_away) {
                            own.forget_at = Some(Instant::now() + OWN_TAKEN);
                        }
                        Ok(())
                    }
                    // (One for a turn of its own that's gone already says nothing of the next.)
                    Ok((number, false)) if self.own.as_ref().is_none_or(|own| own.number != number) => Ok(()),
                    // The next resident can take this completion; a closing line is not an
                    // instruction from the user to discard its checkpoint.
                    _ if self.own_turns.handing_over() && self.own.as_ref().is_some_and(Own::has_completion) => Ok(()),
                    _ => self.turn_away().await,
                },
                () = timer => self.expired().await,
                () = notification => self.deliver_notification().await,
                () = fallback => self.route_pending().await,
                () = check_routed => {
                    let result = self.settle_routed().await;
                    self.retire_if_quiet().await;
                    routed_checked = true;
                    routed_retry = result.as_ref().copied().unwrap_or(true);
                    result.map(|_| ())
                },
                () = forget => match &mut self.own {
                    Some(own) if self.own_turns.handing_over() && own.has_completion() => {
                        own.forget_at = None;
                        Ok(())
                    }
                    Some(own) if !own.turned_away => self.turn_away().await,
                    _ => {
                        self.own = None;
                        Ok(())
                    }
                },
            };
            if output.is_err() {
                let _ = self.ended().await;
            }
        }
    }

    async fn command(&mut self, command: Command) -> io::Result<()> {
        match command {
            Command::Start(input, sink, stop, reply) => {
                let result = self.start(*input, sink, stop).await;
                let _ = reply.send(result);
            }
            Command::Steer(turn, prompt, reply) => {
                let result = self.steer(&turn, prompt).await;
                let _ = reply.send(result);
            }
            Command::Interrupt(turn, reply) => {
                let result = self.interrupt(&turn).await;
                let _ = reply.send(result);
            }
            Command::Resolve(receipt, reply) => {
                let _ = reply.send(self.resolve(receipt).await);
            }
            Command::HelperTasks(reply) => {
                let _ = reply.send(Ok(self
                    .tasks
                    .helpers()
                    .into_iter()
                    .map(|helper| helper.id)
                    .collect()));
            }
            Command::ChildTask(child, reply) => {
                let task = self
                    .children
                    .iter()
                    .find(|(_, lane)| lane.handle.id() == child)
                    .and_then(|(call, _)| {
                        self.child_tasks
                            .iter()
                            .find(|(_, (started, _))| started == call)
                    })
                    .map(|(task, _)| task.clone());
                let _ = reply.send(Ok(task));
            }
            Command::RelayNote(child, text, running, reply) => {
                let _ = reply.send(Ok(relay_note(
                    &self.state,
                    &self.child_tasks,
                    &child,
                    &text,
                    running,
                )));
            }
            Command::PassedOn(child, reply) => {
                let passed = child_by_session(&self.state, &self.child_tasks, &child)
                    .is_some_and(|(_, native)| self.passed.remove(&native));
                let _ = reply.send(Ok(passed));
            }
            Command::TaskCall(request, reply) => match &mut self.pipe {
                Some(pipe) => {
                    let id = unique_id()?;
                    match wire::request(&mut pipe.input, &id, request).await {
                        Ok(()) => {
                            self.pending.insert(id, reply);
                        }
                        Err(error) => {
                            let _ = reply.send(Err(error));
                        }
                    }
                }
                None => {
                    let _ = reply.send(Err(stopped()));
                }
            },
            Command::LetGo(note, reply) => {
                let held = self
                    .recovery
                    .as_ref()
                    .is_some_and(|saved| saved.session == note.session && saved.turn == note.turn);
                if held {
                    self.recovery = None;
                    self.replay_sink = None;
                    if let Some(mut pipe) = self.pipe.take() {
                        let _ = pipe.input.unpin().await;
                        let _ = pipe.stop().await;
                        self.tasks.gone();
                    }
                }
                let _ = reply.send(Ok(()));
            }
            Command::Prepare(reply) => {
                let own_from = self
                    .own
                    .as_ref()
                    .filter(|own| !own.turned_away && own.has_completion())
                    .map(|own| own.from);
                if let Some(from) = own_from {
                    if let Some(own) = &self.own {
                        for id in notification_ids(&own.notifications) {
                            self.tasks.resume_from(&id, from.saturating_add(1));
                        }
                    }
                } else {
                    // An unrelated native turn still awaiting admission is stopped as before.
                    for (id, request) in self.stop_own().await? {
                        self.answer_now(id, request).await?;
                    }
                }
                if let Err(error) = self.drain_answers().await {
                    let _ = reply.send(Err(error));
                    return Ok(());
                }
                let children = self.saved_children();
                let from = self
                    .running
                    .as_ref()
                    .map(|turn| turn.note.from)
                    .into_iter()
                    .chain(children.iter().map(|child| child.from))
                    .chain(own_from)
                    .min();
                if let Some(pipe) = &mut self.pipe {
                    if let Some(turn) = &mut self.running
                        && let Some(state) = turn.note.state.as_mut().and_then(Value::as_object_mut)
                    {
                        let pending = self
                            .notification
                            .as_ref()
                            .map(|notification| json!(notification.tasks));
                        if state.get("taskNotifications") != pending.as_ref()
                            || state.contains_key("completionIds")
                        {
                            if let Some(pending) = pending {
                                state.insert("taskNotifications".into(), pending);
                            } else {
                                state.remove("taskNotifications");
                            }
                            pipe.input.note(turn_note(Some(&turn.note))?).await?;
                        }
                    }
                    let through = pipe.replay_through.is_none().then_some(pipe.sequence);
                    let mut meta = pipe.task_meta(self.tasks.snapshot(), through);
                    meta.insert("claudeChildren".into(), json!(children));
                    pipe.input.note(meta).await?;
                }
                let open = from.is_some()
                    || self.pipe.as_ref().is_some_and(|pipe| pipe.reply_generation != 0);
                if let Some(pipe) = &mut self.pipe
                    && let Some(from) = from.or_else(|| {
                        // An idle conversation can still have answered a hook, or just noted that
                        // its turn ended: the next resident must not find that turn open, and stop
                        // Claude Code with the work it left running. Fence its writes too, without
                        // retaining an earlier turn's range.
                        pipe.can_reconnect.then_some(pipe.sequence)
                    })
                {
                    if !pipe.can_reconnect {
                        let _ = reply.send(Err(io::Error::other(
                            "This Claude Code cannot reconnect to an open turn.",
                        )));
                    } else if let Err(error) = pipe.input.prepare(from).await {
                        // (With nothing open, a Claude Code that is gone leaves nothing to hand over.)
                        self.closing |= !open;
                        let _ = reply.send(if open { Err(error) } else { Ok(()) });
                    } else {
                        self.prepare = Some(Preparing {
                            reply,
                            from,
                            open,
                            reply_generation: pipe.reply_generation,
                        });
                    }
                } else {
                    if let Some(pipe) = self.pipe.take()
                        && !pipe.can_reconnect
                    {
                        let _ = pipe.stop().await;
                        self.tasks.gone();
                        self.release_tools();
                    }
                    self.closing = true;
                    let _ = reply.send(Ok(()));
                }
            }
            Command::Stop(shutdown, reply) => {
                if let Some(turn) = &mut self.running {
                    turn.stop = StopRequest::User;
                }
                let result = match self.pipe.take() {
                    Some(pipe) => pipe.stop().await,
                    None => Ok(()),
                };
                self.release_tools();
                let _ = self.ended().await;
                self.closing = shutdown;
                let _ = reply.send(result);
            }
            Command::DiscardOwn(reply) => {
                let had = self.own.is_some() || !self.pending_completions.is_empty();
                if self.own.is_none() {
                    if let Err(error) = self.keep_move_results().await {
                        let _ = reply.send(Err(error));
                        return Ok(());
                    }
                    let pending = std::mem::take(&mut self.pending_completions);
                    self.fallback_at = None;
                    for completion in pending {
                        if let Some(id) = completion.message["task_id"].as_str() {
                            self.tasks.finish_completion(id);
                        }
                    }
                    self.note_tasks().await?;
                } else {
                    self.turn_away().await?;
                }
                let _ = reply.send(Ok(had));
            }
            Command::RetireIfQuiet(reply) => {
                self.retire_if_quiet().await;
                let _ = reply.send(Ok(()));
            }
        }
        Ok(())
    }

    async fn start(
        &mut self,
        mut input: TurnInput,
        sink: Arc<dyn TurnSink>,
        mut stop: watch::Receiver<()>,
    ) -> io::Result<()> {
        if self.running.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Claude Code is already answering.",
            ));
        }
        if matches!(&input.kind, TurnKind::AgentStarted) {
            return self.take_own(input, sink).await;
        }
        if !matches!(&input.kind, TurnKind::Recover { .. }) {
            self.passed.clear();
        }
        let id = input.id;
        let model = input.model;
        let plan = input.plan;
        let explicit_compaction = match &input.kind {
            TurnKind::Recover { note } => note
                .state
                .as_ref()
                .is_some_and(|state| state["compact"] == true),
            TurnKind::Compact { .. } => true,
            _ => false,
        };
        let projection = Projection::new(explicit_compaction, self.program.uses_key().await);
        if let TurnKind::Recover { note } = input.kind {
            let saved = self.recovery.take().ok_or_else(stopped)?;
            if saved.session != note.session || saved.turn != note.turn {
                self.recovery = Some(saved);
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Claude Code holder belongs to another turn.",
                ));
            }
            let steered = note
                .state
                .as_ref()
                .and_then(|state| state.get("steered"))
                .and_then(|steered| serde_json::from_value(steered.clone()).ok())
                .unwrap_or_default();
            let pipe = self.pipe.as_mut().ok_or_else(stopped)?;
            if pipe
                .replay_through
                .is_some_and(|through| through <= note.from)
            {
                pipe.replay_through = None;
                sink.event(envelope(None, Delivery::Replay, TurnEvent::ReplayCaughtUp))
                    .await?;
                pipe.input.unpin().await?;
            }
            let opened_for = self
                .instructions
                .get_or_insert_with(|| input.instructions.clone());
            self.configured = Some((model.clone(), plan));
            // No prompt and no model reset. Reattach the callbacks to the open turn.
            if !pipe.exited
                && let Err(error) = reinitialize(pipe, opened_for).await
            {
                self.recovery = Some(saved);
                return Err(error);
            }
            self.replay_sink = pipe.replay_through.map(|_| sink.clone());
            self.assumed_native = note
                .state
                .as_ref()
                .and_then(|state| state["assumedNativeCompletion"].as_str())
                .map(str::to_owned);
            self.notification = note
                .state
                .as_ref()
                .and_then(|state| state["taskNotifications"].as_array())
                .map(|tasks| Notification {
                    at: Instant::now() + NOTIFICATION_GRACE,
                    tasks: tasks.clone(),
                });
            // Replay starts from the saved turn boundary. The old native result must
            // be ignored again unless its recorded end is already before the replay.
            let after_own = note.state.as_ref().is_some_and(|state| {
                state["afterOwn"] == true
                    && state["afterOwnThrough"]
                        .as_u64()
                        .is_none_or(|through| through > pipe.replay_cursor)
            });
            let prompt = note
                .state
                .as_ref()
                .and_then(|state| {
                    state["taskNotificationPrompt"]
                        .as_str()
                        .or_else(|| state["promptUuid"].as_str())
                })
                .map(str::to_owned);
            self.running = Some(Running {
                id,
                model,
                plan,
                sink,
                projection,
                note: saved,
                steered,
                explicit_compaction,
                took_prompt: false,
                stop: StopRequest::Running,
                told: None,
                prompt,
                after_own,
            });
            return Ok(());
        }

        let prompt = match input.kind {
            TurnKind::Prompt(prompt) => Some(prompt),
            TurnKind::Compact { .. } => None,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "This Claude Code turn requires a prompt.",
                ));
            }
        };
        if self.recovery.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Claude Code has a recovered turn.",
            ));
        }
        let state_before = self.state.clone();
        let compact_at = tokio::select! {
            biased;
            () = start_cancelled(&input.start_cancel, &mut stop) => return Err(stopped()),
            compact_at = self.compact_at(&model.id, input.bot) => compact_at?,
        };
        // What the project would start by itself waits for the person's yes, asked about anew
        // each turn: a yes or a change counts from the next one.
        let project = claude_start::at_turn(&self.program.home, &self.directory, &self.session).await?;
        if !project.instructions.is_empty() {
            input.instructions = format!("{}\n\n{}", input.instructions, project.instructions);
        }
        let instructions_changed = self
            .instructions
            .as_ref()
            .is_some_and(|old| *old != input.instructions);
        // One started under another sign-in, or one taken up whose sign-in isn't known: what it
        // hears of the plan's limits would count for the wrong account (or none), so it starts
        // again, going on with its conversation.
        let sign_in = self.program.sign_in_mark().await;
        let mut subagents = sink.custom_subagents().await?.claude();
        for (name, agent) in &project.agents {
            subagents.agents.entry(name).or_insert_with(|| agent.clone());
        }
        let set = crate::skills::for_turn(&self.program.home, &self.directory, sink.as_ref()).await?;
        let skills = Skills {
            plugin: set.plugin(&self.program.home).await?,
            hidden: set.removed.into_iter().collect(),
        };
        if self.pipe.as_ref().is_some_and(|pipe| {
            pipe.compact_at != compact_at
                || instructions_changed
                || pipe.subagents != subagents
                || pipe.skills != skills
                || pipe.project != project.key
                || pipe.bot != input.bot
                || pipe.sign_in != sign_in
                || pipe.program != Some(self.program.updates())
        }) && !self.keeps_working()
            && let Some(pipe) = self.pipe.take()
        {
            let _ = pipe.stop().await;
            self.tasks.gone();
            // (Any turn of its own went with it.)
            self.own = None;
        }
        if self.pipe.is_none() {
            self.launch(
                &input.instructions,
                compact_at,
                plan,
                subagents,
                skills,
                project,
                input.bot,
                &input.start_cancel,
                &mut stop,
            )
            .await?;
            self.instructions = Some(input.instructions.clone());
            self.configured = None;
        }
        let ready = tokio::select! {
            biased;
            () = start_cancelled(&input.start_cancel, &mut stop) => Err(stopped()),
            ready = self.prepare_turn(&input.instructions, &model, plan) => ready,
        };
        if let Err(error) = ready {
            if self.keeps_working() {
                // A previous turn owns background tasks on this pipe. The actor
                // drains late replies by request ID. Reapply settings next turn.
                self.configured = None;
                if let Some(pipe) = &mut self.pipe { pipe.tools = None; }
            } else if let Some(pipe) = self.pipe.take() {
                let _ = pipe.stop().await;
                self.tasks.gone();
            }
            return Err(error);
        }
        // A conversation it goes on with keeps the instructions it started with (until it's
        // summarized): what changed since is said ahead of the message, once. Not ahead of
        // Kuvo's own /compact, which goes as typed: the next message says it.
        let mut told = None;
        let message = match prompt {
            Some(mut prompt) => {
                let fresh = state_before.get("claudeStarted") != Some(&Value::Bool(true))
                    || state_before
                        .get("claudeSession")
                        .and_then(Value::as_str)
                        .is_none_or(|id| !is_uuid(id));
                sink.handover(&prompt.id, fresh).await?.apply(&mut prompt);
                if let Some(said) = instructions_note(
                    self.state.get("claudeTold").and_then(Value::as_str),
                    &input.instructions,
                ) {
                    prompt.text = format!("{said}\n\n{}", prompt.text);
                    told = Some(input.instructions.clone());
                }
                message(&self.session, prompt, false).await?
            }
            None => user_frame(
                unique_id()?,
                vec![json!({ "type":"text", "text":"/compact" })],
                false,
            ),
        };
        if self.state != state_before {
            sink.save_state(self.state.clone()).await?;
        }
        let prompt = message["uuid"].as_str().map(str::to_owned);
        let after_own = self
            .own
            .as_ref()
            .is_some_and(|own| own.turned_away || own.unfinished());
        let pipe = self.pipe.as_mut().expect("Claude process created above");
        let completion_ids: Vec<_> = self
            .own
            .as_ref()
            .filter(|own| !own.turned_away)
            .map(|own| notification_ids(&own.notifications))
            .unwrap_or_default();
        if !explicit_compaction {
            sink.sending().await?;
        }
        for id in &completion_ids {
            self.tasks.mark_handling(id);
        }
        let note = TurnNote {
            session: self.session.clone(),
            from: pipe.sequence,
            replay_gap: false,
            turn: Some(id.clone()),
            request: None,
            earlier: Vec::new(),
            sent_at: None,
            state: Some({
                let mut state = json!({"model":model});
                if explicit_compaction {
                    state["compact"] = json!(true);
                }
                if !completion_ids.is_empty() {
                    state["completionIds"] = json!(completion_ids);
                }
                let prior_pending: Vec<_> = self
                    .pending_completions
                    .iter()
                    .filter_map(|pending| pending.message["task_id"].as_str())
                    .collect();
                if !prior_pending.is_empty() {
                    state["pendingBeforePrompt"] = json!(prior_pending);
                }
                if after_own {
                    state["afterOwn"] = json!(true);
                    state["promptUuid"] = json!(prompt);
                }
                state
            }),
        };
        let mut meta = turn_note(Some(&note))?;
        let pending_own = pipe.pending_own_from.take().is_some();
        if !completion_ids.is_empty() || pending_own {
            meta.extend(pipe.task_meta(self.tasks.snapshot(), None));
        }
        // One it began on its own that nobody took: what it asked is asked in this turn, and its
        // end, if it's still to come, isn't this turn's.
        let mut notification = Vec::new();
        if let Some(own) = self.own.take() {
            if !own.turned_away && !own.spoke() {
                notification = own.notifications.clone();
            }
            pipe.deferred
                .extend(own.said.into_iter().filter_map(|said| match said {
                    OwnFrame::Ask(id, request) => Some((id, request)),
                    OwnFrame::Message(..) => None,
                }));
        }
        self.answered.clear();
        self.running = Some(Running {
            id,
            model,
            plan,
            sink,
            projection,
            note,
            steered: Vec::new(),
            explicit_compaction,
            took_prompt: false,
            stop: StopRequest::Running,
            told,
            prompt,
            after_own,
        });
        let mut message = message;
        if !notification.is_empty() {
            if let Some(content) = message["message"]["content"].as_array_mut() {
                content.insert(
                    0,
                    json!({"type":"text", "text": notification_text(&notification)}),
                );
            }
        }
        if let Err(error) = pipe.say(&message, meta, NoteOrder::Before).await {
            let error = pipe.classify_loss(error);
            self.running.take();
            self.pipe.take();
            self.pending_completions.clear();
            self.tasks.finish_completions();
            return Err(error);
        }
        // Warm the picker once the message has gone. Starting another Claude Code
        // before this one used to hold every cold first turn behind a full model scan.
        self.models.discover(self.program.clone()).await;
        Ok(())
    }

    /// A turn it began on its own, taken here with what it said and asked so far.
    async fn take_own(&mut self, input: TurnInput, sink: Arc<dyn TurnSink>) -> io::Result<()> {
        if input.start_cancel.is_cancelled() {
            if !(self.own_turns.handing_over()
                && self.own.as_ref().is_some_and(Own::has_completion))
            {
                self.turn_away().await?;
            }
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "The turn was stopped before it was taken.",
            ));
        }
        let projection = Projection::new(false, self.program.uses_key().await);
        let own = match (self.own.take(), self.pipe.as_mut()) {
            (Some(own), Some(pipe)) if !own.turned_away => Some((own, pipe)),
            (own, _) => {
                self.own = own;
                None
            }
        };
        // Gone meanwhile (it stopped, or it was turned away): nothing to take.
        let Some((own, pipe)) = own else {
            let done = TurnResult {
                outcome: Outcome::Succeeded,
                took_prompt: false,
                missed: Vec::new(),
            };
            return sink
                .event(envelope(None, Delivery::Live, TurnEvent::Finished(done)))
                .await;
        };
        if pipe
            .replay_through
            .is_some_and(|through| through <= own.from)
        {
            pipe.replay_through = None;
            pipe.input.unpin().await?;
        }
        let pending_notification = !own.notifications.is_empty();
        let completion_ids = notification_ids(&own.notifications);
        for id in &completion_ids {
            self.tasks.mark_handling(id);
        }
        let note = TurnNote {
            session: self.session.clone(),
            from: own.from,
            replay_gap: false,
            turn: Some(input.id.clone()),
            request: None,
            earlier: Vec::new(),
            sent_at: None,
            state: Some(if pending_notification {
                json!({ "model": input.model, "taskNotifications": own.notifications, "completionIds": completion_ids })
            } else {
                json!({ "model": input.model, "completionIds": completion_ids })
            }),
        };
        let mut meta = turn_note(Some(&note))?;
        let pending_own = pipe.pending_own_from.take().is_some();
        if !completion_ids.is_empty() || pending_own {
            meta.extend(pipe.task_meta(self.tasks.snapshot(), None));
        }
        pipe.input
            .note(meta)
            .await
            .map_err(|error| pipe.classify_loss(error))?;
        self.answered.clear();
        self.running = Some(Running {
            id: input.id,
            model: input.model,
            plan: input.plan,
            sink,
            projection,
            note,
            steered: Vec::new(),
            explicit_compaction: false,
            took_prompt: false,
            stop: StopRequest::Running,
            told: None,
            prompt: None,
            after_own: false,
        });
        if pending_notification {
            self.notification = Some(Notification {
                at: Instant::now() + NOTIFICATION_GRACE,
                tasks: own.notifications.clone(),
            });
        }
        // (What it said after that turn's end begins another of its own, offered in turn.)
        for said in own.said {
            match said {
                OwnFrame::Message(sequence, message) => {
                    self.message(sequence, false, &message).await?
                }
                OwnFrame::Ask(id, request) => self.ask(id, request).await?,
            }
        }
        Ok(())
    }

    /// Something it said with no turn here: the start of one it began on its own (its main
    /// conversation's) is offered to the conversation, and what follows waits for that.
    fn own_frame(&mut self, sequence: u64, message: &Value) {
        let main = !message["parent_tool_use_id"].is_string();
        if let Some(own) = &mut self.own {
            if !own.turned_away {
                own.said.push(OwnFrame::Message(sequence, message.clone()));
            } else if main && message["type"] == "result" {
                self.own = None;
            } else {
                own.forget_at = Some(Instant::now() + OWN_QUIET);
            }
            return;
        }
        if !self.pending_completions.is_empty()
            && (main_turn_frame(message) || asks_the_model(message))
        {
            self.offer_pending_now(None);
        } else if begins_own_turn(message) {
            self.offer_own(sequence, false);
        } else {
            return;
        }
        if let Some(own) = &mut self.own {
            own.said.push(OwnFrame::Message(sequence, message.clone()));
        }
    }

    /// (Its reply shows as any other does: nothing is said before it.)
    fn offer_own(&mut self, sequence: u64, service: bool) {
        self.owns += 1;
        let number = self.owns;
        self.own = Some(Own {
            number,
            said: Vec::new(),
            notifications: Vec::new(),
            routed_native: false,
            turned_away: false,
            from: sequence.saturating_sub(1),
            forget_at: None,
        });
        let (own_turns, session, provider) = (
            self.own_turns.clone(),
            self.session.clone(),
            self.provider.clone(),
        );
        self.offered.spawn(async move {
            let taken = own_turns.offer_result(&session, &provider, service).await;
            (number, taken)
        });
    }

    /// A task finished between turns. Offer the continuation before publishing the task's end,
    /// even if Claude Code hasn't spoken yet. Some CLI versions only report the task notification.
    fn task_completed(&mut self, sequence: u64, message: &Value) {
        if self.own.as_ref().is_some_and(|own| own.turned_away) {
            return;
        }
        let Some(task_id) = message["task_id"].as_str() else {
            return;
        };
        let background_child = self
            .child_tasks
            .get(task_id)
            .is_some_and(|(_, background)| *background);
        let reserved = self.tasks.completion_reserved(task_id);
        if self
            .tasks
            .keep_completion(sequence, message, background_child)
            .is_none()
        {
            return;
        }
        if self.tasks.delivered(task_id) {
            // Its native turn already ended, here or with an earlier resident. The late
            // lifecycle event only finishes the task; it does not need another turn.
            self.tasks.finish_completion(task_id);
            return;
        }
        if self.native_notifications.contains_key(task_id) {
            self.pending_completions
                .retain(|pending| pending.message["task_id"] != task_id);
            if self.running.is_some() {
                self.tasks.mark_handling(task_id);
            } else if let Some(own) = &mut self.own {
                self.tasks.resume_from(task_id, own.from.saturating_add(1));
                remember_notification(&mut own.notifications, message);
            } else {
                // Its native turn went without a result here: nothing to add to.
                self.tasks.finish_completion(task_id);
            }
            return;
        }
        if let Some(pending) = self
            .pending_completions
            .iter_mut()
            .find(|pending| pending.message["task_id"] == task_id)
        {
            pending.message = message.clone();
            if self.running.is_none() && self.own.is_none() {
                self.schedule_pending(None);
            }
            return;
        }
        if let Some(notification) = &mut self.notification {
            self.tasks.mark_handling(task_id);
            remember_notification(&mut notification.tasks, message);
            return;
        }
        if let Some(own) = &mut self.own
            && own
                .notifications
                .iter()
                .any(|task| task["task_id"] == task_id)
        {
            remember_notification(&mut own.notifications, message);
            return;
        }
        if reserved {
            return; // The current turn already took this completion.
        }
        if self.running.is_some() || self.own.as_ref().is_some_and(Own::spoke) {
            self.pending_completions.push(PendingCompletion {
                sequence,
                message: message.clone(),
            });
            return;
        }
        if let Some(own) = &mut self.own {
            self.tasks.resume_from(task_id, own.from.saturating_add(1));
            remember_notification(&mut own.notifications, message);
        } else {
            self.pending_completions.push(PendingCompletion {
                sequence,
                message: message.clone(),
            });
            self.schedule_pending(None);
        }
    }

    /// Claude Code asked the model again in a turn under way (its main conversation's, `sequence`):
    /// what ended before that went to the model with it, as Claude Code hands what ended over with
    /// its next request without a message of its own. Its agent has it: no turn is begun for it
    /// after this one. (Claude Code keeps what it hasn't handed over yet for a turn of its own.)
    async fn went_with_request(&mut self, sequence: u64) -> io::Result<()> {
        if self.running.is_none() && !self.own.as_ref().is_some_and(Own::spoke) {
            return Ok(());
        }
        let user_from = self
            .running
            .as_ref()
            .filter(|turn| turn.prompt.is_some())
            .map(|turn| turn.note.from);
        let prior_pending = self
            .running
            .as_ref()
            .and_then(|turn| turn.note.state.as_ref())
            .and_then(|state| state["pendingBeforePrompt"].as_array());
        let ids: Vec<String> = self
            .pending_completions
            .iter()
            .filter(|pending| {
                pending.sequence < sequence
                    && user_from.is_none_or(|from| pending.sequence > from)
                    && !prior_pending.is_some_and(|ids| ids.contains(&pending.message["task_id"]))
            })
            .filter_map(|pending| pending.message["task_id"].as_str().map(str::to_owned))
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        self.pending_completions.retain(|pending| {
            pending.message["task_id"]
                .as_str()
                .is_none_or(|id| !ids.iter().any(|handed| handed == id))
        });
        for id in &ids {
            self.tasks.mark_handling(id);
        }
        if let Some(pipe) = &mut self.pipe {
            let meta = pipe.task_meta(self.tasks.snapshot(), Some(sequence));
            pipe.input.note(meta).await?;
        }
        Ok(())
    }

    /// Keep successes in the holder's pending journal during Claude's native grace.
    /// An explicit failure still offers the urgent turn at once; an unknown outcome
    /// gets only the native grace, never the successful-result gathering window.
    fn schedule_pending(&mut self, after: Option<u64>) {
        if self.pending_completions.is_empty() {
            self.fallback_at = None;
        } else if self.completion_inbox.is_none()
            || self.pending_completions.iter().any(|pending| {
                tasks::completion_outcome(&pending.message) == CompletionOutcome::Failure
            })
        {
            self.offer_pending_now(after);
        } else {
            self.fallback_at
                .get_or_insert_with(|| Instant::now() + NOTIFICATION_GRACE);
            if let Some(after) = after {
                for pending in &mut self.pending_completions {
                    pending.sequence = after.saturating_add(1);
                    if let Some(id) = pending.message["task_id"].as_str() {
                        self.tasks.resume_from(id, pending.sequence);
                    }
                }
            }
        }
    }

    /// If the resident changed after admission but before the holder's note, recover
    /// the same receipt before replaying native activity or accepting user input.
    async fn recover_routed(&mut self) {
        let (Some(store), Some(holder)) = (
            &self.completion_inbox,
            self.pipe.as_ref().map(|pipe| pipe.holder_id.clone()),
        ) else {
            return;
        };
        let mut changed = false;
        for completion in self.tasks.completing() {
            let receipt = completion.receipt_id(&holder);
            if matches!(
                store.confirm_completion(&self.session, &receipt).await,
                Ok(true)
            ) {
                self.tasks.mark_routed(completion.task_id(), receipt);
                self.pending_completions
                    .retain(|pending| pending.message["task_id"] != completion.task_id());
                changed = true;
            }
        }
        if changed && let Err(error) = self.note_tasks().await {
            eprintln!("Could not record Claude's recovered completion receipt: {error}");
        }
    }

    async fn route_pending(&mut self) -> io::Result<()> {
        self.fallback_at = None;
        while let Some(frame) = self
            .pipe
            .as_mut()
            .and_then(|pipe| pipe.output.try_recv().ok())
        {
            self.output(frame).await?;
            if self.running.is_some() || self.own.is_some() {
                return Ok(());
            }
        }
        if self.pending_completions.iter().any(|pending| {
            tasks::completion_outcome(&pending.message) != CompletionOutcome::Success
        }) {
            // A vanished task without an outcome isn't a proven success.
            self.offer_pending_now(None);
            return Ok(());
        }
        let Some(store) = self.completion_inbox.clone() else {
            return Ok(());
        };
        let Some(holder) = self.pipe.as_ref().map(|pipe| pipe.holder_id.clone()) else {
            return Ok(());
        };
        // The provider alone decides when native continuation starts. Grace and native
        // activity take priority before this fallback; a successful explicitly named
        // native follow-up can still retract an unselected notice, but cannot unsend
        // a selected prompt or identify a later legacy turn that names no task.
        for completion in self.tasks.completing() {
            if !self
                .pending_completions
                .iter()
                .any(|pending| pending.message["task_id"] == completion.task_id())
            {
                continue;
            }
            let input = completion_input(&completion, &holder, &self.tasks);
            let id = input.id.clone();
            if let Err(error) = store.admit_completion(&self.session, input).await {
                // Keep the holder's exact completion, not merely another attempt at a prompt.
                eprintln!("Could not keep Claude's background completion: {error}");
                self.fallback_at = Some(Instant::now() + Duration::from_secs(1));
                break;
            }
            self.tasks.mark_routed(completion.task_id(), id);
            self.pending_completions
                .retain(|pending| pending.message["task_id"] != completion.task_id());
            self.note_tasks().await?;
        }
        Ok(())
    }

    async fn note_tasks(&mut self) -> io::Result<()> {
        if let Some(pipe) = &mut self.pipe {
            let meta = pipe.task_meta(self.tasks.snapshot(), None);
            pipe.input.note(meta).await?;
        }
        Ok(())
    }

    /// Keep the original work order visible to parent reports until the admitted result
    /// finishes its turn (or is durably deferred/canceled). An unrelated user turn does
    /// not acknowledge routine news that is still waiting in the line.
    ///
    /// Returns whether the line couldn't be read and the check should try again.
    async fn settle_routed(&mut self) -> io::Result<bool> {
        let Some(store) = &self.completion_inbox else {
            return Ok(false);
        };
        let routed = self.tasks.routed();
        if routed.is_empty() {
            return Ok(false);
        }
        let line = match store.line(&self.session).await {
            Ok(Some(line)) => line,
            Ok(None) => return Ok(false),
            Err(_) => return Ok(true),
        };
        let mut changed = false;
        for completion in routed {
            if !line
                .iter()
                .any(|input| input.acknowledges(&completion.receipt) && !input.routine_deferred())
            {
                self.tasks.finish_completion(completion.task_id());
                changed = true;
            }
        }
        if changed {
            self.note_tasks().await?;
        }
        Ok(false)
    }

    async fn register_native_completions(
        &mut self,
        sequence: u64,
        ids: &[String],
    ) -> io::Result<bool> {
        if ids.is_empty() {
            return Ok(false);
        }
        self.recover_routed().await;
        if self.tasks.routed_native_started(ids, sequence) {
            // Persist the native turn's replay boundary before acknowledging the
            // frame. Its line receipt remains in place until a native result.
            self.note_tasks().await?;
        }
        Ok(self
            .tasks
            .routed()
            .iter()
            .any(|completion| ids.iter().any(|id| id == completion.task_id())))
    }

    async fn finish_routed_native(&mut self, succeeded: bool) {
        if succeeded && let Some(store) = &self.completion_inbox {
            for completion in self.tasks.routed() {
                if completion.native_from.is_some()
                    && let Err(error) = store
                        .retract_completion(&self.session, &completion.receipt)
                        .await
                {
                    eprintln!("Could not retract Claude's native completion notice: {error}");
                }
            }
        }
        self.tasks.clear_routed_native();
    }

    fn offer_pending_now(&mut self, after: Option<u64>) {
        self.fallback_at = None;
        let pending = std::mem::take(&mut self.pending_completions);
        if let Some(first) = pending.first() {
            let sequence = after
                .map(|seq| seq.saturating_add(1))
                .unwrap_or(first.sequence);
            for item in &pending {
                if let Some(id) = item.message["task_id"].as_str() {
                    self.tasks.resume_from(id, sequence);
                }
            }
            let service = pending.iter().all(|item| item.message["task_id"].as_str().is_some_and(|id| self.tasks.service(id)));
            self.offer_own(sequence, service);
            if let Some(own) = &mut self.own {
                own.notifications
                    .extend(pending.into_iter().map(|pending| pending.message));
            }
        }
    }

    /// Native activity cancels fallback injection, but an explicit notification of B does not
    /// mean A was handled as well. Keep the other completions queued after this native turn.
    fn native_activity(&mut self, ids: &[String]) -> bool {
        let mut changed = false;
        if let Some(notification) = self.notification.take() {
            changed = true;
            let kept = self.tasks.completing();
            if ids.is_empty() {
                self.assumed_native = notification
                    .tasks
                    .first()
                    .and_then(|task| task["task_id"].as_str())
                    .map(str::to_owned);
            }
            for task in notification.tasks {
                let Some(id) = task["task_id"].as_str() else {
                    continue;
                };
                if ids.iter().any(|native| native == id) {
                    self.tasks.mark_handling(id);
                    continue;
                }
                self.tasks.mark_pending(id);
                if let Some(completion) = kept
                    .iter()
                    .find(|completion| completion.message["task_id"] == id)
                    && !self
                        .pending_completions
                        .iter()
                        .any(|pending| pending.message["task_id"] == id)
                {
                    self.pending_completions.push(PendingCompletion {
                        sequence: completion.sequence,
                        message: completion.message.clone(),
                    });
                }
            }
        }
        if !ids.is_empty() {
            changed |= self.assumed_native.take().is_some();
            self.pending_completions.retain(|pending| {
                let Some(id) = pending.message["task_id"].as_str() else {
                    return true;
                };
                if ids.iter().any(|native| native == id) {
                    self.tasks.mark_handling(id);
                    changed = true;
                    false
                } else {
                    true
                }
            });
        }
        if changed
            && let Some(state) = self
                .running
                .as_mut()
                .and_then(|turn| turn.note.state.as_mut())
                .and_then(Value::as_object_mut)
        {
            state.remove("taskNotifications");
            let handling: Vec<_> = self
                .tasks
                .completing()
                .into_iter()
                .filter(|completion| completion.handling)
                .filter_map(|completion| completion.message["task_id"].as_str().map(str::to_owned))
                .collect();
            state.insert("completionIds".into(), json!(handling));
            if let Some(id) = &self.assumed_native {
                state.insert("assumedNativeCompletion".into(), json!(id));
            } else {
                state.remove("assumedNativeCompletion");
            }
        }
        changed
    }

    async fn deliver_notification(&mut self) -> io::Result<()> {
        let Some(notification) = self.notification.take() else {
            return Ok(());
        };
        let Some(turn) = self.running.as_mut().filter(|turn| !turn.stop.stopping()) else {
            return Ok(());
        };
        let id = unique_id()?;
        turn.prompt = Some(id.clone());
        let frame = user_frame(
            id,
            vec![json!({ "type":"text", "text":notification_text(&notification.tasks) })],
            false,
        );
        let pipe = self.pipe.as_mut().ok_or_else(stopped)?;
        if let Some(state) = turn.note.state.as_mut().and_then(Value::as_object_mut) {
            state.remove("taskNotifications");
            state.insert("taskNotificationSent".into(), json!(true));
            state.insert("taskNotificationPrompt".into(), json!(turn.prompt));
        }
        // This note removes the pending tasks. On a two-frame holder the
        // continuation must already be there before the note can say so.
        pipe.say(&frame, turn_note(Some(&turn.note))?, NoteOrder::After).await
    }

    /// A move declines native offers and stops helpers, but it does not
    /// cancel a completed task's result. Transfer pending results to the
    /// fenced inbox before retiring their holder. Already routed results
    /// have a durable receipt there, including after a resident restart.
    async fn keep_move_results(&mut self) -> io::Result<()> {
        if self.running.is_some() || self.recovery.is_some() { return Ok(()); }
        let Some(store) = &self.completion_inbox else { return Ok(()) };
        let results = self.tasks.completing();
        if results.is_empty() && !self.tasks.has_routed() || !store.move_holds_line(&self.session).await? {
            return Ok(());
        }
        for completion in results {
            let holder = &self.pipe.as_ref().ok_or(io::ErrorKind::NotConnected)?.holder_id;
            store.admit_completion(&self.session, completion_input(&completion, holder, &self.tasks)).await?;
        }
        self.tasks.finish_completions();
        self.pending_completions.clear();
        self.fallback_at = None;
        self.note_tasks().await
    }

    /// A turn it began on its own that isn't taken: it stops (nothing would show what it does),
    /// and what it asked goes by the last turn's rules.
    async fn turn_away(&mut self) -> io::Result<()> {
        if let Err(error) = self.keep_move_results().await {
            // Retain the holder checkpoint on a failed admission, just as
            // for an ordinary fallback. A move cannot cut a busy holder.
            eprintln!("Could not keep Claude's background completion: {error}");
            if let Some(own) = &mut self.own {
                own.forget_at = Some(Instant::now() + Duration::from_secs(1));
            }
            return Ok(());
        }
        // Stopped, not left to the next resident: a late task_notification must not begin
        // again what it was handling.
        if !self.own_turns.handing_over() && self.own.as_ref().is_some_and(|own| !own.turned_away) {
            self.native_turn_ended(None);
        }
        for (id, request) in self.stop_own().await? {
            self.ask(id, request).await?;
        }
        Ok(())
    }

    /// A turn ended (or was stopped) at `through`: the results Claude Code gave it are dealt
    /// with, whenever their lifecycle events come. One given since belongs to the next turn.
    fn native_turn_ended(&mut self, through: Option<u64>) {
        let Some(through) = through.or_else(|| self.pipe.as_ref().map(|pipe| pipe.sequence)) else {
            self.native_notifications.clear();
            return;
        };
        let tasks = &self.tasks;
        self.native_notifications.retain(|id, from| {
            if *from > through {
                return true;
            }
            tasks.mark_delivered(id, through);
            false
        });
    }

    /// Stops the turn it began on its own, if one waits: what it asked, still to be answered.
    async fn stop_own(&mut self) -> io::Result<Vec<(String, Value)>> {
        let Some(own) = self.own.as_mut().filter(|own| !own.turned_away) else {
            return Ok(Vec::new());
        };
        own.turned_away = true;
        self.pending_completions.clear();
        self.tasks.finish_turn_completions(&HashSet::new());
        self.tasks.clear_routed_native();
        if let Some(pipe) = &mut self.pipe {
            pipe.pending_own_from = None;
            let meta = pipe.task_meta(self.tasks.snapshot(), None);
            pipe.input.note(meta).await?;
        }
        own.forget_at = Some(Instant::now() + OWN_QUIET);
        let over = !own.unfinished();
        let asks = own
            .said
            .drain(..)
            .filter_map(|said| match said {
                OwnFrame::Ask(id, request) => Some((id, request)),
                OwnFrame::Message(..) => None,
            })
            .collect();
        if over {
            // Over already: nothing to stop, and what it says next begins another.
            self.own = None;
        } else if let Some(pipe) = &mut self.pipe {
            pipe.send(json!({ "subtype":"interrupt" })).await?;
        }
        Ok(asks)
    }

    async fn compact_at(&mut self, model: &str, bot: bool) -> io::Result<Option<u64>> {
        let home = self.program.home.root().to_owned();
        let session = self.session.clone();
        let choice = tokio::task::spawn_blocking(move || {
            crate::session_view::Compaction::for_session(&home, &session, bot)
        }).await?;
        // How much the model holds: as this conversation's turns said, or as the account's list does.
        let heard = self
            .state
            .get("claudeWindow")
            .filter(|window| window["model"] == model)
            .and_then(|window| window["size"].as_u64());
        // A fixed threshold only uses the window this conversation actually reported.
        // Only Never needs a probe before the first message.
        if matches!(choice, crate::session_view::Compaction::Never) && heard.is_none() {
            let _ = self.models.refresh(self.program.clone()).await;
        }
        let window = match heard {
            Some(size) => Some(size),
            None => match self.models.clone().heard_window(model).await {
                Some(size) => Some(size),
                None => self.models.clone().window(model).await,
            },
        };
        let chosen = match choice {
            crate::session_view::Compaction::At(tokens) => u64::from(tokens),
            crate::session_view::Compaction::Never if window.is_some_and(|size| size >= 900_000) => return Ok(None),
            // Exactly the legacy Never behavior on smaller models.
            crate::session_view::Compaction::Never => return Ok(Some(400_000)),
        };
        // The flag supplies a compacting window (the launch adds Claude's 33k reserve).
        // Once this conversation has said how much it actually holds, don't set a larger window.
        // A probe of an alias can differ from the window its conversation is eventually given;
        // until that turn's own reading, let Claude apply its native window instead.
        Ok(Some(heard.map_or(chosen, |size| chosen.min(size.saturating_sub(33_000).max(1)))))
    }

    async fn prepare_turn(&mut self, instructions: &str, model: &ModelRef, plan: bool) -> io::Result<()> {
        let pipe = self.pipe.as_ref().expect("Claude process created above");
        if pipe.needs_initialize {
            let request = initialize(instructions, &pipe.subagents);
            let answer = self.control(request).await?;
            if !matches!(answer, wire::ReplyBody::Success { .. }) {
                return Err(io::Error::other("Claude Code didn't reconnect."));
            }
            self.pipe.as_mut().ok_or_else(stopped)?.needs_initialize = false;
        }
        if self
            .configured
            .as_ref()
            .is_none_or(|config| &config.0 != model || config.1 != plan)
        {
            configure(self, model, plan).await?;
            self.configured = Some((model.clone(), plan));
        }
        self.tell_tools().await
    }

    async fn launch(
        &mut self,
        instructions: &str,
        compact_at: Option<u64>,
        plan: bool,
        subagents: crate::custom_subagents::ClaudeSettings,
        skills: Skills,
        project: ClaudeStart,
        bot: bool,
        cancel: &CancellationToken,
        stop: &mut watch::Receiver<()>,
    ) -> io::Result<()> {
        let updates = self.program.updates();
        let program = self.program.clone();
        let session = self.session.clone();
        let directory = self.directory.clone();
        let provider = self.provider.clone();
        let native = self
            .state
            .get("claudeSession")
            .and_then(Value::as_str)
            .filter(|id| is_uuid(id))
            .map(str::to_owned);
        let resume =
            native.is_some() && self.state.get("claudeStarted") == Some(&Value::Bool(true));
        let resume_at = self
            .state
            .get("claudeResumeAt")
            .map(|at| {
                at.as_str()
                    .filter(|id| resume && is_uuid(id))
                    .map(str::to_owned)
                    .ok_or_else(|| io::Error::other("Claude Code's saved rewind point is invalid."))
            })
            .transpose()?;
        // A new conversation counts its cost from nothing, and has the instructions it's given now.
        if !resume {
            self.state.remove("claudeCost");
            self.state
                .insert("claudeTold".into(), Value::String(instructions.to_owned()));
        }
        let native = native.map_or_else(unique_id, Ok)?;
        let sign_in = self.program.sign_in_mark().await;
        let (start, _staged) = tokio::task::spawn_blocking(move || {
            turn_launch(
                program, session, directory, provider, native, resume, resume_at, compact_at, plan,
                subagents, skills, project, bot,
            )
        })
        .await??;
        let controller = Directory::for_home(&self.program.home)
            .start_cancellable(
                &self.program.holder_binary,
                start,
                start_cancelled(cancel, stop),
            )
            .await?;
        let mut pipe = Pipe::new(controller, false);
        pipe.sign_in = sign_in;
        pipe.program = Some(updates);
        let request = initialize(instructions, &pipe.subagents);
        self.pipe = Some(pipe);
        let initialized = tokio::select! {
            biased;
            () = start_cancelled(cancel, stop) => Err(stopped()),
            answer = self.control(request) => answer,
        };
        match initialized {
            Ok(wire::ReplyBody::Success {
                pending_permission_requests,
                ..
            }) => {
                let pipe = self.pipe.as_mut().ok_or_else(stopped)?;
                pipe.can_reconnect = pending_permission_requests.is_some();
                pipe.input
                    .note(Metadata::from_iter([
                        ("claudeReconnect".into(), Value::Bool(pipe.can_reconnect)),
                        (
                            INSTRUCTIONS.into(),
                            Value::String(instructions.to_owned()),
                        ),
                        (
                            "claudeSignIn".into(),
                            pipe.sign_in.clone().map_or(Value::Null, Value::String),
                        ),
                    ]))
                    .await
                    .map_err(|error| pipe.classify_loss(error))?;
                Ok(())
            }
            other => {
                if let Some(pipe) = self.pipe.take() {
                    let _ = pipe.stop().await;
                }
                other.and(Err(io::Error::other("Claude Code didn't initialize.")))
            }
        }
    }

    async fn steer(&mut self, turn: &str, prompt: Prompt) -> io::Result<Steer> {
        let Some(active) = &mut self.running else {
            return Ok(Steer::Declined);
        };
        if active.id != turn || active.stop.stopping() {
            return Ok(Steer::Declined);
        }
        let pipe = self.pipe.as_mut().ok_or_else(stopped)?;
        let id = prompt.id.clone();
        let frame = message(&self.session, prompt, true).await?;
        let native = frame["uuid"].as_str().expect("prompt UUID");
        if active.steered.iter().any(|sent| sent.native == native) {
            return Ok(Steer::Accepted);
        }
        active.steered.push(Steered {
            native: native.into(),
            kuvo: id.clone(),
        });
        let state = active.note.state.get_or_insert_with(|| json!({}));
        state["steered"] = json!(active.steered);
        state["compact"] = json!(active.explicit_compaction);
        if pipe.say(&frame, turn_note(Some(&active.note))?, NoteOrder::Before).await.is_err() {
            return Ok(Steer::InDoubt(SteerReceipt {
                thread: self.session.clone(),
                turn: turn.into(),
                message: native.into(),
                holder: None,
            }));
        }
        if !pipe.says_reads {
            let taken = TurnEvent::Message { id, read: MessageRead::AfterStep };
            active.sink.event(envelope(None, Delivery::Live, taken)).await?;
        }
        Ok(Steer::Accepted)
    }

    /// Whether Claude Code took a steered message: unknown while a turn that was handed it
    /// hasn't said, then whether its transcript has it.
    async fn resolve(&mut self, receipt: SteerReceipt) -> io::Result<Option<bool>> {
        if receipt.thread != self.session {
            return Ok(None);
        }
        let handed =
            |steered: &[Steered]| steered.iter().any(|sent| sent.native == receipt.message);
        let recovered = self.recovery.as_ref().is_some_and(|note| {
            note.state
                .as_ref()
                .and_then(|state| state.get("steered"))
                .and_then(|steered| serde_json::from_value::<Vec<Steered>>(steered.clone()).ok())
                .is_some_and(|steered| handed(&steered))
        });
        if recovered
            || self
                .running
                .as_ref()
                .is_some_and(|turn| handed(&turn.steered))
        {
            return Ok(None);
        }
        let Some(native) = self
            .state
            .get("claudeSession")
            .and_then(Value::as_str)
            .filter(|id| is_uuid(id))
            .map(str::to_owned)
        else {
            return Ok(Some(false));
        };
        let Some(config) = self.program.config_home(&self.directory) else {
            return Ok(None);
        };
        let found =
            tokio::task::spawn_blocking(move || transcript_has(&config, &native, &receipt.message))
                .await?;
        Ok(found.ok())
    }

    async fn interrupt(&mut self, turn: &str) -> io::Result<()> {
        self.request_stop(turn, StopRequest::User).await
    }
    async fn request_stop(&mut self, turn: &str, reason: StopRequest) -> io::Result<()> {
        if let Some(active) = &mut self.running
            && active.id == turn
        {
            if active.stop.stopping() {
                if matches!(reason, StopRequest::User) {
                    active.stop = reason;
                }
                return Ok(());
            }
            active.stop = reason;
            self.deadline = Some(Instant::now() + STOP_TIMEOUT);
            if let Some(pipe) = &mut self.pipe {
                pipe.send(json!({ "subtype":"interrupt" })).await?;
            }
            // What it asks goes, and it's told no.
            for (id, ask) in self.asks.drain().collect::<Vec<_>>() {
                ask.task.abort();
                self.answered.insert(id.clone());
                if let Some(sink) = &ask.sink {
                    sink.cancel_ask(&ask.stable).await?;
                }
                if let (Some(body), Some(pipe)) = (ask.stopped, &mut self.pipe) {
                    pipe.reply(&id, Ok(body)).await?;
                }
            }
        }
        Ok(())
    }

    async fn output(&mut self, output: Output) -> io::Result<()> {
        match output {
            Output::Line { sequence, line, .. } => self.line(sequence, &line, false).await,
            Output::Stderr { text } => {
                if let Some(pipe) = &mut self.pipe {
                    pipe.said.add(&text);
                }
                Ok(())
            }
            Output::Exited { .. } => {
                if let Some(pipe) = &mut self.pipe {
                    pipe.exited = true;
                }
                self.replay_caught_up().await?;
                if let Some(pipe) = &mut self.pipe {
                    let _ = pipe.input.bye().await;
                }
                self.ended().await
            }
            Output::Prepared { prepared } => {
                if let Some(preparing) = self.prepare.take() {
                    let Preparing {
                        reply,
                        from,
                        open,
                        reply_generation,
                    } = preparing;
                    if prepared || !open {
                        // The holder delivered all frames through the prepare boundary, including
                        // requests that arrived as we prepared. Settle those answers too.
                        if let Err(error) = self.drain_answers().await {
                            let _ = reply.send(Err(error));
                            return Ok(());
                        }
                        // A reply sent after the last Prepare may still be in the
                        // holder's controller socket. A new Prepared confirms the
                        // holder forwarded it before we disconnect, including ones
                        // sent by the actor's normal reply branch.
                        if let Some(pipe) = &mut self.pipe
                            && pipe.reply_generation != reply_generation
                        {
                            if let Err(error) = pipe.input.prepare(from).await {
                                let _ = reply.send(Err(error));
                            } else {
                                self.prepare = Some(Preparing {
                                    reply,
                                    from,
                                    open: true,
                                    reply_generation: pipe.reply_generation,
                                });
                            }
                            return Ok(());
                        }
                        self.pipe.take();
                        let mut result = Ok(());
                        for (_, child) in self.children.drain() {
                            if let Err(error) = child.handle.detach().await {
                                result = Err(error);
                            }
                        }
                        if let Some(turn) = self.running.take() {
                            *self
                                .handed
                                .lock()
                                .unwrap_or_else(|error| error.into_inner()) = Some(turn.sink);
                        }
                        self.closing = true;
                        let _ = reply.send(result);
                    } else {
                        let _ = reply.send(Err(io::Error::other(
                            "Claude Code's turn no longer fits in the holder journal.",
                        )));
                    }
                }
                Ok(())
            }
            Output::Refused { refused } => {
                if let Some(pipe) = &mut self.pipe {
                    pipe.said.add(&refused);
                }
                self.ended().await
            }
            _ => self.ended().await,
        }
    }

    async fn line(&mut self, sequence: u64, line: &str, starting: bool) -> io::Result<()> {
        let pipe = self.pipe.as_mut().ok_or_else(stopped)?;
        pipe.sequence = pipe.sequence.max(sequence);
        let replay = pipe
            .replay_through
            .is_some_and(|through| sequence <= through);
        if pipe.replay_through.is_some() && !replay {
            pipe.replay_through = None;
            pipe.input.unpin().await?;
            self.replay_caught_up().await?;
        }
        match serde_json::from_str::<wire::Frame>(line) {
            Ok(wire::Frame::ControlRequest {
                request_id,
                request,
            }) => {
                let child = serde_json::from_value::<Request>(request.clone())
                    .ok()
                    .and_then(|request| {
                        request
                            .agent_id()
                            .and_then(|agent| self.child_tasks.get(agent))
                            .map(|(call, _)| self.children.contains_key(call))
                    })
                    .unwrap_or(false);
                if starting && self.own.is_none() && !child {
                    // A main-conversation request during configuration belongs to the
                    // turn being started. Its policy will be ready when the prompt is sent.
                    // An existing child has its own policy and can be answered right now.
                    self.pipe
                        .as_mut()
                        .ok_or_else(stopped)?
                        .deferred
                        .push((request_id, request));
                } else {
                    self.ask(request_id, request).await?;
                }
            }
            Ok(wire::Frame::ControlCancelRequest { request_id }) => {
                if let Some(pipe) = &mut self.pipe {
                    pipe.deferred.retain(|(id, _)| *id != request_id);
                }
                self.cancel(&request_id).await?
            }
            Ok(wire::Frame::ControlResponse { response }) => {
                if let Some(reply) = self.pending.remove(&response.request_id) {
                    let _ = reply.send(match response.body {
                        wire::ReplyBody::Success { response, .. } => Ok(response),
                        wire::ReplyBody::Error => {
                            Err(io::Error::other("Claude Code didn't do that."))
                        }
                    });
                } else if self.pipe.as_ref().and_then(|pipe| pipe.reconnect.as_ref())
                    == Some(&response.request_id)
                {
                    self.reconnected(response.body).await?;
                }
            }
            Ok(wire::Frame::Message) => {
                if let Some(pipe) = &mut self.pipe {
                    pipe.said.forget();
                }
                let message: Value = serde_json::from_str(line)?;
                let checkpoint = self.pipe.as_ref().and_then(|pipe| pipe.task_checkpoint);
                let unseen = !replay || checkpoint.is_some_and(|through| sequence > through);
                let legacy_completion = replay
                    && checkpoint.is_none()
                    && message["subtype"] == "task_notification"
                    && message["task_id"]
                        .as_str()
                        .is_some_and(|id| self.legacy_task_ids.remove(id));
                let mut routed_native = false;
                if unseen
                    || self
                        .running
                        .as_ref()
                        .is_some_and(|turn| sequence > turn.note.from)
                {
                    let ids = native_notification_ids(&message);
                    routed_native = self.register_native_completions(sequence, &ids).await?;
                    for id in ids {
                        self.tasks.renew_delivery(&id, sequence);
                        self.native_notifications.insert(id, sequence);
                    }
                }
                if unseen
                    && message["subtype"] == "task_started"
                    && let Some(id) = message["task_id"].as_str()
                {
                    self.native_notifications.remove(id);
                    self.tasks.renew_delivery(id, sequence);
                }
                if unseen {
                    for task in self.tasks.disappeared(&message) {
                        self.task_completed(sequence, &task);
                    }
                }
                if unseen || legacy_completion {
                    self.task_completed(sequence, &message);
                    if message["subtype"] == "task_notification"
                        && let Some(id) = message["task_id"].as_str()
                    {
                        self.native_notifications.remove(id);
                    }
                }
                if unseen && asks_the_model(&message) {
                    self.went_with_request(sequence).await?;
                }
                if (unseen || checkpoint.is_none())
                    && self.tasks.frame(&message)
                    && (unseen || legacy_completion)
                    && let Some(pipe) = &mut self.pipe
                {
                    let meta = pipe.task_meta(self.tasks.snapshot(), Some(sequence));
                    pipe.input.note(meta).await?;
                }
                // Unseen replay while idle is new native work.
                let old = replay && !(unseen && self.running.is_none());
                let children = self.children.len();
                self.message(sequence, old, &message).await?;
                if routed_native && let Some(own) = &mut self.own {
                    own.routed_native = true;
                }
                let saved = self.ending.any_saved();
                if self.running.is_none() && (saved || self.children.len() != children) {
                    self.note_children().await?;
                }
            }
            Err(_) => {}
        }
        if let Some(from) = self
            .own
            .as_ref()
            .filter(|own| !own.turned_away && own.has_completion() && own.spoke())
            .map(|own| own.from)
            && let Some(pipe) = &mut self.pipe
            && pipe.pending_own_from != Some(from)
        {
            pipe.pending_own_from = Some(from);
            let meta = pipe.task_meta(self.tasks.snapshot(), None);
            pipe.input.note(meta).await?;
        }
        if let Some(pipe) = &mut self.pipe {
            pipe.input.acknowledge(sequence).await?;
            if pipe
                .replay_through
                .is_some_and(|through| sequence >= through)
            {
                pipe.replay_through = None;
                let meta = pipe.task_meta(self.tasks.snapshot(), Some(sequence));
                pipe.input.note(meta).await?;
                pipe.input.unpin().await?;
                self.legacy_task_ids.clear();
                if self.running.is_some() {
                    self.replay_caught_up().await?;
                } else {
                    // The replay's result is already written; there is no open sink left.
                    self.replay_sink = None;
                }
            }
        }
        if !starting {
            self.retire_if_quiet().await;
        }
        Ok(())
    }

    async fn replay_caught_up(&mut self) -> io::Result<()> {
        if let Some(sink) = self.replay_sink.take() {
            sink.event(envelope(None, Delivery::Replay, TurnEvent::ReplayCaughtUp))
                .await?;
        }
        Ok(())
    }

    async fn reconnected(&mut self, body: wire::ReplyBody) -> io::Result<()> {
        let pipe = self.pipe.as_mut().ok_or_else(stopped)?;
        pipe.reconnect.take();
        let relisting = std::mem::take(&mut pipe.relisting);
        let wire::ReplyBody::Success {
            pending_permission_requests: Some(asks),
            response,
        } = body
        else {
            let pipe = self.pipe.take().expect("reconnecting process");
            let _ = pipe.stop().await;
            self.tasks.gone();
            return Err(io::Error::other(
                "Claude Code couldn't recover its open tool requests.",
            ));
        };
        pipe.can_reconnect = true;
        pipe.needs_initialize = false;
        // Only after a takeover is what it's doing news: a turn already under way, its own or
        // yours, goes on as it was.
        if !relisting
            && matches!(
                response["session_state"].as_str(),
                Some("running" | "requires_action")
            )
        {
            let sequence = pipe.sequence;
            self.native_activity(&[]);
            if self.own.is_none() && !self.pending_completions.is_empty() {
                self.offer_pending_now(None);
            }
            if let Some(own) = &mut self.own {
                own.said.push(OwnFrame::Message(sequence, json!({"type":"system","subtype":"session_state_changed","state":response["session_state"]})));
            }
        }
        for frame in asks {
            if let wire::Frame::ControlRequest {
                request_id,
                request,
            } = frame
            {
                self.ask(request_id, request).await?;
            }
        }
        Ok(())
    }

    async fn resume_known_child(&mut self, call: &str, sequence: u64) -> io::Result<()> {
        if self.children.contains_key(call) {
            return Ok(());
        }
        let (Some(turn), Some(known)) = (self.running.as_ref(), known_child(&self.state, call))
        else {
            return Ok(());
        };
        let logical =
            crate::subagent::continued_turn(&known.session_id, &turn.id, &sequence.to_string());
        let handle = turn
            .sink
            .resume_subagent(&known.session_id, logical, true)
            .await?;
        if let Some(native) = known.agent_id {
            self.child_tasks.insert(native, (call.into(), true));
        }
        self.children.insert(
            call.into(),
            ChildLane {
                from: sequence.saturating_sub(1),
                parent_turn: turn.id.clone(),
                model: turn.model.clone(),
                background: true,
                handle,
                projection: Projection::new(false, false),
                state: Default::default(),
                noticed: Default::default(),
            },
        );
        Ok(())
    }

    async fn child_message(&mut self, sequence: u64, message: &Value) -> io::Result<bool> {
        if let Some(call) = message["parent_tool_use_id"].as_str() {
            // A completion alone is never a new run of an already ended child.
            if message["type"] == "assistant"
                || (message["type"] == "stream_event"
                    && message["event"]["type"] == "message_start")
            {
                self.resume_known_child(call, sequence).await?;
            }
            let (events, backgrounded) = if let Some(child) = self
                .children
                .get_mut(call)
                .filter(|child| sequence > child.from)
            {
                let mut frame = message.clone();
                frame["parent_tool_use_id"] = Value::Null;
                let events = child.projection.frame(
                    &frame,
                    &child.model,
                    &mut child.state,
                    &mut child.noticed,
                );
                (events, child.projection.take_backgrounded())
            } else {
                return Ok(true);
            };
            for id in backgrounded {
                mark_child_background(&mut self.children, &mut self.child_tasks, &id);
            }
            for mut event in events {
                self.tasks.describe_tool(&mut event);
                if let TurnEvent::Tool {
                    id, name, state, ..
                } = &mut event
                    && name == "subagent"
                {
                    if let ToolState::Running { input } = state
                        && !self.children.contains_key(id)
                    {
                        let Some(parent) = self.children.get(call) else {
                            break;
                        };
                        let model = parent.model.clone();
                        let parent_turn = parent.parent_turn.clone();
                        let background = self
                            .child_tasks
                            .values()
                            .find(|(key, _)| key == id)
                            .map(|(_, background)| *background)
                            .unwrap_or_else(|| parent.projection.child_is_background(id));
                        let handle = parent
                            .handle
                            .spawn_nested(task_for(id, input, model.clone(), background))
                            .await?;
                        let known = KnownChild {
                            session_id: handle.id().into(),
                            title: input["description"].as_str().unwrap_or_default().into(),
                            kind: input["agent"].as_str().map(str::to_owned),
                            agent_id: self
                                .child_tasks
                                .iter()
                                .find(|(_, (key, _))| key == id)
                                .map(|(native, _)| native.clone()),
                        };
                        if remember_child(&mut self.state, id, known)? {
                            parent
                                .handle
                                .save_parent_state(
                                    &self.session,
                                    &self.provider,
                                    self.state.clone(),
                                )
                                .await?;
                        }
                        self.children.insert(
                            id.clone(),
                            ChildLane {
                                from: sequence.saturating_sub(1),
                                parent_turn,
                                model,
                                background,
                                handle,
                                projection: Projection::new(false, false),
                                state: Default::default(),
                                noticed: Default::default(),
                            },
                        );
                    }
                    if let Some(child) = self.children.get(id) {
                        let outcome = match state {
                            ToolState::Completed { .. } if !child.background => {
                                Some(Outcome::Succeeded)
                            }
                            ToolState::Failed { error, .. } => Some(Outcome::Failed(error.clone())),
                            _ => None,
                        };
                        if let Some(outcome) = outcome
                        {
                            self.end_child(id, outcome).await?;
                        }
                    }
                }
                if let Some(child) = self.children.get(call) {
                    child.handle.event(event).await?;
                }
            }
            return Ok(true);
        }
        if message["type"] != "system" {
            return Ok(false);
        }
        let task = message["task_id"].as_str();
        match message["subtype"].as_str() {
            Some("task_started") if message["task_type"] == "local_agent" => {
                if let (Some(task), Some(call)) = (task, message["tool_use_id"].as_str()) {
                    let resumed = self
                        .state
                        .get("claudeSubagents")
                        .and_then(Value::as_object)
                        .and_then(|knowns| {
                            knowns.iter().find_map(|(earlier, value)| {
                                let known =
                                    serde_json::from_value::<KnownChild>(value.clone()).ok()?;
                                (earlier != call && known.agent_id.as_deref() == Some(task))
                                    .then(|| earlier.clone())
                            })
                        });
                    if let Some(earlier) = resumed {
                        self.resume_known_child(&earlier, sequence).await?;
                        self.child_tasks.insert(task.into(), (earlier, true));
                        return Ok(false);
                    }
                    let background = message["is_backgrounded"].as_bool().unwrap_or_else(|| {
                        self.children
                            .get(call)
                            .is_some_and(|child| child.background)
                    });
                    self.child_tasks
                        .insert(task.into(), (call.into(), background));
                    if let Some(mut known) = known_child(&self.state, call) {
                        known.agent_id = Some(task.into());
                        if remember_child(&mut self.state, call, known)? {
                            if let Some(turn) = &self.running {
                                turn.sink.save_state(self.state.clone()).await?;
                            } else if let Some(child) = self.children.get(call) {
                                child
                                    .handle
                                    .save_parent_state(
                                        &self.session,
                                        &self.provider,
                                        self.state.clone(),
                                    )
                                    .await?;
                            }
                        }
                    }
                    if let Some(child) = self.children.get_mut(call) {
                        child.background = background;
                        child.handle.in_background(background);
                    }
                }
            }
            Some("task_updated") if message["patch"]["is_backgrounded"] == true => {
                if let Some(call) = task
                    .and_then(|task| self.child_tasks.get(task))
                    .map(|(call, _)| call.clone())
                {
                    mark_child_background(&mut self.children, &mut self.child_tasks, &call);
                }
            }
            Some("task_notification") => {
                let call = task
                    .and_then(|task| self.child_tasks.remove(task))
                    .map(|(call, _)| call)
                    .or_else(|| message["tool_use_id"].as_str().map(str::to_owned));
                if let Some(call) = call
                    && self
                        .children
                        .get(&call)
                        .is_some_and(|child| child.background)
                {
                    let outcome = match message["status"].as_str() {
                        Some("completed") => Outcome::Succeeded,
                        Some("failed") => Outcome::Failed(TurnError {
                            kind: "agent".into(),
                            message: message["summary"]
                                .as_str()
                                .unwrap_or("The subagent failed.")
                                .into(),
                            status: None,
                            limit: None,
                        }),
                        _ => Outcome::Interrupted,
                    };
                    self.end_child(&call, outcome).await?;
                }
            }
            _ => {}
        }
        Ok(false)
    }

    /// Ends the child `call` started. Its lines are kept until that's saved.
    async fn end_child(&mut self, call: &str, outcome: Outcome) -> io::Result<()> {
        end_child(&mut self.children, &mut self.ending, &self.child_tasks, call, outcome).await
    }

    /// Record background children, and those whose end isn't saved yet, before releasing the
    /// parent turn's replay range.
    fn saved_children(&self) -> Vec<ChildCheckpoint> {
        let ending = self.ending.unsaved().filter(|child| !self.children.contains_key(&child.call));
        self.children
            .iter()
            .filter_map(|(call, child)| checkpoint(&self.child_tasks, call, child))
            .chain(ending)
            .collect()
    }

    async fn note_children(&mut self) -> io::Result<()> {
        let children = self.saved_children();
        if let Some(pipe) = &mut self.pipe {
            pipe.input
                .note(Metadata::from_iter([(
                    "claudeChildren".into(),
                    json!(children),
                )]))
                .await?;
        }
        Ok(())
    }

    fn keeps_working(&self) -> bool {
        self.tasks.keeps_working() || self.children.values().any(|child| child.background)
    }

    async fn message(&mut self, sequence: u64, replay: bool, message: &Value) -> io::Result<()> {
        if self.child_message(sequence, message).await? {
            return Ok(());
        }
        // Where the plan's limits stand counts for the sign-in this Claude Code started under, while
        // it's still the one signed in (one from before a sign-in changed counts for no one).
        let heard_under = if message["type"] == "rate_limit_event" && self.running.is_some() {
            let started = self.pipe.as_ref().and_then(|pipe| pipe.sign_in.clone());
            let now = self.program.sign_in_mark().await;
            Some((started == now).then_some(started))
        } else {
            None
        };
        let Some(turn) = &self.running else {
            if !replay || self.own.as_ref().is_some_and(|own| sequence > own.from) {
                self.own_frame(sequence, message);
            }
            return Ok(());
        };
        if replay && sequence <= turn.note.from {
            return Ok(());
        }
        if main_turn_frame(message) || (self.notification.is_some() && asks_the_model(message)) {
            let ids = native_notification_ids(message);
            if self.native_activity(&ids)
                && let Some(pipe) = &mut self.pipe
            {
                let mut meta = turn_note(self.running.as_ref().map(|turn| &turn.note))?;
                meta.extend(pipe.task_meta(self.tasks.snapshot(), None));
                pipe.input.note(meta).await?;
            }
            if let Some(state) = self
                .running
                .as_mut()
                .and_then(|turn| turn.note.state.as_mut())
                .and_then(Value::as_object_mut)
                && state.get("taskNotificationSent") == Some(&Value::Bool(true))
                && !ids.is_empty()
            {
                state.insert("nativeNotificationCrossed".into(), json!(true));
            }
        }
        let turn = self.running.as_mut().expect("turn checked above");
        if turn.after_own && !message["parent_tool_use_id"].is_string() {
            // Claude is serial: if an older CLI doesn't identify the messages in a result,
            // the first result while the preceding turn is still ending belongs to that turn.
            let ours = message["user_message_uuids"].as_array().map(|uuids| {
                turn.prompt
                    .as_deref()
                    .is_some_and(|prompt| uuids.iter().any(|uuid| uuid == prompt))
            });
            let prior_result = ours != Some(true) && message["type"] == "result";
            if ours == Some(true) || prior_result {
                turn.after_own = false;
                // Keep the original overlap for a replay which starts before this frame.
                // Remember its end too, for a replay whose beginning was evicted.
                if let Some(state) = turn.note.state.as_mut() {
                    state["afterOwnThrough"] = json!(sequence);
                }
                if let Some(pipe) = &mut self.pipe {
                    pipe.input.note(turn_note(Some(&turn.note))?).await?;
                }
                if prior_result {
                    return Ok(());
                }
            }
        }
        let delivery = if replay {
            Delivery::Replay
        } else {
            Delivery::Live
        };
        let prior_state = self.state.clone();
        let fork_init = !message["parent_tool_use_id"].is_string()
            && message["type"] == "system"
            && message["subtype"] == "init"
            && self.state.contains_key("claudeResumeAt");
        if fork_init
            && (!message["session_id"].as_str().is_some_and(is_uuid)
                || self.state.get("claudeSession") == message.get("session_id"))
        {
            return Err(io::Error::other(
                "Claude Code did not open the requested fork.",
            ));
        }
        let events =
            turn.projection
                .frame(message, &turn.model, &mut self.state, &mut self.noticed);
        // A fork leaves the old transcript alone. Keep the cut in durable state until the
        // new session announces itself: if startup is interrupted, retry from the same old
        // transcript, or recover its init frame from the holder journal.
        if fork_init {
            self.state.remove("claudeResumeAt");
        }
        self.passed.extend(turn.projection.take_passed());
        for id in turn.projection.take_backgrounded() {
            mark_child_background(&mut self.children, &mut self.child_tasks, &id);
        }
        // A new conversation (its first, its /clear) or one just summarized has the
        // instructions it was started with.
        let main = !message["parent_tool_use_id"].is_string();
        let renewed = match (message["type"].as_str(), message["subtype"].as_str()) {
            (Some("system"), Some("init")) => {
                prior_state.get("claudeStarted") != Some(&Value::Bool(true))
                    || prior_state.get("claudeSession") != message.get("session_id")
            }
            (Some("conversation_reset"), _) => true,
            (Some("system"), Some("compact_boundary")) => main,
            _ => false,
        };
        if renewed && let Some(opened) = &self.instructions {
            self.state
                .insert("claudeTold".into(), Value::String(opened.clone()));
        }
        if self.state != prior_state {
            turn.sink.save_state(self.state.clone()).await?;
        }
        let mut events = events;
        let mut took = false;
        if main {
            // Said as Claude Code takes up each message it was sent. (A result names them only once
            // it's over: enough where it didn't say.)
            let taken: Vec<&str> = if message["type"] == "command_lifecycle" {
                if let Some(pipe) = &mut self.pipe {
                    pipe.says_reads |= message["command_uuid"].is_string();
                }
                message["command_uuid"].as_str().filter(|_| message["state"] == "started").into_iter().collect()
            } else {
                message["user_message_uuids"].as_array().into_iter().flatten().filter_map(Value::as_str).collect()
            };
            took = !taken.is_empty();
            let mut read = Vec::new();
            turn.steered.retain(|sent| {
                let still = !taken.contains(&sent.native.as_str());
                if !still {
                    read.push(TurnEvent::Message { id: sent.kuvo.clone(), read: MessageRead::Now });
                }
                still
            });
            events.splice(0..0, read);
        }
        // How much the model holds, as Claude Code said: a turn's result says (and it's known for
        // every conversation from then on); a reading before that, as it said last.
        let model = turn
            .projection
            .context_model()
            .unwrap_or(&turn.model.id)
            .to_owned();
        if message["type"] == "result" && message["is_error"] != true {
            self.models.ran(&turn.model.id, &model).await;
        }
        for event in &mut events {
            self.tasks.describe_tool(event);
            match event {
                TurnEvent::Context {
                    window: Some(size), ..
                } if message["type"] == "result" => {
                    self.models.note(&model, *size).await;
                    self.models.note(&turn.model.id, *size).await;
                }
                TurnEvent::Context { window, .. } if window.is_none() => {
                    *window = self.models.heard_window(&model).await;
                }
                _ => {}
            }
        }
        events.retain_mut(|event| match (event, &heard_under) {
            (TurnEvent::PlanLimit(reading), Some(Some(sign_in))) => {
                reading.sign_in = sign_in.clone();
                true
            }
            (TurnEvent::PlanLimit(_), _) => false,
            _ => true,
        });
        let count = events.len() as u32;
        for (ordinal, mut event) in events.into_iter().enumerate() {
            if let TurnEvent::Tool {
                id,
                name,
                state,
                metadata,
            } = &mut event
                && name == "subagent"
            {
                if let ToolState::Running { input } = state
                    && !self.children.contains_key(id)
                {
                    let background = self
                        .child_tasks
                        .values()
                        .find(|(call, _)| call == id)
                        .map(|(_, background)| *background)
                        .unwrap_or_else(|| turn.projection.child_is_background(id));
                    let handle = turn
                        .sink
                        .subagent(task_for(id, input, turn.model.clone(), background))
                        .await?;
                    let known = KnownChild {
                        session_id: handle.id().into(),
                        title: input["description"].as_str().unwrap_or_default().into(),
                        kind: input["agent"].as_str().map(str::to_owned),
                        agent_id: self
                            .child_tasks
                            .iter()
                            .find(|(_, (call, _))| call == id)
                            .map(|(native, _)| native.clone()),
                    };
                    if remember_child(&mut self.state, id, known)? {
                        turn.sink.save_state(self.state.clone()).await?;
                    }
                    self.children.insert(
                        id.clone(),
                        ChildLane {
                            from: sequence.saturating_sub(1),
                            parent_turn: turn.id.clone(),
                            model: turn.model.clone(),
                            background,
                            handle,
                            projection: Projection::new(false, false),
                            state: Default::default(),
                            noticed: Default::default(),
                        },
                    );
                }
                if let Some(child) = self.children.get(id) {
                    metadata.insert("sessionID".into(), json!(child.handle.id()));
                    let outcome = match state {
                        ToolState::Completed { .. } if !child.background => {
                            Some(Outcome::Succeeded)
                        }
                        ToolState::Failed { error, .. } => Some(Outcome::Failed(error.clone())),
                        _ => None,
                    };
                    if let Some(outcome) = outcome
                    {
                        end_child(&mut self.children, &mut self.ending, &self.child_tasks, id, outcome).await?;
                    }
                }
            }
            turn.sink
                .event(envelope(
                    Some(Position {
                        sequence,
                        ordinal: ordinal as u32,
                    }),
                    delivery,
                    event,
                ))
                .await?;
        }
        if message["parent_tool_use_id"].is_string() {
            return Ok(());
        }
        let acknowledged = message["user_message_uuids"].as_array();
        if !turn.after_own && (message["type"] == "assistant" || message["type"] == "stream_event")
        {
            turn.took_prompt = true;
        }
        if message["type"] != "result" {
            if self.deadline.is_some() && !turn.stop.stopping() {
                // At work again, on what it was sent as it answered: this ends with a result of its
                // own, however long a call of it says nothing.
                let works = took || matches!(message["type"].as_str(), Some("assistant" | "stream_event" | "user"));
                self.deadline = (!works).then(|| Instant::now() + MISSED_TIMEOUT);
            }
            return Ok(());
        }
        if turn
            .note
            .state
            .as_ref()
            .is_some_and(|state| state["taskNotificationSent"] == true)
            && !turn.stop.stopping()
            && acknowledged.is_some_and(|ids| {
                !ids.iter().any(|id| id.as_str() == turn.prompt.as_deref())
                    && (!ids.is_empty()
                        || turn
                            .note
                            .state
                            .as_ref()
                            .is_some_and(|state| state["nativeNotificationCrossed"] == true))
            })
        {
            if let Some(state) = turn.note.state.as_mut().and_then(Value::as_object_mut) {
                state.remove("nativeNotificationCrossed");
            }
            return Ok(());
        }
        let failure = turn.projection.failure(message);
        if failure.is_none()
            && !turn.stop.stopping()
            && acknowledged.is_some()
            && !turn.steered.is_empty()
        {
            self.deadline = Some(Instant::now() + MISSED_TIMEOUT);
            return Ok(());
        }
        if acknowledged.is_none() {
            turn.steered.clear();
        }
        let outcome = turn
            .stop
            .outcome()
            .unwrap_or_else(|| failure.map_or(Outcome::Succeeded, Outcome::Failed));
        turn.took_prompt = true;
        self.finish(
            outcome,
            Some(Position {
                sequence,
                ordinal: count,
            }),
            delivery,
        )
        .await
    }

    async fn ask(&mut self, request_id: String, data: Value) -> io::Result<()> {
        if self.asks.contains_key(&request_id) || self.answered.contains(&request_id) {
            return Ok(());
        }
        let mut request = serde_json::from_value::<Request>(data.clone())?;
        if let Some(printed) = request.printed() {
            let (program, session, directory) = (self.program.clone(), self.session.clone(), self.directory.clone());
            let task = self.replies.spawn({
                let id = request_id.clone();
                async move {
                    let answer = tokio::task::spawn_blocking(move || as_before(&program, &session, &directory, printed)).await;
                    (id, answer.map_err(io::Error::other))
                }
            });
            self.asks.insert(request_id.clone(), Ask { child: false, sink: None, stable: request_id, task, stopped: None });
            return Ok(());
        }
        let stable = request.stable_id(&request_id);
        let stable = match &self.pipe {
            Some(pipe) => pipe.ask_name(stable),
            None => stable.to_owned(),
        };
        let stopped = request.stopped();
        let child_call = request
            .agent_id()
            .and_then(|agent| self.child_tasks.get(agent))
            .map(|(call, _)| call.clone());
        let is_child = child_call
            .as_ref()
            .is_some_and(|call| self.children.contains_key(call));
        if !is_child && !matches!(&request, Request::Other) {
            if self.running.is_some() {
                self.native_activity(&[]);
            } else if self.own.is_none() && !self.pending_completions.is_empty() {
                self.offer_pending_now(None);
            }
        }
        let child = child_call.as_ref().and_then(|call| self.children.get(call));
        let (mut sink, plan, is_child) = if let Some(child) = child {
            (child.handle.asks(), false, true)
        } else if let Some(turn) = &self.running {
            let sink: Arc<dyn crate::session::AskSink> = turn.sink.clone();
            (
                Some(sink).filter(|_| !turn.stop.stopping()),
                turn.plan,
                false,
            )
        } else if let Some(own) = self.own.as_mut().filter(|own| !own.turned_away) {
            // A turn it began on its own: asked in the turn that takes it.
            own.said.push(OwnFrame::Ask(request_id, data));
            return Ok(());
        } else {
            // Between turns, its hooks go by the last turn's rules, never refused for want of one.
            (self.between_turns(&request), false, false)
        };
        let role = request
            .agent_type()
            .and_then(|name| self.pipe.as_ref()?.subagents.rules.get(name))
            .cloned();
        if let (Some(tool), Some(rules)) = (request.tool_id(), role.as_ref()) {
            self.role_asks.retain(|(id, _)| id != tool);
            self.role_asks.push_back((tool.into(), rules.clone()));
            while self.role_asks.len() > 100 {
                self.role_asks.pop_front();
            }
        }
        let role = role.or_else(|| {
            request.tool_id().and_then(|tool| {
                self.role_asks
                    .iter()
                    .find(|(id, _)| id == tool)
                    .map(|(_, rules)| rules.clone())
            })
        });
        if let (Some(current), Some(rules)) = (&sink, role)
            && let Some(role_sink) = current.for_role(rules)
        {
            sink = Some(role_sink);
        }
        let task = self.replies.spawn({
            let request_id = request_id.clone();
            let stable = stable.clone();
            let sink = sink.clone();
            async move { (request_id, request.answer(sink, stable, plan).await) }
        });
        self.asks.insert(
            request_id,
            Ask {
                child: is_child,
                sink,
                stable,
                task,
                stopped,
            },
        );
        Ok(())
    }

    /// What its hooks go by between turns: the last turn's rules (its questions have no one to
    /// ask).
    fn between_turns(&self, request: &Request) -> Option<Arc<dyn crate::session::AskSink>> {
        request.is_hook().then(|| {
            self.last_rules
                .clone()
                .unwrap_or_else(crate::turn_sink::no_turn_yet)
        })
    }

    /// An ask answered before anything else: by the last turn's rules, with no turn here.
    async fn answer_now(&mut self, id: String, request: Value) -> io::Result<()> {
        if self.answered.contains(&id) {
            return Ok(());
        }
        let mut request = serde_json::from_value::<Request>(request)?;
        if let Some(printed) = request.printed() {
            let (program, session, directory) = (self.program.clone(), self.session.clone(), self.directory.clone());
            let answer = tokio::task::spawn_blocking(move || as_before(&program, &session, &directory, printed)).await;
            if let Some(pipe) = &mut self.pipe {
                pipe.reply(&id, answer.map_err(|_| "Kuvo could not complete this tool request.")).await?;
            }
            self.answered.insert(id);
            return Ok(());
        }
        let rules = self.between_turns(&request);
        let body = request.answer(rules, id.clone(), false).await;
        if let Some(pipe) = &mut self.pipe {
            pipe.reply(
                &id,
                body.map_err(|_| "Kuvo could not complete this tool request."),
            )
            .await?;
        }
        self.answered.insert(id);
        Ok(())
    }

    async fn cancel(&mut self, id: &str) -> io::Result<()> {
        self.answered.insert(id.to_owned());
        if let Some(own) = &mut self.own {
            own.said
                .retain(|said| !matches!(said, OwnFrame::Ask(ask, _) if ask == id));
        }
        if let Some(ask) = self.asks.remove(id) {
            ask.task.abort();
            if let Some(sink) = ask.sink {
                sink.cancel_ask(&ask.stable).await?;
            }
        }
        Ok(())
    }

    async fn cancel_all(&mut self) -> io::Result<()> {
        for id in self
            .asks
            .iter()
            .filter(|(_, ask)| !ask.child)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>()
        {
            self.cancel(&id).await?;
        }
        Ok(())
    }

    /// The resident has stopped taking new user answers. Finish requests already being
    /// answered, but leave requests still awaiting the user open for the next resident.
    async fn drain_answers(&mut self) -> io::Result<()> {
        loop {
            while let Some(reply) = self.replies.try_join_next() {
                match reply {
                    Ok((id, body)) => self.answer(id, body).await?,
                    Err(error) if error.is_cancelled() => {}
                    Err(error) => return Err(io::Error::other(error)),
                }
            }
            if self.asks.is_empty() {
                return Ok(());
            }
            let reply = {
                let waiting =
                    futures_util::future::try_join_all(self.asks.values().map(|ask| async {
                        match &ask.sink {
                            Some(sink) => sink.wait_for_pending_ask(&ask.stable).await,
                            None => pending().await,
                        }
                    }));
                tokio::select! {
                    biased;
                    reply = self.replies.join_next() => reply,
                    result = waiting => {
                        result?;
                        return Ok(());
                    }
                }
            };
            match reply {
                Some(Ok((id, body))) => self.answer(id, body).await?,
                Some(Err(error)) if error.is_cancelled() => {}
                Some(Err(error)) => return Err(io::Error::other(error)),
                None => return Ok(()),
            }
        }
    }

    async fn answer(&mut self, id: String, body: io::Result<Value>) -> io::Result<()> {
        if self.asks.remove(&id).is_some()
            && let Some(pipe) = &mut self.pipe
        {
            pipe.reply(
                &id,
                body.map_err(|_| "Kuvo could not complete this tool request."),
            )
            .await?;
            self.answered.insert(id);
        }
        Ok(())
    }

    async fn finish(
        &mut self,
        outcome: Outcome,
        position: Option<Position>,
        delivery: Delivery,
    ) -> io::Result<()> {
        self.cancel_all().await?;
        self.deadline = None;
        self.notification = None;
        let Some(mut turn) = self.running.take() else {
            return Ok(());
        };
        // This actor also answers has_message. Look up the UUID before
        // waiting for the resident to acknowledge the exit event.
        if !turn.took_prompt && matches!(outcome, Outcome::AgentExited(_))
            && let Some(message) = turn.prompt.clone()
        {
            let receipt = SteerReceipt { thread: self.session.clone(), turn: String::new(), message, holder: None };
            match self.resolve(receipt).await {
                Ok(Some(true)) => turn.took_prompt = true,
                Ok(Some(false)) => turn.sink.refused(),
                _ => {}
            }
        }
        self.native_turn_ended(position.map(|position| position.sequence));
        self.last_rules = turn.sink.after_turn();
        let ended: Vec<_> = self
            .children
            .iter()
            .filter(|(_, child)| {
                child.parent_turn == turn.id
                    && (!child.background || !matches!(outcome, Outcome::Succeeded))
            })
            .map(|(call, _)| call.clone())
            .collect();
        for call in ended {
            self.end_child(&call, Outcome::Interrupted).await?;
        }
        let missed: Vec<_> = turn.steered.into_iter().map(|sent| sent.kuvo).collect();
        // Claude turned its sign-in away: the next message starts a Claude Code that reads the
        // sign-in as it is then.
        let turned_away = matches!(&outcome, Outcome::Failed(error) if error.kind == "signin");
        if turned_away {
            let program = self.program.clone();
            tokio::task::spawn_blocking(move || program.turn_away()).await?;
        }
        let plan_refused = matches!(&outcome, Outcome::Failed(error) if error.kind == kuvo_store::plan_refusal::KIND);
        let keep = missed.is_empty() && !turned_away && !plan_refused;
        // What changed in its instructions was said with its message: told, once it took it.
        if let Some(told) = &turn.told
            && (turn.took_prompt
                || !matches!(outcome, Outcome::Failed(_) | Outcome::AgentExited(_)))
        {
            self.state
                .insert("claudeTold".into(), Value::String(told.clone()));
            turn.sink.save_state(self.state.clone()).await?;
        }
        if let Some(id) = self.assumed_native.take() {
            self.pending_completions
                .retain(|pending| pending.message["task_id"] != id);
            self.tasks.mark_handling(&id);
        }
        let continue_pending =
            keep && !turn.stop.stopping() && !self.pending_completions.is_empty();
        if continue_pending {
            let pending_ids = self
                .pending_completions
                .iter()
                .filter_map(|pending| pending.message["task_id"].as_str().map(str::to_owned))
                .collect();
            self.tasks.finish_turn_completions(&pending_ids);
            self.schedule_pending(
                position
                    .map(|position| position.sequence)
                    .or_else(|| self.pipe.as_ref().map(|pipe| pipe.sequence)),
            );
        } else {
            self.pending_completions.clear();
            self.fallback_at = None;
            self.tasks.finish_turn_completions(&HashSet::new());
        }
        self.finish_routed_native(matches!(outcome, Outcome::Succeeded))
            .await;
        let _ = self.settle_routed().await?;
        turn.sink
            .event(envelope(
                position,
                delivery,
                TurnEvent::Finished(TurnResult {
                    outcome,
                    took_prompt: turn.took_prompt,
                    missed,
                }),
            ))
            .await?;
        self.note_children().await?;
        if let Some(pipe) = &mut self.pipe {
            let mut meta = turn_note(None)?;
            // With what it delivered goes how far that reaches, so a replay for other work
            // doesn't take this turn's frames for a new one.
            let through = position
                .map(|position| position.sequence)
                .filter(|_| pipe.task_checkpoint.is_some());
            meta.extend(pipe.task_meta(self.tasks.snapshot(), through));
            pipe.input.note(meta).await?;
        }
        if !keep && let Some(pipe) = self.pipe.take() {
            let _ = pipe.stop().await;
            self.tasks.gone();
            for (_, child) in self.children.drain() {
                child.handle.finish(Outcome::Interrupted).await?;
            }
        }
        self.retire_if_quiet().await;
        Ok(())
    }

    /// Stop an outdated Claude Code holder as soon as no turn or background task needs it, so its
    /// staged version lease drops right away.
    async fn retire_if_quiet(&mut self) {
        let outdated = self
            .pipe
            .as_ref()
            .is_some_and(|pipe| pipe.program != Some(self.program.updates()));
        if outdated
            && self.prepare.is_none()
            && self.running.is_none()
            && self.own.is_none()
            && self.recovery.is_none()
            && !self.keeps_working()
            && let Some(pipe) = self.pipe.take()
        {
            let _ = pipe.stop().await;
            self.tasks.gone();
        }
    }

    async fn ended(&mut self) -> io::Result<()> {
        let exited = match &self.pipe {
            Some(pipe) if pipe.exited => true,
            Some(pipe) => pipe.process.gone_after_loss().await,
            None => false,
        };
        // What it left running went with it, and any turn it began on its own.
        self.tasks.gone();
        self.own = None;
        self.pending_completions.clear();
        self.native_notifications.clear();
        self.assumed_native = None;
        self.child_tasks.clear();
        for (_, child) in self.children.drain() {
            child.handle.finish(Outcome::Interrupted).await?;
        }
        self.pending.clear();
        self.replay_caught_up().await?;
        let last = self.pipe.take().and_then(|pipe| pipe.said.last());
        let outcome = self
            .running
            .as_ref()
            .and_then(|turn| turn.stop.outcome())
            .unwrap_or_else(|| {
                if let Some(error) = self.running.as_ref()
                    .and_then(|turn| turn.projection.billing(None, last.as_deref().unwrap_or_default()))
                {
                    Outcome::Failed(error)
                } else if exited {
                    Outcome::AgentExited(last.map(|line| TurnError {
                        kind: "agent".into(),
                        message: format!("Claude Code stopped: {line}"),
                        status: None,
                        limit: None,
                    }))
                } else {
                    Outcome::Failed(TurnError {
                        kind: "agent-connection-lost".into(),
                        message: "Claude Code's connection was lost. Kuvo could not safely resume while the previous process may still be running.".into(),
                        status: None,
                        limit: None,
                    })
                }
            });
        if let Some(preparing) = self.prepare.take() {
            self.closing |= !preparing.open;
            let _ = preparing.reply.send(if preparing.open { Err(stopped()) } else { Ok(()) });
        }
        self.finish(outcome, None, Delivery::Live).await
    }

    async fn expired(&mut self) -> io::Result<()> {
        let ending = self.running.as_ref().and_then(|turn| turn.stop.outcome());
        if ending.is_some()
            && let Some(pipe) = self.pipe.take()
        {
            let _ = pipe.stop().await;
            self.tasks.gone();
            self.child_tasks.clear();
            for (_, child) in self.children.drain() {
                child.handle.finish(Outcome::Interrupted).await?;
            }
        }
        self.finish(ending.unwrap_or(Outcome::Succeeded), None, Delivery::Live)
            .await
    }
}

/// Claude Code keeps a conversation as `projects/<folder>/<id>.jsonl`; it finds one by its ID in
/// any project folder, and so does this.
fn transcript_has(config: &Path, native: &str, message: &str) -> io::Result<bool> {
    let projects = match fs::read_dir(config.join("projects")) {
        Ok(projects) => projects,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    for project in projects {
        let file = match fs::File::open(project?.path().join(format!("{native}.jsonl"))) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for line in BufReader::new(file).lines() {
            let line = line?;
            if !line.contains(message) {
                continue;
            }
            if let Ok(entry) = serde_json::from_str::<Value>(&line)
                && entry["type"] == "user"
                && entry["uuid"] == message
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// The SDK's `resume_session_at` is inclusive: select the native transcript message immediately
/// preceding the cut prompt (its parent), not the prompt itself. The prompt UUID is the one we
/// assigned when writing it. Missing, ambiguous or first-message cuts have no safe native point.
pub(super) fn rewind_at(
    config: &Path,
    session: &str,
    state: &VendorState,
    cut: &str,
) -> Option<String> {
    if state.get("claudeStarted") != Some(&Value::Bool(true)) {
        return None;
    }
    let native = state
        .get("claudeSession")?
        .as_str()
        .filter(|id| is_uuid(id))?;
    let prompt = prompt_id(session, cut.into());
    let mut found = None;
    for project in fs::read_dir(config.join("projects")).ok()? {
        let project = project.ok()?.path();
        if !project
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_dir())
        {
            continue;
        }
        let file = project.join(format!("{native}.jsonl"));
        let Ok(metadata) = file.symlink_metadata() else {
            continue;
        };
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            continue;
        }
        let mut preceding = HashSet::new();
        for line in BufReader::new(fs::File::open(file).ok()?).lines() {
            let row: Value = serde_json::from_str(&line.ok()?).ok()?;
            if row["isSidechain"] == true || row["parent_tool_use_id"].is_string() {
                continue;
            }
            let Some(id) = row["uuid"].as_str().filter(|id| is_uuid(id)) else {
                continue;
            };
            if id == prompt && row["type"] == "user" {
                let parent = row["parentUuid"].as_str()?;
                if found.is_some() || !preceding.contains(parent) {
                    return None;
                }
                found = Some(parent.to_owned());
            }
            if matches!(row["type"].as_str(), Some("user" | "assistant" | "system")) {
                preceding.insert(id.to_owned());
            }
        }
    }
    found
}

fn turn_note(note: Option<&TurnNote>) -> io::Result<Metadata> {
    let turns: BTreeMap<_, _> = note.map(|note| ("main", note)).into_iter().collect();
    Ok(Metadata::from_iter([(
        "turns".into(),
        serde_json::to_value(turns)?,
    )]))
}

/// Claude Code's own tools a bot isn't shown, as every tool's definition is sent with each step:
/// Kuvo has its own for the first two (`schedule_wake_up`, `list_agents`), and the others are for
/// a person at work in a session (`/code-review`, scripted runs of many agents).
const NOT_FOR_BOTS: &str = "ScheduleWakeup,ListAgents,Workflow,ReportFindings";

/// A test standing in for a Claude Code an earlier Kuvo started, whose asks went by Claude Code's
/// own IDs.
fn older_ask_names() -> bool {
    std::env::var_os("KUVO_TEST_PATH_ONLY").as_deref() == Some(std::ffi::OsStr::new("1"))
        && std::env::var_os("KUVO_TEST_CLAUDE_OLDER_ASKS").is_some()
}

#[allow(clippy::too_many_arguments)]
fn turn_launch(
    program: Program,
    session: String,
    directory: PathBuf,
    provider: String,
    native: String,
    resume: bool,
    resume_at: Option<String>,
    compact_at: Option<u64>,
    plan: bool,
    subagents: crate::custom_subagents::ClaudeSettings,
    skills: Skills,
    project: ClaudeStart,
    bot: bool,
) -> io::Result<(Start, crate::program_updates::store::Staged)> {
    let mut env = program.environment(true);
    // (No sandbox to wait for: it comes after 0.8. What's in `run/fence` is the TypeScript
    // beta's, left from its last run.)
    // (`prepare` gives the early version instead, where one's in use.)
    let executable = program
        .own_executable(&env)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Claude Code isn't installed."))?;
    let staged = crate::program_updates::store::prepare(
        program.home.root(),
        "claude",
        executable.path(),
        Some("@anthropic-ai/claude-code"),
    )?;
    let mut command = vec![staged.executable.clone()];
    command.extend(
        [
            "--output-format",
            "stream-json",
            "--verbose",
            "--input-format",
            "stream-json",
            "--include-partial-messages",
            "--permission-prompt-tool=stdio",
            // The mode it starts in; a later one is set over its pipe.
            if plan {
                "--permission-mode=plan"
            } else {
                "--permission-mode=default"
            },
            "--strict-mcp-config",
            if resume { "--resume" } else { "--session-id" },
            &native,
        ]
        .into_iter()
        .map(PathBuf::from),
    );
    if let Some(plugin) = &skills.plugin {
        command.extend(["--plugin-dir".into(), plugin.clone()]);
    }
    // A skill removed in Marketplace is gone for Claude Code too, also one it finds itself (its
    // built-in ones, ~/.claude/skills): its files stay where they are.
    // (One `--settings`: of several, Claude Code takes only the last.)
    let mut settings = project.settings;
    if let Some(Value::Object(hidden)) = hidden_skills(&skills.hidden) {
        for (name, value) in hidden {
            match (settings.get_mut(&name), value) {
                (Some(Value::Object(kept)), Value::Object(more)) => kept.extend(more),
                (_, value) => drop(settings.insert(name, value)),
            }
        }
    }
    if !settings.is_empty() {
        command.extend(["--settings".into(), Value::Object(settings).to_string().into()]);
    }
    if let Some(sources) = project.sources {
        command.push(format!("--setting-sources={sources}").into());
    }
    if let Some(folder) = &project.folder {
        command.extend(["--add-dir".into(), folder.clone()]);
    }
    if let Some(plugin) = &project.plugin {
        command.extend(["--plugin-dir".into(), plugin.clone()]);
    }
    if bot {
        command.push(format!("--disallowedTools={NOT_FOR_BOTS}").into());
    }
    // Claude Agent SDK's resume_session_at / fork_session options use these CLI flags.
    // Fork, so repeating an interrupted startup never mutates the original history.
    let forks = resume && resume_at.is_some();
    if resume && let Some(at) = resume_at {
        command.push(format!("--resume-session-at={at}").into());
        command.push("--fork-session".into());
    }
    env.retain(|name, _| {
        !name.eq_ignore_ascii_case("NODE_OPTIONS")
            && !name.eq_ignore_ascii_case("CLAUDE_CODE_SUBAGENT_MODEL")
            && !name.eq_ignore_ascii_case("CLAUDE_CODE_SUBAGENT_EFFORT")
    });
    if let Some(model) = &subagents.model {
        env.insert("CLAUDE_CODE_SUBAGENT_MODEL".into(), model.into());
    }
    if let Some(effort) = &subagents.effort {
        env.insert("CLAUDE_CODE_SUBAGENT_EFFORT".into(), effort.into());
    }
    // Of a failed command that printed more than its limit, Claude Code keeps only the beginning,
    // so its error is lost. The highest limit it takes keeps it: a failure is still cut to 10,000
    // characters, but from its beginning and its end. (A success stays as it was: `Printed`.)
    if !program.own_output_limit(&directory) {
        env.insert("BASH_MAX_OUTPUT_LENGTH".into(), "150000".into());
    }
    env.entry("CLAUDE_CODE_ENTRYPOINT".into())
        .or_insert_with(|| "sdk-ts".into());
    env.insert("CLAUDE_CODE_SDK_READS_SESSION_STATE".into(), "1".into());
    env.insert("OPENCODE_SESSION_ID".into(), session.clone().into());
    if project.folder.is_some() {
        env.insert("CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD".into(), "1".into());
    }
    // A bot has one memory, Kuvo's, whichever agent runs it: Claude Code's own (auto memory,
    // its MEMORY.md and memory folder for the workspace) is off for this run, and only for bots.
    if bot {
        env.insert("CLAUDE_CODE_DISABLE_AUTO_MEMORY".into(), "1".into());
    }
    let compact = compact_at.map(|tokens| tokens + 33_000);
    env.retain(|name, _| {
        !name.eq_ignore_ascii_case("CLAUDE_CODE_AUTO_COMPACT_WINDOW")
            && !name.eq_ignore_ascii_case("DISABLE_AUTO_COMPACT")
    });
    if let Some(window) = compact {
        env.insert(
            "CLAUDE_CODE_AUTO_COMPACT_WINDOW".into(),
            window.to_string().into(),
        );
    }
    env.insert(
        "DISABLE_AUTO_COMPACT".into(),
        if compact.is_some() { "0" } else { "1" }.into(),
    );
    let mut meta = json!({ "provider": provider, "session": session, "claudeAdapter":1, "claudeCompactAt":compact_at, "claudeBot": bot });
    // (Which temporary files are its own, `scratch`: a fork goes by an id of its own making.)
    if !forks {
        meta["claudeSession"] = json!(native);
    }
    if !older_ask_names() {
        meta["claudeAsksByHolder"] = json!(true);
    }
    if let Some(plugin) = &skills.plugin {
        meta["claudeSkills"] = json!(plugin);
    }
    let plugins: Vec<_> = skills.plugin.iter().chain(&project.plugin).collect();
    if !plugins.is_empty() {
        meta["kuvoSkillSets"] = json!(plugins);
    }
    if let Some(key) = project.key {
        meta["claudeProject"] = json!(key);
    }
    if !skills.hidden.is_empty() {
        meta["claudeHiddenSkills"] = json!(skills.hidden);
    }
    if subagents != Default::default() {
        meta["claudeSubagents"] = serde_json::to_value(&subagents)?;
        if !subagents.rules.is_empty() {
            meta["claudeRoleRules"] = json!(subagents.rules);
        }
    }
    Ok((
        Start {
            command,
            cwd: Some(directory),
            env,
            kind: HoldKind::ControlJson,
            meta: meta.as_object().expect("metadata object").clone(),
            portable_requests: None,
            limits: Limits::default(),
        },
        staged,
    ))
}

/// The servers Claude Code is told (`mcp_set_servers`): Kuvo's tools, and the computer's
/// MCP servers through the relay; and what tells one set of them from another.
async fn tool_servers(
    relay: &ToolRelay,
    session: &str,
    holder: Holder,
    directory: &Path,
) -> io::Result<(Value, String)> {
    let millis = |timeout: Duration| u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
    let wiring = Wiring { servers: true, brief: false };
    let wired = relay.wire(session, holder, directory, wiring).await?;
    let key = wired.key();
    let mut servers = serde_json::Map::new();
    if let Some(AgentTools { command, args, env, timeout, .. }) = wired.tools {
        let env: BTreeMap<String, String> = env_text(env).into_iter().collect();
        servers.insert(crate::tool_relay::TOOL_SERVER_NAME.into(),
            json!({ "type":"stdio", "command":command, "args":args_text(&args), "env":env, "timeout":millis(timeout) }));
    }
    for crate::tool_relay::RelayedServer { name, program } in wired.servers {
        servers.insert(name, json!({
            "type":"stdio", "command":program.command, "args":program.args, "env":program.env,
            "timeout":millis(program.timeout),
        }));
    }
    Ok((Value::Object(servers), key))
}

/// The skills a Claude Code process is started with: Kuvo's, as a plugin, and those removed in
/// Marketplace, by name, that it's told to leave out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Skills {
    plugin: Option<PathBuf>,
    hidden: Vec<String>,
}

/// Claude Code's own setting for skills it leaves out (`skillOverrides`), for `--settings`: each
/// name as it finds it and as Anthropic's skills plugin names it. None for none.
fn hidden_skills(names: &[String]) -> Option<Value> {
    if names.is_empty() {
        return None;
    }
    let overrides: serde_json::Map<String, Value> = names
        .iter()
        .flat_map(|name| [name.clone(), format!("anthropic-skills:{name}")])
        .map(|name| (name, json!("off")))
        .collect();
    Some(json!({ "skillOverrides": overrides }))
}

/// What Claude Code is told once a command succeeded: nothing where the person set a limit.
fn as_before(program: &Program, session: &str, directory: &Path, printed: super::permissions::Printed) -> Value {
    if program.own_output_limit(directory) {
        return json!({});
    }
    printed.answer(program.home.root(), session)
}

fn initialize(instructions: &str, subagents: &crate::custom_subagents::ClaudeSettings) -> Value {
    let mut request = json!({
        "subtype":"initialize",
        "appendSystemPrompt":instructions,
        "hooks": {
            "PreToolUse":[{"hookCallbackIds":["kuvo-pre-tool-use"]}],
            "PostToolUse":[{"matcher":"Bash|PowerShell", "hookCallbackIds":[super::permissions::PRINTED]}],
        },
    });
    if !subagents.agents.is_empty() {
        request["agents"] = json!(subagents.agents);
    }
    request
}

async fn reinitialize(pipe: &mut Pipe, instructions: &str) -> io::Result<()> {
    pipe.reconnect = Some(
        pipe.send(initialize(instructions, &pipe.subagents))
            .await
            .map_err(|error| pipe.classify_loss(error))?,
    );
    Ok(())
}

async fn configure(actor: &mut Actor, model: &ModelRef, plan: bool) -> io::Result<()> {
    let selected = if model.id == "default" {
        json!({ "subtype":"set_model" })
    } else {
        json!({ "subtype":"set_model", "model":model.id })
    };
    for request in [
        selected,
        json!({ "subtype":"set_permission_mode", "mode":if plan { "plan" } else { "default" } }),
    ] {
        if matches!(actor.control(request).await?, wire::ReplyBody::Error) {
            return Err(io::Error::other(
                "Claude Code refused its model or permission mode.",
            ));
        }
    }
    let _ = actor
        .control(
            json!({ "subtype":"apply_flag_settings", "settings":{"effortLevel":model.variant} }),
        )
        .await?;
    Ok(())
}

fn envelope(position: Option<Position>, delivery: Delivery, event: TurnEvent) -> EventEnvelope {
    EventEnvelope {
        position,
        delivery,
        event,
    }
}

async fn start_cancelled(cancel: &CancellationToken, stop: &mut watch::Receiver<()>) {
    tokio::select! {
        () = cancel.cancelled() => {},
        _ = stop.changed() => {},
    }
}

fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "Claude Code has stopped.")
}

pub(crate) fn is_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(byte, value)| {
            if matches!(byte, 8 | 13 | 18 | 23) {
                value == b'-'
            } else {
                value.is_ascii_hexdigit()
            }
        })
}

fn unique_id() -> io::Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(uuid(bytes, 4))
}

fn uuid(mut bytes: [u8; 16], version: u8) -> String {
    bytes[6] = (bytes[6] & 15) | (version << 4);
    bytes[8] = (bytes[8] & 63) | 128;
    let hex = hex::encode(bytes);
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

fn prompt_id(session: &str, id: String) -> String {
    if is_uuid(&id) {
        return id;
    }
    let mut digest = Sha256::new();
    digest.update(b"kuvo-claude-prompt-v1\0");
    digest.update(session.as_bytes());
    digest.update(b"\0");
    digest.update(id.as_bytes());
    let hash = digest.finalize();
    uuid(hash[..16].try_into().expect("16 hash bytes"), 8)
}

async fn message(session: &str, mut prompt: Prompt, next: bool) -> io::Result<Value> {
    let id = prompt_id(session, std::mem::take(&mut prompt.id));
    // Words of the user's that start with "/" are delivered as written (`client_composed`): Claude
    // Code runs no command of its own (its /compact, a skill's) on them.
    let typed_slash = prompt.text.trim_start().starts_with('/');
    let content = tokio::task::spawn_blocking(move || prompt_content(prompt)).await?;
    let mut frame = user_frame(id, content, next);
    if typed_slash {
        frame["client_composed"] = true.into();
    }
    Ok(frame)
}

fn prompt_content(prompt: Prompt) -> Vec<Value> {
    let mut content = Vec::new();
    let mut text = prompt.text;
    let mut paths = Vec::new();
    for file in prompt.files {
        let image = matches!(
            file.mime.as_str(),
            "image/png" | "image/jpeg" | "image/gif" | "image/webp"
        );
        let data = if image {
            file.data
                .or_else(|| file.path.as_deref().and_then(image_bytes))
        } else {
            None
        };
        if let Some(data) = data.filter(|data| !data.is_empty()) {
            content.push(json!({ "type":"image", "source":{ "type":"base64", "media_type":file.mime, "data":data } }));
        } else if let Some(path) = file.path.as_deref().and_then(Path::to_str) {
            paths.push(format!("- {path}"));
        }
    }
    if !paths.is_empty() {
        text.push_str("\n\nAttached files:\n");
        text.push_str(&paths.join("\n"));
    }
    content.push(json!({ "type":"text", "text":text }));
    content
}

fn image_bytes(path: &Path) -> Option<String> {
    const LIMIT: u64 = 24_000_000;
    let stat = fs::metadata(path).ok()?;
    if !stat.is_file() || stat.len() > LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= LIMIT).then(|| base64::engine::general_purpose::STANDARD.encode(bytes))
}

/// A frame of its main conversation that begins a turn of its own, with no turn here. Not the
/// session's state: Claude Code says it's `requires_action` and `running` again around a background
/// subagent's permission request too, after its turn's result, with no turn begun.
fn begins_own_turn(message: &Value) -> bool {
    main_turn_frame(message)
        && message["type"] != "result"
        && message["subtype"] != "session_state_changed"
}

fn main_turn_frame(message: &Value) -> bool {
    if message["parent_tool_use_id"].is_string() {
        return false;
    }
    matches!(
        message["type"].as_str(),
        Some("assistant" | "stream_event" | "result")
    ) || message["type"] == "system"
        && (message["subtype"] == "session_state_changed"
            && matches!(
                message["state"].as_str(),
                Some("running" | "requires_action")
            )
            || message["subtype"] == "turn_starting" && message["mode"] == "task-notification")
        || native_notification_for(message, "")
}

/// Claude Code beginning a request of the model in its main conversation (`status: requesting`).
fn asks_the_model(message: &Value) -> bool {
    !message["parent_tool_use_id"].is_string()
        && message["type"] == "system"
        && message["subtype"] == "status"
        && message["status"] == "requesting"
}

fn native_notification_for(message: &Value, id: &str) -> bool {
    if message["parent_tool_use_id"].is_string() {
        return false;
    }
    if message["subtype"] == "turn_starting" && message["mode"] == "task-notification" {
        return id.is_empty() || message["task_id"] == id;
    }
    native_notification_ids(message)
        .iter()
        .any(|native| id.is_empty() || native == id)
}

fn native_notification_ids(message: &Value) -> Vec<String> {
    if message["parent_tool_use_id"].is_string() {
        return Vec::new();
    }
    if message["subtype"] == "turn_starting" && message["mode"] == "task-notification" {
        return message["task_id"]
            .as_str()
            .into_iter()
            .map(str::to_owned)
            .collect();
    }
    if message["type"] != "user" {
        return Vec::new();
    }
    let content = &message["message"]["content"];
    let mut ids = Vec::new();
    let mut note = |text: &str| {
        for block in text.split("<task-notification>").skip(1) {
            let Some((block, _)) = block.split_once("</task-notification>") else {
                continue;
            };
            if let Some((_, rest)) = block.split_once("<task-id>")
                && let Some((id, _)) = rest.split_once("</task-id>")
            {
                ids.push(id.trim().to_owned());
            }
        }
    };
    if let Some(text) = content.as_str() {
        note(text);
    } else if let Some(parts) = content.as_array() {
        for part in parts.iter().filter(|part| part["type"] == "text") {
            if let Some(text) = part["text"].as_str() {
                note(text);
            }
        }
    }
    ids
}

fn notification_ids(tasks: &[Value]) -> Vec<String> {
    tasks
        .iter()
        .filter_map(|message| message["task_id"].as_str().map(str::to_owned))
        .collect()
}

fn remember_notification(tasks: &mut Vec<Value>, message: &Value) {
    if let Some(earlier) = tasks
        .iter_mut()
        .find(|task| task["task_id"] == message["task_id"])
    {
        // A real task_notification replaces the provisional facts from its live list.
        *earlier = message.clone();
    } else {
        tasks.push(message.clone());
    }
}

fn completion_input(completion: &tasks::Completion, holder: &str, tasks: &tasks::Tasks) -> crate::inbox::Input {
    let due = match tasks::completion_outcome(&completion.message) {
        CompletionOutcome::Success => kuvo_store::message_origin::routine_at(),
        _ => kuvo_store::now_ms_u64(),
    };
    let mut input = crate::inbox::Input::new(
        completion.receipt_id(holder),
        notification_text(std::slice::from_ref(&completion.message)),
        Vec::new(),
        crate::inbox::Delivery::Steer,
    );
    input.metadata = Some(serde_json::Map::from_iter([(
        "kuvo".into(),
        json!({
            "routineAt": due,
            "nativeCompletion": true,
            "note": { "from": "Kuvo", "line": completion.text },
        }),
    )]));
    if tasks.service(completion.task_id()) && let Some(metadata) = &mut input.metadata {
        metadata.get_mut("kuvo").expect("completion metadata")["serviceResult"] = json!(true);
    }
    input
}

fn notification_text(tasks: &[Value]) -> String {
    // Keep the actual task notification (including its summary and output file) rather than
    // asking the model to guess which background task ended. Treat it as data from Claude Code.
    format!(
        "Claude Code reported these background task notifications:\n{}\nContinue from these results if they have not already been handled.",
        serde_json::to_string(tasks).unwrap_or_default()
    )
}

fn user_frame(id: String, content: Vec<Value>, next: bool) -> Value {
    let mut message = json!({
        "type":"user", "uuid":id, "parent_tool_use_id":null, "message":{"role":"user", "content":content},
    });
    if next {
        message["priority"] = "next".into();
    }
    message
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct KnownChild {
    #[serde(rename = "sessionID")]
    session_id: String,
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    #[serde(rename = "agentID", default, skip_serializing_if = "Option::is_none")]
    agent_id: Option<String>,
}
fn mark_child_background(
    children: &mut HashMap<String, ChildLane>,
    tasks: &mut HashMap<String, (String, bool)>,
    id: &str,
) {
    for (call, background) in tasks.values_mut() {
        if call == id {
            *background = true;
        }
    }
    if let Some(child) = children.get_mut(id) {
        child.background = true;
        child.handle.in_background(true);
    }
}
fn task_for(call: &str, input: &Value, model: ModelRef, background: bool) -> crate::subagent::Task {
    let messages = match input["agent"].as_str() {
        Some("Explore" | "Plan") => crate::subagent::Messages::unavailable(),
        _ => crate::subagent::Messages::Parent,
    };
    crate::subagent::Task {
        native_id: None,
        requested_model: None,
        call: call.into(),
        title: input["description"]
            .as_str()
            .unwrap_or("A subagent's task")
            .into(),
        prompt: input["prompt"].as_str().map(str::to_owned),
        agent: input["agent"].as_str().map(str::to_owned),
        model,
        background,
        messages,
    }
}
fn known_child(state: &VendorState, call: &str) -> Option<KnownChild> {
    serde_json::from_value(state.get("claudeSubagents")?.get(call)?.clone()).ok()
}
fn remember_child(state: &mut VendorState, call: &str, known: KnownChild) -> io::Result<bool> {
    let map = state.entry("claudeSubagents").or_insert_with(|| json!({}));
    if !map.is_object() {
        *map = json!({});
    }
    let map = map.as_object_mut().expect("known child map");
    let value = serde_json::to_value(known)?;
    if map.get(call) == Some(&value) {
        return Ok(false);
    }
    if !map.contains_key(call) && map.len() >= 100 {
        if let Some(old) = map.keys().next().cloned() {
            map.shift_remove(&old);
        }
    }
    map.insert(call.into(), value);
    Ok(true)
}
fn child_by_session(
    state: &VendorState,
    tasks: &HashMap<String, (String, bool)>,
    session: &str,
) -> Option<(KnownChild, String)> {
    let (call, known) = state
        .get("claudeSubagents")?
        .as_object()?
        .iter()
        .filter_map(|(call, value)| {
            Some((
                call,
                serde_json::from_value::<KnownChild>(value.clone()).ok()?,
            ))
        })
        .find(|(_, known)| known.session_id == session)?;
    let native = known.agent_id.clone().or_else(|| {
        tasks
            .iter()
            .find(|(_, (from, _))| from == call)
            .map(|(native, _)| native.clone())
    })?;
    Some((known, native))
}
fn relay_note(
    state: &VendorState,
    tasks: &HashMap<String, (String, bool)>,
    session: &str,
    text: &str,
    running: bool,
) -> Option<String> {
    let (known, native) = child_by_session(state, tasks, session)?;
    let title = serde_json::to_string(&known.title).ok()?;
    let words = regex::RegexBuilder::new("</message>")
        .case_insensitive(true)
        .build()
        .ok()?
        .replace_all(text, "&lt;/message&gt;");
    let then = if running {
        "then carry on with what you were doing"
    } else {
        "then end your turn without saying anything more"
    };
    Some(format!(
        "The user wrote a message for your subagent {title} (agent {native}). Pass it on to that agent with the SendMessage tool (to: \"{native}\"), exactly as it is, without words of your own, {then}. It is addressed to the subagent, not to you: don't act on it yourself.\n\n<message>\n{words}\n</message>"
    ))
}

#[cfg(all(test, unix))]
mod reconnect_tests;
