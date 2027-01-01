//! Per-session Cursor actor owning its held Bun worker process and active turn.

use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use base64::Engine as _;
use kuvo_protocol::approval::Asks;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::{
    hold::{Controller, HoldKind, Limits, Metadata, RequestId, Start, TurnNote},
    project_starts::cursor_start,
    rpc::{Failure, Framing, Incoming, Options as RpcOptions, Rpc, RpcError},
    runtime::AdapterCall,
    session::{
        ActiveTurn, Delivery, EventEnvelope, Leave, MessageRead, ModelRef, Outcome, PermissionMode, Position, Prompt,
        SessionContext, Steer, Thread, ToolState, TurnError, TurnEvent, TurnInput, TurnKind,
        TurnResult, TurnSink, VendorState,
    },
    tool_relay::{AgentTools, HeldTools, Holder, RelayedServer, TOOL_SERVER_NAME, ToolRelay, Wiring, args_text, env_text},
};

use super::{
    Shared,
    folders::Folder,
    projection::Projection,
    worker::{self, CURSOR_SDK, SidecarError},
};

/// What Grok Build asks before it does it: nothing. Its sandbox lets a tool run or declines it.
pub(crate) const ASKS_KUVO: Asks = Asks::NOTHING;

const RPC_TIMEOUT: Duration = Duration::from_secs(60);

/// How soon the programs it starts have reached the relay, where they may.
const REACHES: Duration = Duration::from_secs(10);

const WIRING: Wiring = Wiring { servers: true, brief: false };

/// The servers Cursor's agent is given (Kuvo's tools and the computer's servers, each a program it
/// starts), and what tells one set of them from another.
async fn mcp_servers(
    relay: &ToolRelay,
    session: &str,
    holder: Holder,
    directory: &Path,
) -> io::Result<(Map<String, Value>, String)> {
    let wired = relay.wire(session, holder, directory, WIRING).await?;
    let key = wired.key();
    let mut mcp = Map::new();
    for RelayedServer { name, program } in wired.servers {
        mcp.insert(name, json!({ "command": program.command, "args": program.args, "env": program.env }));
    }
    if let Some(AgentTools { command, args, env, .. }) = wired.tools {
        let env: Map<String, Value> = env_text(env).into_iter().map(|(name, value)| (name, json!(value))).collect();
        mcp.insert(TOOL_SERVER_NAME.into(), json!({ "command": command, "args": args_text(&args), "env": env }));
    }
    let hash = hex::encode(Sha256::digest(serde_json::to_vec(&(key, "program", mcp.keys().collect::<Vec<_>>())).unwrap_or_default()));
    Ok((mcp, hash))
}

pub struct Recovery {
    tools: Option<HeldTools>,
    controller: Controller,
    note: Option<TurnNote>,
    meta: Metadata,
    outdated: bool,
}

impl Recovery {
    pub fn new(
        controller: Controller,
        note: Option<TurnNote>,
        meta: Metadata,
        outdated: bool,
        tools: Option<HeldTools>,
    ) -> Self {
        Self {
            tools,
            controller,
            note,
            meta,
            outdated,
        }
    }
    pub fn holds(&self, turn: &TurnNote) -> bool {
        self.note
            .as_ref()
            .is_some_and(|n| n.session == turn.session && n.turn == turn.turn)
    }
    pub async fn stop(mut self) -> io::Result<()> {
        if let Some(tools) = self.tools {
            tools.stop();
        }
        let _ = self.controller.input.signal("SIGTERM").await;
        let _ = self.controller.input.bye().await;
        Ok(())
    }
}

enum Command {
    Start(
        TurnInput,
        Arc<dyn TurnSink>,
        oneshot::Sender<io::Result<Arc<dyn ActiveTurn>>>,
    ),
    /// The first says the SDK was given it, the second what became of it.
    Steer(u64, Prompt, oneshot::Sender<()>, oneshot::Sender<io::Result<Steer>>),
    /// The turn with this run has the message with this ID.
    Took(u64, String),
    Interrupt(u64, oneshot::Sender<io::Result<()>>),
    Prepare(oneshot::Sender<io::Result<()>>),
    LetGo(TurnNote, oneshot::Sender<io::Result<()>>),
    Stop(oneshot::Sender<io::Result<()>>),
}

pub struct Conversation {
    commands: mpsc::Sender<Command>,
}

impl Conversation {
    pub fn spawn(shared: Arc<Shared>, context: SessionContext, recovery: Option<Recovery>) -> Self {
        let (commands, rx) = mpsc::channel(32);
        let holder_id = recovery.as_ref().and_then(|old| old.tools.as_ref())
            .map_or_else(|| shared.relay.as_ref().map_or(0, ToolRelay::allocate_holder), |tools| tools.holder);
        tokio::spawn(Actor::new(shared, context, holder_id, commands.clone(), recovery).run(rx));
        Self { commands }
    }
    pub async fn prepare(&self) -> io::Result<()> {
        self.ask(Command::Prepare).await
    }
    pub async fn let_go(&self, note: TurnNote) -> io::Result<()> {
        self.ask(|r| Command::LetGo(note, r)).await
    }
    pub async fn stop(&self) -> io::Result<()> {
        self.ask(Command::Stop).await
    }
    async fn ask<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<io::Result<T>>) -> Command,
    ) -> io::Result<T> {
        let (tx, rx) = oneshot::channel();
        let closed = || io::Error::new(io::ErrorKind::BrokenPipe, "Grok Build conversation closed.");
        self.commands.send(make(tx)).await.map_err(|_| closed())?;
        rx.await.map_err(|_| closed())?
    }
}

impl Thread for Conversation {
    fn takes_steers(&self) -> bool {
        true
    }
    fn start(
        &self,
        input: TurnInput,
        sink: Arc<dyn TurnSink>,
    ) -> AdapterCall<'_, Arc<dyn ActiveTurn>> {
        Box::pin(self.ask(|r| Command::Start(input, sink, r)))
    }
}

struct TurnHandle {
    run: u64,
    commands: mpsc::Sender<Command>,
}

impl ActiveTurn for TurnHandle {
    fn steer(&self, prompt: Prompt) -> AdapterCall<'_, Steer> {
        self.steer_handing(prompt, oneshot::channel().0)
    }

    fn steer_handing(&self, prompt: Prompt, handed: oneshot::Sender<()>) -> AdapterCall<'_, Steer> {
        let (run, commands) = (self.run, self.commands.clone());
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            if commands.send(Command::Steer(run, prompt, handed, tx)).await.is_err() {
                return Ok(Steer::Declined);
            }
            rx.await.unwrap_or(Ok(Steer::Declined))
        })
    }

    fn interrupt(&self) -> AdapterCall<'_, ()> {
        let (run, commands) = (self.run, self.commands.clone());
        Box::pin(async move {
            let (tx, rx) = oneshot::channel();
            if commands.send(Command::Interrupt(run, tx)).await.is_ok() {
                let _ = rx.await;
            }
            Ok(())
        })
    }

    // (It doesn't say what it left running, nor what ending its run does to that.)
    fn leave(&self) -> AdapterCall<'_, Leave> {
        Box::pin(async { Ok(Leave::Never) })
    }
}

struct Worker {
    rpc: Rpc,
    incoming: mpsc::Receiver<Incoming>,
    next_run: u64,
    agent_id: Option<String>,
    approving: Option<bool>,
    tools_hash: Option<String>,
    /// What it reaches through the relay: when its first message was sent, with which its programs
    /// start, and how often its conversation had asked for something there before it. None once it's
    /// known whether it does.
    asked_before: Option<(Option<Instant>, u64)>,
    credential: Option<String>,
    outdated: bool,
    replay_through: u64,
    recovered_note: Option<TurnNote>,
    buffered: Vec<Incoming>,
}

struct LiveTurn {
    run: u64,
    request_id: Option<u64>,
    model: ModelRef,
    sink: Arc<dyn TurnSink>,
    projection: Projection,
    children: HashMap<String, CursorChild>,
    aborted: Arc<AtomicBool>,
    /// Kuvo is ending the run because it kept repeating a finished answer.
    repeating: bool,
    pending_instructions: Option<String>,
    from_seq: u64,
}

struct CursorChild {
    handle: crate::subagent::ChildTurn,
    projection: Projection,
}
impl LiveTurn {
    async fn child(&mut self, call: &str, tool: &Value) {
        if self.children.contains_key(call) {
            return;
        }
        let args = &tool["args"];
        let model = self.model.clone();
        match self
            .sink
            .subagent(crate::subagent::Task {
                native_id: None,
                requested_model: args["model"].as_str().map(str::to_owned),
                call: call.into(),
                title: args["description"]
                    .as_str()
                    .unwrap_or("A subagent's task")
                    .into(),
                prompt: args["prompt"].as_str().map(str::to_owned),
                agent: args["subagentType"]["kind"].as_str().map(str::to_owned),
                messages: crate::subagent::Messages::unavailable(),
                model,
                background: false,
            })
            .await
        {
            Ok(handle) => {
                self.children.insert(
                    call.into(),
                    CursorChild {
                        handle,
                        projection: Projection::default(),
                    },
                );
            }
            Err(error) => eprintln!("Kuvo could not record Grok Build's subagent: {error}"),
        }
    }
    async fn update(&mut self, update: &Value) -> Vec<TurnEvent> {
        let call = update["callId"].as_str();
        if update["type"] == "tool-call-delta"
            && let Some(call) = call
            && update["taskUpdate"].is_object()
        {
            self.child(call, &update["toolCall"]).await;
            if let Some(child) = self.children.get_mut(call) {
                for event in child.projection.update(&update["taskUpdate"]) {
                    if let Err(error) = child.handle.event(event).await {
                        eprintln!("Kuvo could not record Grok Build's subagent step: {error}");
                        break;
                    }
                }
            }
            return vec![];
        }
        if update["toolCall"]["type"] == "task"
            && let Some(call) = call
        {
            self.child(call, &update["toolCall"]).await;
        }
        let mut events = self.projection.update(update);
        for event in &mut events {
            if let TurnEvent::Tool {
                id,
                name,
                state,
                metadata,
            } = event
                && name == "subagent"
                && let Some(child) = self.children.get(id)
            {
                metadata.insert("sessionID".into(), json!(child.handle.id()));
                let outcome = match state {
                    ToolState::Completed { .. } => Some(Outcome::Succeeded),
                    ToolState::Failed { error, .. } => Some(Outcome::Failed(error.clone())),
                    _ => None,
                };
                if let Some(outcome) = outcome
                    && let Some(child) = self.children.remove(id)
                {
                    if let Err(error) = child.handle.finish(outcome).await {
                        eprintln!("Kuvo could not end Grok Build's subagent: {error}");
                    }
                }
            }
        }
        events
    }
    async fn finish_children(&mut self) {
        for (_, child) in self.children.drain() {
            if let Err(error) = child.handle.finish(Outcome::Interrupted).await {
                eprintln!("Kuvo could not end Grok Build's subagent: {error}");
            }
        }
    }
}

struct Actor {
    shared: Arc<Shared>,
    session_id: String,
    directory: PathBuf,
    state: VendorState,
    holder_id: Holder,
    commands: mpsc::Sender<Command>,
    worker: Option<Worker>,
    live: Option<LiveTurn>,
    handed_over: Vec<Arc<dyn TurnSink>>,
}

impl Actor {
    fn new(
        shared: Arc<Shared>,
        context: SessionContext,
        holder_id: Holder,
        commands: mpsc::Sender<Command>,
        recovery: Option<Recovery>,
    ) -> Self {
        Self {
            shared,
            session_id: context.session_id,
            directory: context.directory,
            state: context.state,
            holder_id,
            commands,
            worker: recovery.map(Self::adopt_worker),
            live: None,
            handed_over: Vec::new(),
        }
    }

    fn adopt_worker(r: Recovery) -> Worker {
        let first_id = r
            .controller
            .welcome
            .generation
            .saturating_mul(1_000_000)
            .saturating_add(1);
        let replay_through = r.controller.welcome.seq;
        let (rpc, incoming) = Rpc::over(
            r.controller,
            RpcOptions {
                framing: Framing::Bare,
                first_id,
                filter: None,
            },
        );
        let s = r.meta.get("started");
        Worker {
            rpc,
            incoming,
            next_run: first_id,
            agent_id: r
                .meta
                .get("agent")
                .and_then(Value::as_str)
                .map(str::to_owned),
            approving: s.and_then(|v| v["approving"].as_bool()),
            tools_hash: s.and_then(|v| v["tools"].as_str()).map(str::to_owned),
            asked_before: None,
            credential: s.and_then(|v| v["credential"].as_str()).map(str::to_owned),
            outdated: r.outdated,
            replay_through,
            recovered_note: r.note,
            buffered: Vec::new(),
        }
    }

    async fn run(mut self, mut commands: mpsc::Receiver<Command>) {
        loop {
            tokio::select! {
                cmd = commands.recv() => {
                    let Some(cmd) = cmd else { break };
                    match cmd {
                        Command::Start(i, s, r) => { let _ = r.send(self.start_turn(i, s).await); }
                        Command::Steer(run, prompt, handed, r) => { self.steer(run, prompt, handed, r); }
                        Command::Took(run, message) => { self.took(run, message).await; }
                        Command::Interrupt(run, r) => { let _ = r.send(self.interrupt(run).await); }
                        Command::Prepare(r) => { let _ = r.send(self.prepare_replacement().await); }
                        Command::LetGo(n, r) => { let _ = r.send(self.let_go(n).await); }
                        Command::Stop(r) => {
                            self.stop_worker().await;
                            if let Some(mut live) = self.live.take()
                                && !self.handed_over.iter().any(|sink| Arc::ptr_eq(sink, &live.sink))
                            {
                                // An explicit account shutdown isn't a lost process. End the turn
                                // here instead of dropping its live sink and triggering recovery.
                                let (events, _) = live.projection.finish_error(
                                    &Value::Null, true, false, &live.model.id, now_ms(),
                                );
                                live.finish_children().await;
                                emit_batch(&live.sink, events, None, Delivery::Live).await;
                            }
                            if let Some(relay) = &self.shared.relay { relay.drop_relayed(&self.session_id, self.holder_id); }
                            let _ = r.send(Ok(()));
                            break;
                        }
                    }
                }
                msg = async { match self.worker.as_mut() { Some(w) => w.incoming.recv().await, None => std::future::pending().await } } => {
                    match msg { Some(f) => self.on_incoming(f).await, None => self.on_worker_gone(true).await }
                }
            }
        }
    }

    async fn start_turn(
        &mut self,
        input: TurnInput,
        sink: Arc<dyn TurnSink>,
    ) -> io::Result<Arc<dyn ActiveTurn>> {
        let TurnInput {
            id,
            kind,
            model,
            instructions,
            permissions,
            start_cancel,
            ..
        } = input;
        match kind {
            TurnKind::Recover { note } => self.recover_turn(note, model, sink).await,
            TurnKind::Compact { .. } => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Grok Build can't summarize on request: it does so by itself when the conversation fills up.",
            )),
            TurnKind::AgentStarted => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Grok Build doesn't start turns on its own.",
            )),
            TurnKind::Prompt(prompt) => {
                self.prompt_turn(id, prompt, model, instructions, permissions, start_cancel, sink)
                    .await
            }
        }
    }

    async fn recover_turn(
        &mut self,
        note: TurnNote,
        model: ModelRef,
        sink: Arc<dyn TurnSink>,
    ) -> io::Result<Arc<dyn ActiveTurn>> {
        let w = self.worker.as_mut().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "No recovered Grok Build holder.")
        })?;
        let run = note
            .state
            .as_ref()
            .and_then(|state| state["cursorRun"].as_u64())
            .or_else(|| note.turn.as_deref().and_then(|s| s.parse::<u64>().ok()))
            .ok_or_else(|| io::Error::other("Recovered Grok Build turn has no run ID."))?;
        let request_id = match note.request {
            Some(RequestId::Number(n)) => u64::try_from(n).ok(),
            _ => None,
        };
        w.recovered_note = None;
        let buffered = std::mem::take(&mut w.buffered);
        let projection = Projection::default();
        let started = projection.started();
        self.live = Some(LiveTurn {
            run,
            request_id,
            model,
            sink: sink.clone(),
            projection,
            children: HashMap::new(),
            aborted: Arc::new(AtomicBool::new(false)),
            repeating: false,
            pending_instructions: None,
            from_seq: note.from,
        });
        emit_batch(&sink, started, None, Delivery::Replay).await;
        for frame in buffered {
            self.on_incoming(frame).await;
        }
        Ok(Arc::new(TurnHandle {
            run,
            commands: self.commands.clone(),
        }))
    }

    #[allow(clippy::too_many_arguments)]
    async fn prompt_turn(
        &mut self,
        id: String,
        mut prompt: Prompt,
        model: ModelRef,
        instructions: String,
        permissions: PermissionMode,
        cancel: CancellationToken,
        sink: Arc<dyn TurnSink>,
    ) -> io::Result<Arc<dyn ActiveTurn>> {
        let Some((api_key, credential)) = self.shared.api_key() else {
            let err = TurnError {
                kind: "signin".into(),
                message: "Sign in to Grok Build in Settings › Accounts.".into(),
                status: Some(401),
                limit: None,
            };
            emit_batch(
                &sink,
                vec![TurnEvent::Finished(TurnResult {
                    outcome: Outcome::Failed(err),
                    took_prompt: false,
                    missed: Vec::new(),
                })],
                None,
                Delivery::Live,
            )
            .await;
            return Ok(Arc::new(TurnHandle {
                run: 0,
                commands: self.commands.clone(),
            }));
        };
        let stopped = || io::Error::new(io::ErrorKind::Interrupted, "Stopped.");
        if cancel.is_cancelled() {
            return Err(stopped());
        }
        let (resolved_bun, runtime_dir) = tokio::select! { res = self.shared.ensure_runtime() => res?, _ = cancel.cancelled() => return Err(stopped()) };

        let approving = permissions == PermissionMode::ApproveAll;
        let (mut mcp, mut tools_hash) = self.build_mcp_servers().await?;
        let mut agents = sink.custom_subagents().await?.cursor();
        let own: HashSet<String> = agents.keys().cloned().collect();
        let skills = crate::skills::for_turn(&self.shared.home, &self.directory, sink.as_ref())
            .await?
            .plugin(&self.shared.home)
            .await?;
        // What the project would start by itself waits for the person's yes, asked about anew each turn.
        let project = cursor_start::at_turn(&self.shared.home, &self.directory, &self.session_id, skills.clone(), mcp.clone()).await?;
        if !project.servers.is_empty() {
            tools_hash = hex::encode(Sha256::digest(serde_json::to_vec(&(&tools_hash, &project.servers))?));
            mcp.extend(project.servers);
        }
        for (name, agent) in project.agents {
            agents.entry(name).or_insert(agent);
        }
        let instructions = [instructions, project.instructions].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n");
        if !agents.is_empty() {
            tools_hash = hex::encode(Sha256::digest(serde_json::to_vec(&(&tools_hash, &agents))?));
        }
        if let Some(skills) = &skills {
            tools_hash = hex::encode(Sha256::digest(serde_json::to_vec(&(&tools_hash, &skills))?));
        }
        if project.held {
            tools_hash = hex::encode(Sha256::digest(format!("{tools_hash} without the project's files")));
        }
        let restart = self.worker.as_ref().is_none_or(|w| {
            w.rpc.is_closed()
                || w.outdated
                || w.approving != Some(approving)
                || w.tools_hash.as_deref() != Some(tools_hash.as_str())
                || w.credential.as_deref() != Some(credential.as_str())
        });
        if restart {
            self.stop_worker().await;
            self.worker = Some(
                self.spawn_worker(
                    resolved_bun.executable(),
                    &runtime_dir,
                    approving,
                    tools_hash.clone(),
                    credential.clone(),
                    skills.clone(),
                    &cancel,
                )
                .await?,
            );
            if let (Some(worker), Some(relay), false) = (self.worker.as_mut(), &self.shared.relay, mcp.is_empty()) {
                worker.asked_before = Some((None, relay.asked(&self.session_id)));
            }
        }
        drop(resolved_bun);
        let inspect = async {
            let _guard = self.shared.catalog_refresh.lock().await;
            let rpc = &self.worker.as_ref().expect("worker").rpc;
            let raw = rpc.starting("inspect", self.shared.catalog_params(&api_key, &credential))
                .await.map_err(io::Error::from)?;
            self.shared.catalog_result(&credential, Ok(raw))
        };
        // Cancelling a launch says nothing about the account's saved models.
        let inspected = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(stopped()),
            result = inspect => result,
        };
        let cat = match inspected {
            Ok(cat) => cat,
            Err(error) => {
                if let Some(worker) = self.worker.take() {
                    worker.rpc.abort_start().await;
                }
                return Err(error);
            }
        };
        let (selection, withdrawn) = {
            // A subagent with a Cursor model of its own runs under the same rules.
            for (name, agent) in &mut agents {
                let Some(id) = agent["model"]["id"].as_str().map(str::to_owned) else { continue };
                match self.shared.validated_selection(&cat, &ModelRef { provider: model.provider.clone(), id, variant: None }) {
                    Ok(full) => agent["model"] = full,
                    // (A project's agent may name another agent's model.)
                    Err(_) if !own.contains(name) => agent["model"] = json!("inherit"),
                    Err(_) => {}
                }
            }
            (self.shared.validated_selection(&cat, &model)?, self.shared.withdrawn_effort(&cat, &model))
        };
        let mut options = self.agent_options(&api_key, &selection, approving, project.held, &mcp);
        if let Some(skills) = &skills { options["local"]["dirs"] = json!([skills]); }
        if !agents.is_empty() {
            options["agents"] = Value::Object(agents);
        }

        let previous = self
            .state
            .get("cursorAgent")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let agent_id = self
            .ensure_agent(
                &options,
                approving,
                &tools_hash,
                &credential,
                &sink,
                &cancel,
            )
            .await?;
        if !approving && self.state.get("cursorAskNoted") != Some(&Value::Bool(true)) {
            emit_batch(&sink, vec![TurnEvent::Notice("Grok Build can't stop to ask you before it acts here: it runs what its sandbox allows and declines the rest.".into())], None, Delivery::Live).await;
            let mut state = self.state.clone();
            state.insert("cursorAskNoted".into(), json!(true));
            sink.save_state(state.clone()).await?;
            self.state = state;
        }
        // Said once for each effort, not at every turn.
        if let Some(words) = withdrawn
            && self.state.get("cursorEffortNoted").and_then(Value::as_str) != Some(words.as_str())
        {
            emit_batch(&sink, vec![TurnEvent::Notice(words.clone())], None, Delivery::Live).await;
            let mut state = self.state.clone();
            state.insert("cursorEffortNoted".into(), json!(words));
            sink.save_state(state.clone()).await?;
            self.state = state;
        }
        sink.handover(&prompt.id, previous.as_deref() != Some(agent_id.as_str()))
            .await?
            .apply(&mut prompt);
        let (message, pending_instructions) = self.prepare_message(&prompt, &instructions);
        if cancel.is_cancelled() {
            return Err(stopped());
        }
        sink.sending().await?;

        let w = self.worker.as_mut().expect("worker");
        let (run, from_seq, projection) = (w.next_run, w.rpc.seen(), Projection::default());
        w.next_run = run.saturating_add(1);
        let started = projection.started();
        let mut note = Metadata::new();
        note.insert("turns".into(),json!({&agent_id:{"session":self.session_id,"turn":id,"from":from_seq,"state":{"cursorRun":run,"model":model}}}));
        let params = json!({ "agent": agent_id, "run": run, "message": message, "options": { "model": selection, "mode": "agent" } });
        let rpc = w.rpc.clone();
        let sent = match rpc.queue_request("send", Some(params), Some(RPC_TIMEOUT), Some((&agent_id, note))).await {
            Ok((_, answer)) => answer.await,
            Err(error) => Err(error),
        };
        match sent {
            Ok(_) => {
                if let Some((sent, _)) = self.worker.as_mut().and_then(|worker| worker.asked_before.as_mut()) {
                    sent.get_or_insert_with(Instant::now);
                }
                self.live = Some(LiveTurn {
                    run,
                    request_id: None,
                    model,
                    sink: sink.clone(),
                    projection,
                    children: HashMap::new(),
                    aborted: Arc::new(AtomicBool::new(false)),
                    repeating: false,
                    pending_instructions,
                    from_seq,
                });
                emit_batch(&sink, started, None, Delivery::Live).await;
            }
            Err(failure) => {
                if matches!(failure, Failure::Refused(_)) {
                    sink.refused();
                }
                self.clear_holder_turns().await;
                let (mut err_val, closed) = failure_to_value(&failure);
                let exited = closed && rpc.confirmed_gone_after_loss().await;
                if closed {
                    self.worker = None;
                    if !exited {
                        err_val = json!({"message": "Lost the connection to Grok Build. Its previous process may still be running, so the turn was not restarted."});
                    }
                }
                let (mut events, _) = Projection::default().finish_error(
                    &err_val,
                    cancel.is_cancelled(),
                    exited,
                    &model.id,
                    now_ms(),
                );
                if closed && !exited {
                    unresolved_connection(&mut events);
                }
                emit_batch(&sink, events, None, Delivery::Live).await;
            }
        }
        Ok(Arc::new(TurnHandle {
            run,
            commands: self.commands.clone(),
        }))
    }

    async fn spawn_worker(
        &self,
        bun: &Path,
        runtime_dir: &Path,
        approving: bool,
        tools_hash: String,
        credential: String,
        skills: Option<PathBuf>,
        cancel: &CancellationToken,
    ) -> io::Result<Worker> {
        let (script, config) = worker::ensure_script(runtime_dir)?;
        let folder = self.folder();
        folder.make()?;
        let mut env = self.shared.environment();
        worker::keep_data_in(&mut env, folder.data());
        env.insert("OPENCODE_SESSION_ID".into(), self.session_id.clone().into());
        let mut command = vec![bun.to_owned()];
        command.extend(
            worker::launch_args(&script, &config)
                .into_iter()
                .map(PathBuf::from),
        );
        let mut meta: Metadata = serde_json::from_value(json!({
            "provider": self.shared.provider, "kind": "cursor", "session": self.session_id, "sdk": CURSOR_SDK, "cursorAdapter": super::CURSOR_ADAPTER, "turns": {}
        })).unwrap_or_default();
        if let Some(skills) = skills {
            meta.insert("kuvoSkillSets".into(), json!([skills]));
        }
        let start = Start {
            command,
            cwd: Some(self.directory.clone()),
            env,
            kind: HoldKind::JsonRpc,
            meta,
            limits: Limits::default(),
            portable_requests: None,
        };
        let controller = self
            .shared
            .holders
            .start_cancellable(&self.shared.holder_binary, start, cancel.cancelled())
            .await?;
        let first_id = controller
            .welcome
            .generation
            .saturating_mul(1_000_000)
            .saturating_add(1);
        let (rpc, incoming) = Rpc::over(
            controller,
            RpcOptions {
                framing: Framing::Bare,
                first_id,
                filter: None,
            },
        );
        Ok(Worker {
            rpc,
            incoming,
            next_run: first_id,
            agent_id: None,
            approving: Some(approving),
            tools_hash: Some(tools_hash),
            asked_before: None,
            credential: Some(credential),
            outdated: false,
            replay_through: 0,
            recovered_note: None,
            buffered: Vec::new(),
        })
    }

    fn folder(&self) -> Folder {
        Folder::of(&self.shared.account_folder, &self.session_id)
    }

    /// The agent to go on with: the saved one, if it's in the conversation's own folder. One from
    /// before each had its own (or that an older version made since) isn't: a fresh one is given
    /// the conversation instead.
    fn own_agent(&self) -> Option<&str> {
        let saved = self.state.get("cursorAgent").and_then(Value::as_str)?;
        (self.state.get("cursorFolderAgent").and_then(Value::as_str) == Some(saved)
            && self.folder().store().is_dir())
        .then_some(saved)
    }

    async fn ensure_agent(
        &mut self,
        options: &Value,
        approving: bool,
        tools_hash: &str,
        credential: &str,
        sink: &Arc<dyn TurnSink>,
        cancel: &CancellationToken,
    ) -> io::Result<String> {
        if let Some(id) = self.worker.as_ref().and_then(|w| w.agent_id.clone()) {
            return Ok(id);
        }
        let had = self.state.contains_key("cursorAgent");
        let saved = self.own_agent().map(str::to_owned);
        let mut agent_id = None;
        let mut resumed = false;
        for resume in [saved.as_deref(), None] {
            if resume.is_none() && agent_id.is_some() {
                break;
            }
            if resume.is_some() && saved.is_none() {
                continue;
            }
            let rpc = self.worker.as_ref().expect("worker").rpc.clone();
            let params = match resume {
                Some(id) => json!({ "options": options, "resume": id }),
                None => json!({ "options": options }),
            };
            let reply = tokio::select! {
                res = rpc.request("create", Some(params), Some(RPC_TIMEOUT)) => res,
                _ = cancel.cancelled() => { self.stop_worker().await; return Err(io::Error::new(io::ErrorKind::Interrupted, "Stopped.")); }
            };
            match reply {
                Ok(v) => {
                    if let Some(id) = v["agentId"].as_str().filter(|s| !s.is_empty()) {
                        agent_id = Some(id.to_owned());
                        resumed = resume.is_some();
                    }
                }
                Err(Failure::Closed(why)) => {
                    let exited = rpc.confirmed_gone_after_loss().await;
                    self.stop_worker().await;
                    return Err(if exited {
                        crate::session::process_lost(io::Error::new(io::ErrorKind::BrokenPipe, why))
                    } else {
                        io::Error::new(io::ErrorKind::ConnectionAborted, "Lost the connection to Grok Build. Its previous process may still be running, so the turn was not restarted.")
                    });
                }
                Err(_) if resume.is_some() => {}
                Err(err) => return Err(err.into()),
            }
        }
        let agent_id =
            agent_id.ok_or_else(|| io::Error::other("Grok Build didn't create an agent."))?;
        let mut state = self.state.clone();
        if had && !resumed {
            state.remove("cursorInstructions");
            state.remove("cursorInstructed");
        }
        state.insert("cursorAgent".into(), json!(agent_id));
        state.insert("cursorFolderAgent".into(), json!(agent_id));
        if state != self.state {
            let saved = if !resumed {
                sink.save_fresh_state(state.clone()).await
            } else {
                sink.save_state(state.clone()).await
            };
            if let Err(error) = saved {
                self.stop_worker().await;
                return Err(error);
            }
            self.state = state;
        }
        if let Some(w) = self.worker.as_mut() {
            w.agent_id = Some(agent_id.clone());
            let mut meta = Metadata::new();
            meta.insert("agent".into(), json!(agent_id));
            meta.insert(
                "started".into(),
                json!({ "approving": approving, "tools": tools_hash, "credential": credential }),
            );
            w.rpc.note(meta).await;
        }
        Ok(agent_id)
    }

    async fn build_mcp_servers(&self) -> io::Result<(Map<String, Value>, String)> {
        let Some(relay) = &self.shared.relay else {
            return Ok((Map::new(), String::new()));
        };
        mcp_servers(relay, &self.session_id, self.holder_id, &self.directory).await
    }

    fn agent_options(
        &self,
        api_key: &str,
        selection: &Value,
        approving: bool,
        held: bool,
        mcp: &Map<String, Value>,
    ) -> Value {
        let folder = self.folder();
        // (`plugins` has the project's own too: no source has only the person's.)
        let sources: &[&str] = if held { &["user", "team", "mdm"] } else { &["project", "user", "team", "mdm", "plugins"] };
        let mut obj = json!({
            "model": selection, "name": "Kuvo: session", "mode": "agent", "apiKey": api_key,
            "local": {
                "cwd": self.directory.to_string_lossy(), "autoReview": !approving,
                "settingSources": sources,
                "sandboxOptions": { "enabled": !approving }, "enableAgentRetries": true,
                "store": { "root": folder.store().to_string_lossy() },
            },
            "stateRoot": folder.state().to_string_lossy(),
        });
        if approving {
            obj["workerPrewarm"] = json!(true);
        }
        if !mcp.is_empty() {
            obj["mcpServers"] = Value::Object(mcp.clone());
        }
        obj
    }

    fn prepare_message(&self, prompt: &Prompt, instructions: &str) -> (Value, Option<String>) {
        let (mut images, mut by_path) = (Vec::new(), Vec::new());
        for f in &prompt.files {
            if f.mime.starts_with("image/")
                && let Some(data) = f.data.clone().or_else(|| {
                    f.path
                        .as_ref()
                        .and_then(|p| fs::read(p).ok())
                        .map(|b| base64::engine::general_purpose::STANDARD.encode(b))
                })
            {
                images.push(json!({ "data": data, "mimeType": f.mime }));
                continue;
            }
            if let Some(p) = &f.path {
                by_path.push(p.to_string_lossy().into_owned());
            }
        }
        let mut text = prompt.text.clone();
        if !by_path.is_empty() {
            text.push_str("\n\nAttached files:\n");
            text.push_str(
                &by_path
                    .iter()
                    .map(|p| format!("- {p}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        let sent = match self.state.get("cursorInstructions").and_then(Value::as_str) {
            Some(s) => Some(s),
            None if self.state.get("cursorInstructed") == Some(&Value::Bool(true)) => None,
            None => Some(""),
        };
        // (Kept as they are now, also where only a held project's part went, which isn't said.)
        let mut pending = sent.filter(|sent| *sent != instructions && !sent.is_empty()).map(|_| instructions.to_owned());
        let sent = sent.map(|sent| crate::told::still(sent, instructions));
        let sent = sent.as_deref();
        if sent != Some(instructions)
            && (!instructions.is_empty() || sent.is_some_and(|s| !s.is_empty()))
        {
            let said = match sent.filter(|sent| !sent.is_empty()) {
                Some(sent) => crate::told::whole_note(sent, instructions),
                None => Some(instructions.to_owned()),
            };
            if let Some(said) = said {
                text = format!("{said}\n\n{text}");
            }
            pending = Some(instructions.to_owned());
        }
        (
            if images.is_empty() {
                Value::String(text)
            } else {
                json!({ "text": text, "images": images })
            },
            pending,
        )
    }

    /// A message for the turn under way, at its next step (`Run.steer`). An older worker or
    /// SDK without it declines, so the message waits for the next turn as before.
    fn steer(&mut self, run: u64, prompt: Prompt, handed: oneshot::Sender<()>, reply: oneshot::Sender<io::Result<Steer>>) {
        let Some(text) = steer_text(&prompt) else {
            let _ = reply.send(Ok(Steer::Declined));
            return;
        };
        let live = self.live.as_ref().is_some_and(|live| {
            live.run == run && !live.aborted.load(Ordering::SeqCst)
        });
        if live && let Some(live) = self.live.as_mut() {
            live.projection.steered();
        }
        let rpc = self
            .worker
            .as_ref()
            .filter(|worker| !worker.rpc.is_closed())
            .map(|worker| worker.rpc.clone());
        let (true, Some(rpc)) = (live, rpc) else {
            let _ = reply.send(Ok(Steer::Declined));
            return;
        };
        let commands = self.commands.clone();
        tokio::spawn(async move {
            let message = prompt.id;
            // Without a limit of its own: the SDK holds the message until the turn has it or
            // ends, so giving up earlier would send it twice.
            let steer = rpc.request("steer", Some(json!({ "run": run, "text": text, "message": message })), None);
            // The worker takes what it's asked in order, so its answer to this one (a refusal from
            // one of an earlier Kuvo) says the SDK was given the message.
            let given = async {
                if let Ok(_) | Err(Failure::Refused(_)) = rpc.request("handed", None, Some(Duration::from_secs(10))).await {
                    let _ = handed.send(());
                }
            };
            let (answer, ()) = tokio::join!(biased; steer, given);
            let steer = match answer {
                Ok(answer) if answer["outcome"].as_str() == Some("complete_delivered") => {
                    let _ = commands.send(Command::Took(run, message)).await;
                    Ok(Steer::Accepted)
                }
                // Its turn never had it.
                Ok(_) | Err(Failure::Refused(_)) => Ok(Steer::Declined),
                // The worker went with the message: it may have arrived.
                Err(lost) => Err(lost.into()),
            };
            let _ = reply.send(steer);
        });
    }

    /// The turn has the message. A worker from before it said so among the turn's updates
    /// leaves open what came first.
    async fn took(&mut self, run: u64, message: String) {
        if let Some(live) = self.live.as_ref().filter(|live| live.run == run) {
            let took = vec![TurnEvent::Message { id: message, read: MessageRead::AfterStep }];
            emit_batch(&live.sink, took, None, Delivery::Live).await;
        }
    }

    async fn interrupt(&mut self, run: u64) -> io::Result<()> {
        if let Some(live) = self.live.as_mut().filter(|l| l.run == run) {
            live.aborted.store(true, Ordering::SeqCst);
            if let Some(w) = self.worker.as_ref() {
                let _ = w
                    .rpc
                    .request(
                        "cancel",
                        Some(json!({ "run": run })),
                        Some(Duration::from_secs(10)),
                    )
                    .await;
            }
        }
        Ok(())
    }

    async fn prepare_replacement(&mut self) -> io::Result<()> {
        if let (Some(w), Some(live)) = (self.worker.as_ref(), self.live.as_mut()) {
            if !w.rpc.prepare(live.from_seq).await {
                return Err(io::Error::other(
                    "Grok Build's turn no longer fits in the holder journal.",
                ));
            }
            let mut result = Ok(());
            for (_, child) in live.children.drain() {
                if let Err(error) = child.handle.detach().await {
                    result = Err(error);
                }
            }
            self.handed_over.push(live.sink.clone());
            result?;
        } else if let Some(worker) = &self.worker {
            worker.rpc.prepare_idle().await;
        }
        Ok(())
    }

    async fn let_go(&mut self, note: TurnNote) -> io::Result<()> {
        if self.live.is_none()
            && self
                .worker
                .as_ref()
                .and_then(|w| w.recovered_note.as_ref())
                .is_some_and(|h| h.session == note.session && h.turn == note.turn)
        {
            self.stop_worker().await;
        }
        Ok(())
    }

    async fn on_incoming(&mut self, frame: Incoming) {
        if self.live.is_none() {
            if let Some(w) = self.worker.as_mut()
                && w.recovered_note.is_some()
            {
                w.buffered.push(frame);
                return;
            }
            if let Incoming::Exited { code, signal } = frame {
                self.on_worker_gone(code == -1 && signal.as_deref() != Some("lost")).await;
            }
            return;
        }
        let replay_through = self.worker.as_ref().map_or(0, |w| w.replay_through);
        match frame {
            Incoming::Notification {
                method,
                params,
                sequence,
            } if self
                .live
                .as_ref()
                .is_some_and(|l| Some(l.run) == params["run"].as_u64()) =>
            {
                let delivery = if sequence <= replay_through {
                    Delivery::Replay
                } else {
                    Delivery::Live
                };
                match method.as_str() {
                    "delta" => {
                        let live = self.live.as_mut().expect("live");
                        if live.repeating {
                            return;
                        }
                        if live.projection.repeats_answer(&params["update"]) {
                            live.repeating = true;
                            if let Some(rpc) = self.worker.as_ref().map(|w| w.rpc.clone()) {
                                let run = live.run;
                                tokio::spawn(async move {
                                    let _ = rpc.request("cancel", Some(json!({ "run": run })), Some(Duration::from_secs(10))).await;
                                });
                            }
                            return;
                        }
                        let events = live.update(&params["update"]).await;
                        let sink = live.sink.clone();
                        emit_batch(&sink, events, Some(sequence), delivery).await;
                    }
                    "read" => {
                        if let (Some(live), Some(message)) = (self.live.as_ref(), params["message"].as_str()) {
                            let read = vec![TurnEvent::Message { id: message.into(), read: MessageRead::Now }];
                            emit_batch(&live.sink, read, Some(sequence), delivery).await;
                        }
                    }
                    "ended" => {
                        let mut live = self.live.take().expect("live");
                        let aborted = live.aborted.load(Ordering::SeqCst);
                        let mut result = params["result"].clone();
                        let answered = live.repeating && !aborted;
                        if answered {
                            result["status"] = json!("finished");
                        }
                        let (mut events, took) = match params.get("error").filter(|v| !v.is_null() && !answered) {
                            Some(err) => live.projection.finish_error(
                                err,
                                aborted,
                                false,
                                &live.model.id,
                                now_ms(),
                            ),
                            None => live.projection.finish_result(
                                &result,
                                aborted,
                                &live.model.id,
                                now_ms(),
                            ),
                        };
                        live.finish_children().await;
                        self.commit_instructions(&mut live, took, &mut events).await;
                        if let Some(words) = self.reached_nothing(&live, &events).await {
                            events.insert(0, TurnEvent::Notice(words));
                        }
                        emit_batch(&live.sink, events, Some(sequence), delivery).await;
                        self.after_turn_ended().await;
                    }
                    _ => {}
                }
            }
            Incoming::Stray { id, answer } if self
                .live
                .as_ref()
                .is_some_and(|l| l.request_id.is_some() && l.request_id == id.as_u64()) =>
            {
                let Err(err) = answer else {
                    self.live.as_mut().expect("live").request_id = None;
                    return;
                };
                let mut live = self.live.take().expect("live");
                live.sink.refused();
                let err_val = err
                    .data
                    .unwrap_or_else(|| json!({ "message": err.message }));
                let (events, _) = live.projection.finish_error(
                    &err_val,
                    live.aborted.load(Ordering::SeqCst),
                    false,
                    &live.model.id,
                    now_ms(),
                );
                live.finish_children().await;
                emit_batch(&live.sink, events, None, Delivery::Live).await;
                self.after_turn_ended().await;
            }
            Incoming::Exited { code, signal } => {
                self.on_worker_gone(code == -1 && signal.as_deref() != Some("lost")).await;
            }
            Incoming::Request { id, method, sequence, .. } => {
                if let Some(w) = self.worker.as_ref() {
                    w.rpc.answer(crate::rpc::Asked { id, sequence }, Err(RpcError::not_found(&method))).await;
                }
            }
            _ => {}
        }
    }

    async fn on_worker_gone(&mut self, handed_over: bool) {
        let confirmed = match self.worker.as_ref() {
            Some(w) if !handed_over && self.live.is_some() => w.rpc.confirmed_gone_after_loss().await,
            _ => false,
        };
        let stderr = self
            .worker
            .as_ref()
            .map(|w| w.rpc.stderr())
            .unwrap_or_default();
        self.worker = None;
        let Some(mut live) = self.live.take() else {
            return;
        };
        if handed_over {
            self.handed_over.push(live.sink);
            return;
        }
        let msg = if confirmed {
            worker::stderr_tail(&stderr, "Grok Build stopped.")
        } else {
            "Lost the connection to Grok Build. Its previous process may still be running, so the turn was not restarted.".into()
        };
        let (mut events, took) = live.projection.finish_error(
            &json!({ "message": msg }),
            live.aborted.load(Ordering::SeqCst),
            confirmed,
            &live.model.id,
            now_ms(),
        );
        live.finish_children().await;
        self.commit_instructions(&mut live, took, &mut events).await;
        if !confirmed {
            unresolved_connection(&mut events);
        }
        emit_batch(&live.sink, events, None, Delivery::Live).await;
    }

    async fn commit_instructions(
        &mut self,
        live: &mut LiveTurn,
        took: bool,
        events: &mut [TurnEvent],
    ) {
        if took && let Some(instr) = live.pending_instructions.take() {
            let mut state = self.state.clone();
            state.insert("cursorInstructions".into(), json!(instr));
            state.remove("cursorInstructed");
            match live.sink.save_state(state.clone()).await {
                Ok(()) => self.state = state,
                Err(error) => {
                    let message = format!("Could not save Grok Build's conversation state: {error}");
                    eprintln!("{message}");
                    for event in events {
                        if let TurnEvent::Finished(result) = event {
                            result.outcome = Outcome::Failed(TurnError {
                                kind: "agent".into(),
                                message: message.clone(),
                                status: None,
                                limit: None,
                            });
                        }
                    }
                }
            }
        }
    }

    /// What to say, once, of a turn it answered without its programs having reached Kuvo. They start
    /// with its first one: one that's over at once says nothing about them yet.
    async fn reached_nothing(&mut self, live: &LiveTurn, events: &[TurnEvent]) -> Option<String> {
        if !events.iter().any(|event| matches!(event, TurnEvent::Finished(result) if matches!(result.outcome, Outcome::Succeeded))) {
            return None;
        }
        let relay = self.shared.relay.as_ref()?;
        let worker = self.worker.as_mut()?;
        let (sent, before) = worker.asked_before?;
        let reached = relay.asked(&self.session_id) != before;
        if !reached && sent.is_none_or(|sent| sent.elapsed() < REACHES) {
            return None;
        }
        worker.asked_before = None;
        if reached || self.state.get("cursorToolsNoted") == Some(&Value::Bool(true)) {
            return None;
        }
        let words = match relay.problem() {
            Some(why) => format!("Grok Build couldn't reach Kuvo's tools or your MCP servers: Kuvo's private connection for them isn't open on this computer ({why})."),
            None => "Grok Build couldn't reach Kuvo's tools or your MCP servers, so it worked without them. Your team's Cursor settings may not let programs it starts connect to Kuvo.".into(),
        };
        let mut state = self.state.clone();
        state.insert("cursorToolsNoted".into(), json!(true));
        if live.sink.save_state(state.clone()).await.is_ok() {
            self.state = state;
        }
        Some(words)
    }

    async fn after_turn_ended(&mut self) {
        self.clear_holder_turns().await;
        // The recovered result has now reached the sink. Release the holder's
        // replay journal before retiring an outdated worker.
        if let Some(w) = &self.worker {
            w.rpc.unpin().await;
        }
        if self.worker.as_ref().is_some_and(|w| w.outdated) {
            self.stop_worker().await;
        }
    }

    async fn clear_holder_turns(&self) {
        if let Some(w) = self.worker.as_ref() {
            let mut meta = Metadata::new();
            meta.insert("turns".into(), json!({}));
            w.rpc.note(meta).await;
        }
    }

    async fn stop_worker(&mut self) {
        if let Some(w) = self.worker.take() {
            if let Some(id) = &w.agent_id {
                let _ = w
                    .rpc
                    .request(
                        "close",
                        Some(json!({ "agent": id })),
                        Some(Duration::from_secs(2)),
                    )
                    .await;
            }
            w.rpc.stop().await;
            let _ = w.rpc.ended(Duration::from_secs(5)).await;
        }
    }
}

/// An SDK steer takes text only. Images wait for the next turn, where the full send carries them.
fn steer_text(prompt: &Prompt) -> Option<String> {
    if prompt.files.iter().any(|file| file.mime.starts_with("image/")) {
        return None;
    }
    let mut text = prompt.text.clone();
    let paths: Vec<_> = prompt
        .files
        .iter()
        .filter_map(|file| file.path.as_ref())
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    if !paths.is_empty() {
        text.push_str("\n\nAttached files:\n");
        text.push_str(
            &paths
                .iter()
                .map(|path| format!("- {path}"))
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    Some(text)
}

fn unresolved_connection(events: &mut [TurnEvent]) {
    for event in events {
        if let TurnEvent::Finished(result) = event
            && let Outcome::Failed(error) = &mut result.outcome
        {
            error.kind = "agent-connection-lost".into();
        }
    }
}

async fn emit_batch(
    sink: &Arc<dyn TurnSink>,
    events: Vec<TurnEvent>,
    seq: Option<u64>,
    delivery: Delivery,
) {
    for (ordinal, event) in events.into_iter().enumerate() {
        let _ = sink
            .event(EventEnvelope {
                position: seq.map(|sequence| Position {
                    sequence,
                    ordinal: ordinal as u32,
                }),
                delivery,
                event,
            })
            .await;
    }
}

fn failure_to_value(failure: &Failure) -> (Value, bool) {
    match failure {
        Failure::Closed(why) => (json!({ "message": why }), true),
        Failure::TookTooLong(what) => (
            json!({ "message": format!("{what} took too long.") }),
            false,
        ),
        Failure::Refused(err) => {
            let s = SidecarError::from_rpc(&json!({ "message": err.message, "data": err.data }));
            (s.details(), false)
        }
    }
}

use kuvo_store::now_ms_u64 as now_ms;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_relay::{ComputerServer, ComputerServers, ServerHost, ServerKind, Tools, ToolSource};
    use futures_util::{FutureExt, future::BoxFuture};
    use std::sync::Mutex;

    struct NoTools;
    impl ToolSource for NoTools {
        fn tools(&self, _: &str) -> Option<Tools> { None }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn grok_build_replays_a_refused_send_without_an_ended_notification() {
        use crate::hold::{Directory, Replay, stand_in::Wire};
        use crate::session::{Answer, AskSink, PermissionAsk, PermissionReply, Preflight, QuestionAsk};
        struct Sink(mpsc::UnboundedSender<TurnResult>);
        impl AskSink for Sink {
            fn preflight(&self, _: PermissionAsk, _: bool) -> AdapterCall<'_, Preflight> { unreachable!() }
            fn permission(&self, _: PermissionAsk) -> AdapterCall<'_, PermissionReply> { unreachable!() }
            fn question(&self, _: QuestionAsk) -> AdapterCall<'_, Answer> { unreachable!() }
            fn cancel_ask<'a>(&'a self, _: &'a str) -> AdapterCall<'a, ()> { unreachable!() }
        }
        impl TurnSink for Sink {
            fn event(&self, event: EventEnvelope) -> AdapterCall<'_, ()> {
                if let TurnEvent::Finished(end) = event.event { self.0.send(end).unwrap(); }
                Box::pin(async { Ok(()) })
            }
            fn save_state(&self, _: VendorState) -> AdapterCall<'_, ()> { Box::pin(async { Ok(()) }) }
        }
        let (wire, mut agent) = Wire::start().await;
        let controller = wire.holders.adopt(&agent.record(), Replay::Idle).await.unwrap();
        let (rpc, incoming) = Rpc::over(controller, RpcOptions { first_id: 37, ..Default::default() });
        let turns = json!({"native":{"session":"ses_try","turn":"msg_try","from":0,"state":{"cursorRun":2}}});
        let meta = Metadata::from_iter([("turns".into(), turns)]);
        let (_, pending) = rpc.queue_request("send", Some(json!({"agent":"native","run":2})), None,
            Some(("native", meta))).await.unwrap();
        let request = agent.hear().await;
        drop(pending);
        drop((incoming, rpc));
        let record = agent.record();
        let note = record.turns().unwrap().remove("native").unwrap();
        agent.say(r#"{"id":36,"error":{"code":-1,"message":"unrelated"}}"#).await;
        agent.say(&json!({"id":request["id"],"error":{"code":-1,"message":"refused"}}).to_string()).await;
        let controller = wire.holders.adopt(&record, Replay::Recover(0)).await.unwrap();
        let recovery = Recovery::new(controller, Some(note.clone()), record.meta, false, None);
        let scratch = tempfile::tempdir().unwrap();
        let home = kuvo_store::home::Home::new(scratch.path().join("home")).unwrap();
        let shared = Arc::new(Shared {
            holders: Directory::for_home(&home), home, holder_binary:"unused".into(),
            provider:"cursor".into(), account_folder:scratch.path().to_owned(), managed:false,
            relay:None, feed:None, catalog_refresh:Default::default(),
        });
        let context = SessionContext {
            session_id:note.session.clone(), directory:scratch.path().to_owned(), state:Default::default(),
            background:Default::default(), person_waits:Default::default(), own_turns:Default::default(),
            completion_inbox:None,
        };
        let thread = Conversation::spawn(shared, context, Some(recovery));
        let (send, mut heard) = mpsc::unbounded_channel();
        let _turn = thread.start(TurnInput {
            id:"msg_try".into(), kind:TurnKind::Recover {note},
            model:ModelRef {provider:"cursor".into(),id:"test".into(),variant:None},
            instructions:String::new(), permissions:PermissionMode::AskFirst, plan:false,
            start_cancel:CancellationToken::new(), bot:false,
        }, Arc::new(Sink(send))).await.unwrap();
        let end = tokio::time::timeout(Duration::from_secs(5), heard.recv()).await.unwrap().unwrap();
        assert!(matches!(end.outcome, Outcome::Failed(error) if error.message.contains("refused")));
        assert!(!end.took_prompt);
        assert!(agent.heard.try_recv().is_err());
        agent.finish().await;
    }

    /// The computer's servers as the host has them now.
    struct Host(Mutex<ComputerServers>);
    impl ServerHost for Host {
        fn servers<'a>(&'a self, _: &'a str, _: &'a Path, _: bool) -> BoxFuture<'a, ComputerServers> {
            let found = self.0.lock().unwrap().clone();
            async move { found }.boxed()
        }
    }

    fn found(key: &str) -> ComputerServers {
        let server = ComputerServer {
            name: "notes".into(),
            timeout: Duration::from_secs(10),
            kind: ServerKind::Remote { url: "http://127.0.0.1:9/mcp".into(), headers: Vec::new(), expires: None },
        };
        ComputerServers { servers: vec![server], key: key.into() }
    }

    #[tokio::test]
    async fn cursor_is_given_its_servers_again_when_the_relay_tells_them_apart() {
        let host = Arc::new(Host(Mutex::new(found("notes first"))));
        let folder = tempfile::tempdir().unwrap();
        let record = folder.path().join("run/agents/relay.json");
        std::fs::create_dir_all(record.parent().unwrap()).unwrap();
        std::fs::write(folder.path().join("run/socket.key"), "ab".repeat(32)).unwrap();
        let relay = ToolRelay::with_host(record, Arc::new(NoTools), host.clone()).unwrap();
        relay.set_forwarder(Some("kuvo-box".into()));
        let (_, before) = mcp_servers(&relay, "ses_one", 1, folder.path()).await.unwrap();
        *host.0.lock().unwrap() = found("notes second");
        let (servers, after) = mcp_servers(&relay, "ses_one", 1, folder.path()).await.unwrap();
        assert_eq!((&servers["notes"]["command"], &servers["notes"]["args"]), (&json!("kuvo-box"), &json!(["mcp"])));
        assert_ne!(before, after, "the servers' key changed, so Grok Build's agent starts with them again");
        relay.shutdown().await;
    }
}
