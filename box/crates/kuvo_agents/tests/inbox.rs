//! What waits for a coding agent and when it goes, through the resident's
//! sessions with a scripted stand-in agent.

use kuvo_agents::{
    account_check::{AccountStatus, CheckFailure},
    accounts::{Account, AgentKind},
    background::COMMAND_WAIT_MS,
    catalog::Models,
    hold::{Controller, Record, TurnNote},
    inbox::{Delivery, InboxEvent, Input},
    permissions::ConfigLocation,
    resident::ResidentAgents,
    roster::{Agent, Factory},
    runtime::{AdapterCall, Adoption, Runtime},
    session::{
        ActiveTurn, EventEnvelope, Leave, MessageRead, Outcome, Prompt, SessionContext, Steer, SteerReceipt, TextKind,
        Thread, TurnError, TurnEvent, TurnInput, TurnKind, TurnResult, TurnSink,
    },
    session_runs::{Cancelled, Edited, Handover, LineEdit, SessionRuns, Update},
    session_store::{MessageOrder, SessionStore},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{Notify, mpsc, oneshot};

#[path = "inbox/left.rs"]
mod left;
#[path = "inbox/now.rs"]
mod now;
#[path = "inbox/outstanding.rs"]
mod outstanding;
#[path = "inbox/queue.rs"]
mod queue;
#[path = "inbox/reads.rs"]
mod reads;
#[path = "inbox/restart.rs"]
mod restart;
#[path = "inbox/switch.rs"]
mod switch;
#[path = "inbox/waiting.rs"]
mod waiting;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// Answers and ends on its own.
    Replies,
    /// Works until stopped or released.
    Works,
    /// Works until released, ignoring Stop.
    Ignores,
    /// Takes a turn controller but never begins the prompt.
    NeverStarts,
}

#[derive(Clone, Copy, PartialEq)]
enum Steering {
    Takes,
    TurnsAway,
    InDoubt,
    /// Its turns take nothing partway.
    Never,
}

struct Script {
    sink: Option<std::sync::Weak<dyn TurnSink>>,
    mode: Mode,
    steering: Steering,
    receipts: bool,
    /// What its agent says of a steer it takes, as it takes it. (Some say nothing then.)
    reads: Option<MessageRead>,
    /// What its turn never read, as it says when it ends.
    missed: Vec<String>,
    /// A steer waits for this before answering.
    gate: Option<Arc<Notify>>,
    /// Its thread opens (its agent started) only once this says so.
    opening: Option<Arc<Notify>>,
    /// The next turn waits for cancellation before it can send its prompt.
    starting: Option<Arc<Notify>>,
    refuse_after_stop: Option<Arc<Notify>>,
    /// Its turns say their first words only once this says so, and say so back once they're
    /// answered (saved, or kept to be).
    words: Option<Arc<Notify>>,
    /// How many of its turns have said their first words.
    spoke: usize,
    resolve: Option<bool>,
    signed_out: bool,
    fails_to_open: bool,
    /// Where its agents offer turns they begin on their own, once a thread opened.
    own_turns: Option<kuvo_agents::session::OwnTurns>,
    runs: Vec<String>,
    /// The turn and the model of each run.
    turns: Vec<(String, String)>,
    continuity: bool,
    closed: Vec<String>,
    break_edit: Option<PathBuf>,
    instructions: Vec<String>,
    models: Option<Vec<kuvo_agents::catalog::Model>>,
    judgment: Option<String>,
    judgment_wait: bool,
    judgment_started: Arc<Notify>,
    judgment_gate: Option<Arc<Notify>>,
    judged: Vec<(String, String)>,
    /// The level each was asked at.
    judged_at: Vec<Option<String>>,
    steered: Vec<String>,
    /// Steers asked for, answered or not yet.
    asked: usize,
    /// Stops its turns were told.
    stops: usize,
    /// Whether its turns can be left between two steps.
    leave: Leave,
    /// Another coding agent connected beside the first.
    also: Option<AgentKind>,
    waiting: Option<waiting::Wait>,
    /// Its resident's agents, as its sessions run on them.
    agents: Option<ResidentAgents>,
    /// The accounts a turn was done with, as their plans' limits heard it.
    finished: Vec<String>,
    release: Vec<oneshot::Sender<Outcome>>,
}

type Shared = Arc<Mutex<Script>>;

fn script() -> Shared {
    Arc::new(Mutex::new(Script {
        mode: Mode::Replies,
        sink: None,
        steering: Steering::Never,
        receipts: false,
        reads: Some(MessageRead::Now),
        missed: Vec::new(),
        gate: None,
        opening: None,
        starting: None,
        refuse_after_stop: None,
        words: None,
        spoke: 0,
        resolve: None,
        signed_out: false,
        fails_to_open: false,
        own_turns: None,
        runs: Vec::new(),
        turns: Vec::new(),
        continuity: false,
        closed: Vec::new(),
        break_edit: None,
        instructions: Vec::new(),
        models: None,
        judgment: None,
        judgment_wait: false,
        judgment_started: Arc::new(Notify::new()),
        judgment_gate: None,
        judged: Vec::new(),
        judged_at: Vec::new(),
        steered: Vec::new(),
        asked: 0,
        stops: 0,
        leave: Leave::Now,
        also: None,
        waiting: None,
        agents: None,
        finished: Vec::new(),
        release: Vec::new(),
    }))
}

struct Stand(Shared);

impl Factory for Stand {
    fn create(&self, account: &Account, _: Option<PathBuf>) -> std::io::Result<Arc<dyn Agent>> {
        Ok(Arc::new(StandAgent(self.0.clone(), account.kind)))
    }
}

struct StandAgent(Shared, AgentKind);

impl Adoption for StandAgent {
    fn accepts(&self, _: &Record, _: &BTreeMap<String, TurnNote>) -> bool {
        false
    }

    fn attach<'a>(
        &'a self,
        _: &'a Account,
        _: Record,
        _: BTreeMap<String, TurnNote>,
        _: Controller,
    ) -> AdapterCall<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

impl Agent for StandAgent {
    fn waiting_before_turn<'a>(&'a self, session: &'a str) -> futures_util::future::BoxFuture<'a, Option<kuvo_agents::roster::TurnReadiness>> {
        Box::pin(async move {
            let script = self.0.lock().unwrap();
            let (id, wait) = script.waiting.as_ref()?;
            (session == id && self.1 == AgentKind::Codex).then(|| wait.subscribe())
        })
    }

    fn probe_account(
        &self,
    ) -> futures_util::future::BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
        if self.0.lock().unwrap().signed_out {
            return Box::pin(async { Ok(AccountStatus {
                installed: true, signed_in: false, label: None, identity: None,
                sign_in_ends_at: None,
                label_describes_method: false, message: None, ended: false, unchecked: false,
            }) });
        }
        Box::pin(async { Err(CheckFailure::TimedOut) })
    }

    fn models(&self, _: bool) -> AdapterCall<'_, Models> {
        let (models, complete) = {
            let script = self.0.lock().unwrap();
            let models = match &script.models {
                Some(models) => models.clone(),
                None if script.judgment.is_some() => {
                    let mut models = vec![kuvo_agents::catalog::Model {
                        id: "stand-mini".into(),
                        ..Default::default()
                    }];
                    if self.1 == AgentKind::Claude {
                        models.push(kuvo_agents::catalog::Model {
                            id: "haiku".into(),
                            name: "Haiku".into(),
                            ..Default::default()
                        });
                    }
                    models
                }
                None => Vec::new(),
            };
            (models, script.models.is_some())
        };
        Box::pin(async move { Ok(Models { models, complete, ..Default::default() }) })
    }

    fn can_generate(&self) -> bool { self.0.lock().unwrap().judgment.is_some() }

    fn compacts(&self) -> bool {
        matches!(
            self.1,
            AgentKind::Claude | AgentKind::Codex | AgentKind::Antigravity
        )
    }

    fn generate<'a>(&'a self, prompt: &'a str, model: Option<&'a kuvo_agents::session::ModelRef>) -> AdapterCall<'a, kuvo_agents::generate::OneOff> {
        let mut script = self.0.lock().unwrap();
        script.judged.push((prompt.into(), model.map(|model| model.id.clone()).unwrap_or_default()));
        script.judged_at.push(model.and_then(|model| model.variant.clone()));
        let result = script.judgment.clone();
        let wait = script.judgment_wait;
        let gate = script.judgment_gate.clone();
        script.judgment_started.notify_one();
        Box::pin(async move {
            if wait { std::future::pending::<()>().await; }
            if let Some(gate) = gate { gate.notified().await; }
            if result.as_deref() == Some("OFFLINE") { return Err(std::io::ErrorKind::NotConnected.into()); }
            let text = result.filter(|answer| answer != "ERROR").ok_or_else(|| std::io::Error::other("No answer"))?;
            Ok(kuvo_agents::generate::OneOff {
                text,
                usage: Some(kuvo_agents::session::Usage { input: 42, output: 5, ..Default::default() }),
            })
        })
    }

    fn open_thread(&self, context: SessionContext) -> AdapterCall<'_, Arc<dyn Thread>> {
        let script = self.0.clone();
        script.lock().unwrap().own_turns = Some(context.own_turns.clone());
        Box::pin(async move {
            let opening = script.lock().unwrap().opening.clone();
            if let Some(opening) = opening {
                opening.notified().await;
            }
            if script.lock().unwrap().fails_to_open {
                return Err(std::io::Error::other("It couldn't start."));
            }
            let thread: Arc<dyn Thread> = Arc::new(StandThread(script, context.state.is_empty()));
            Ok(thread)
        })
    }

    fn close_thread(&self, session: &str) -> AdapterCall<'_, ()> {
        let mut script = self.0.lock().unwrap();
        script.closed.push(session.to_owned());
        if let Some(journal) = script.break_edit.take() {
            std::fs::write(journal, b"{").unwrap();
        }
        Box::pin(async { Ok(()) })
    }

    fn shutdown(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

struct StandThread(Shared, bool);

impl Thread for StandThread {
    fn start(
        &self,
        input: TurnInput,
        sink: Arc<dyn TurnSink>,
    ) -> AdapterCall<'_, Arc<dyn ActiveTurn>> {
        let script = self.0.clone();
        Box::pin(async move {
            let starting = script.lock().unwrap().starting.take();
            if let Some(starting) = starting {
                let (release, released) = oneshot::channel();
                script.lock().unwrap().release.push(release);
                starting.notify_one();
                tokio::select! {
                    _ = input.start_cancel.cancelled() => return Err(std::io::ErrorKind::Interrupted.into()),
                    _ = released => return Err(std::io::Error::other("Lost the connection before the write")),
                }
            }
            let continuity = script.lock().unwrap().continuity;
            let text = match &input.kind {
                TurnKind::Prompt(prompt) if continuity => {
                    let mut prompt = prompt.clone();
                    if self.1 {
                        sink.save_fresh_state(json!({"nativeID":"replacement"}).as_object().unwrap().clone()).await?;
                    }
                    sink.handover(&prompt.id, self.1).await?.apply(&mut prompt);
                    sink.sending().await?;
                    let refusal = script.lock().unwrap().refuse_after_stop.take();
                    if let Some(sent) = refusal {
                        sent.notify_one();
                        input.start_cancel.cancelled().await;
                        sink.refused();
                        return Err(std::io::Error::other("The agent declined the request"));
                    }
                    prompt.text
                }
                TurnKind::Prompt(prompt) => prompt.text.clone(),
                _ => String::new(),
            };
            let (stop, stopped) = mpsc::channel(1);
            let (release, released) = oneshot::channel();
            let (mode, words) = {
                let mut script = script.lock().unwrap();
                script.sink = Some(Arc::downgrade(&sink));
                script.runs.push(text.clone());
                script.turns.push((input.id.clone(), input.model.id.clone()));
                script.instructions.push(input.instructions.clone());
                script.release.push(release);
                (script.mode, script.words.clone())
            };
            tokio::spawn(run(script.clone(), sink, mode, text, words, stopped, released));
            let turn: Arc<dyn ActiveTurn> = Arc::new(StandTurn { script, stop });
            Ok(turn)
        })
    }

    fn takes_steers(&self) -> bool {
        self.0.lock().unwrap().steering != Steering::Never
    }

    fn has_message<'a>(&'a self, _: &'a str) -> AdapterCall<'a, Option<bool>> {
        // Only one reply is available, even for a write carrying several requests.
        let mut script = self.0.lock().unwrap();
        let answer = if script.receipts { script.resolve.take() } else { None };
        Box::pin(async move { Ok(answer) })
    }

    fn resolve_steer(&self, _: SteerReceipt) -> AdapterCall<'_, Option<bool>> {
        let answer = self.0.lock().unwrap().resolve;
        Box::pin(async move { Ok(answer) })
    }
}

async fn run(
    script: Shared,
    sink: Arc<dyn TurnSink>,
    mode: Mode,
    text: String,
    words_gate: Option<Arc<Notify>>,
    mut stopped: mpsc::Receiver<()>,
    released: oneshot::Receiver<Outcome>,
) {
    let say = |event| EventEnvelope {
        position: None,
        delivery: kuvo_agents::session::Delivery::Live,
        event,
    };
    if mode == Mode::NeverStarts {
        // The adapter can take controls, but it never reports a native start.
        let outcome = tokio::select! {
            _ = stopped.recv() => Outcome::Interrupted,
            outcome = released => outcome.unwrap_or(Outcome::Interrupted),
        };
        let _ = sink.event(say(TurnEvent::Finished(TurnResult {
            outcome,
            took_prompt: false,
            missed: Vec::new(),
        }))).await;
        return;
    }
    let _ = sink
        .event(say(TurnEvent::StepStarted { model: None }))
        .await;
    let mut state = kuvo_agents::session::VendorState::new();
    state.insert("nativeID".into(), json!("stand-native"));
    let _ = sink.save_state(state).await;
    if let Some(gate) = &words_gate {
        gate.notified().await;
    }
    let words = match mode {
        Mode::Replies => format!("on: {text}"),
        Mode::Works | Mode::Ignores => "working".into(),
        Mode::NeverStarts => unreachable!(),
    };
    let _ = sink
        .event(say(TurnEvent::TextDelta {
            kind: TextKind::Text,
            block: None,
            delta: words,
        }))
        .await;
    script.lock().unwrap().spoke += 1;
    if let Some(gate) = &words_gate {
        gate.notify_one();
    }
    let outcome = match mode {
        Mode::Replies => Outcome::Succeeded,
        Mode::Works => tokio::select! {
            _ = stopped.recv() => Outcome::Interrupted,
            outcome = released => outcome.unwrap_or(Outcome::Interrupted),
        },
        Mode::Ignores => released.await.unwrap_or(Outcome::Interrupted),
        Mode::NeverStarts => unreachable!(),
    };
    let _ = sink
        .event(say(TurnEvent::StepEnded {
            usage: None,
            finish: None,
            error: None,
        }))
        .await;
    let missed = script.lock().unwrap().missed.clone();
    let _ = sink
        .event(say(TurnEvent::Finished(TurnResult {
            outcome,
            took_prompt: true,
            missed,
        })))
        .await;
}

struct StandTurn {
    script: Shared,
    stop: mpsc::Sender<()>,
}

impl ActiveTurn for StandTurn {
    fn steer_receipt(&self, prompt: &Prompt) -> Option<SteerReceipt> {
        self.script.lock().unwrap().receipts.then(|| SteerReceipt {
            thread: "native".into(),
            turn: "turn".into(),
            message: prompt.id.clone(),
            holder: None,
        })
    }

    fn steer(&self, prompt: Prompt) -> AdapterCall<'_, Steer> {
        Box::pin(async move {
            let gate = {
                let mut script = self.script.lock().unwrap();
                script.asked += 1;
                script.gate.clone()
            };
            if let Some(gate) = gate {
                gate.notified().await;
            }
            let says = {
                let script = self.script.lock().unwrap();
                let sink = script.sink.as_ref().and_then(std::sync::Weak::upgrade);
                script.reads.filter(|_| script.steering == Steering::Takes).zip(sink)
            };
            if let Some((read, sink)) = says {
                sink.event(EventEnvelope {
                    position: None,
                    delivery: kuvo_agents::session::Delivery::Live,
                    event: TurnEvent::Message { id: prompt.id.clone(), read },
                }).await?;
            }
            let mut script = self.script.lock().unwrap();
            Ok(match script.steering {
                Steering::Takes => {
                    script.steered.push(prompt.text);
                    Steer::Accepted
                }
                Steering::InDoubt => Steer::InDoubt(SteerReceipt {
                    thread: "native".into(),
                    turn: if script.receipts { "turn".into() } else { String::new() },
                    message: prompt.id,
                    holder: None,
                }),
                Steering::TurnsAway | Steering::Never => Steer::Declined,
            })
        })
    }

    fn interrupt(&self) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            self.script.lock().unwrap().stops += 1;
            let _ = self.stop.try_send(());
            Ok(())
        })
    }

    fn leave(&self) -> AdapterCall<'_, Leave> {
        let leave = self.script.lock().unwrap().leave;
        Box::pin(async move { Ok(leave) })
    }
}

struct Case {
    _scratch: tempfile::TempDir,
    root: PathBuf,
    store: SessionStore,
    script: Shared,
    runs: SessionRuns,
    events: tokio::sync::broadcast::Receiver<InboxEvent>,
    sent: u32,
}

impl Case {
    async fn new() -> Self {
        Self::new_on(AgentKind::Codex).await
    }

    async fn new_on(kind: AgentKind) -> Self {
        Self::new_with(kind, None).await
    }

    async fn new_with(kind: AgentKind, also: Option<AgentKind>) -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().to_owned();
        let store = SessionStore::new(root.join("agents/sessions"));
        let script = script();
        script.lock().unwrap().also = also;
        let runs = start_on(&root, &store, &script, kind).await;
        Self {
            _scratch: scratch,
            root,
            store,
            script,
            events: runs.events(),
            runs,
            sent: 0,
        }
    }

    /// The resident starting again on the same conversations.
    async fn restart(&mut self) {
        self.runs = start(&self.root, &self.store, &self.script).await;
        self.events = self.runs.events();
    }

    /// The resident making way: what it leaves, read back as the next one reads it.
    async fn hands_over(&self) -> Handover {
        let left = self.runs.hand_over(Default::default()).await.unwrap();
        let file = self.root.join("run/agents-handover.json");
        left.save(&file).unwrap();
        let read = Handover::take(&file).unwrap().unwrap();
        assert_eq!(read, left);
        read
    }

    /// The next resident, with a store of its own. The one before it is given back, still there.
    async fn next(&mut self, handover: Handover) -> SessionRuns {
        self.store = SessionStore::new(self.root.join("agents/sessions"));
        let update = Update { handover: Some(handover), ..Default::default() };
        let next = start_after(&self.root, &self.store, &self.script, AgentKind::Codex, update).await;
        self.events = next.events();
        std::mem::replace(&mut self.runs, next)
    }

    /// A turn whose process went three times, waiting to start again (the longest wait), and a
    /// message behind it. The turn.
    async fn waits_to_retry(&mut self, id: &str) -> String {
        self.with(|script| script.mode = Mode::Works);
        let turn = self.send(id, "original work", Delivery::Queue).await;
        until("the original turn", || self.runs().len() == 1).await;
        self.send(id, "next message", Delivery::Queue).await;
        for exits in 1..=3 {
            until("the next attempt", || self.runs().len() == exits).await;
            self.release(Outcome::AgentExited(None));
        }
        for _ in 0..500 {
            if self.retries(id).await == 3 {
                return turn;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the third exit wasn't saved");
    }

    async fn retries(&self, id: &str) -> usize {
        let rows = self.rows(id).await;
        rows.iter().filter(|row| row["metadata"]["kuvo"]["nativeAttempt"] == true).count()
    }

    fn create(&self, id: &str) -> String {
        self.create_on(id, "codex-cli")
    }

    fn create_on(&self, id: &str, provider: &str) -> String {
        let folder = self.root.join("agents/sessions").join(id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("session.json"),
            json!({
                "id": id, "projectID": "stand", "agent": "build",
                "location": {"directory": self.root},
                "model": {"providerID": provider, "id": "one"},
                "time": {"created": 1, "updated": 1},
            })
            .to_string(),
        )
        .unwrap();
        id.to_owned()
    }

    /// As `create`, kept beside `main` as a side chat.
    fn create_side(&self, main: &str, id: &str) -> String {
        let id = self.create(id);
        let file = self.root.join("agents/sessions").join(&id).join("session.json");
        let mut header: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        header["metadata"] = json!({"kuvo": {"sideOf": main}});
        std::fs::write(file, header.to_string()).unwrap();
        id
    }

    async fn send(&mut self, id: &str, text: &str, delivery: Delivery) -> String {
        self.sent += 1;
        let message = format!("msg_test{:08}", self.sent);
        let mut input = Input::new(message.clone(), text.into(), Vec::new(), delivery);
        kuvo_store::message_origin::mark_person(&mut input.metadata, true);
        self.runs
            .prompt(id.into(), input, None)
            .await
            .unwrap();
        message
    }

    /// Another agent's report or a wake-up, as Kuvo hands it over.
    async fn hears(&mut self, id: &str, text: &str, delivery: Delivery) -> String {
        self.sent += 1;
        let message = format!("msg_test{:08}", self.sent);
        let mut input = Input::new(message.clone(), text.into(), Vec::new(), delivery);
        kuvo_store::message_origin::mark_person(&mut input.metadata, false);
        self.runs.prompt(id.into(), input, None).await.unwrap();
        message
    }

    fn with<T>(&self, read: impl FnOnce(&mut Script) -> T) -> T {
        read(&mut self.script.lock().unwrap())
    }

    fn runs(&self) -> Vec<String> {
        self.with(|script| script.runs.clone())
    }

    fn release(&self, outcome: Outcome) {
        let waiting = self.with(|script| std::mem::take(&mut script.release));
        for turn in waiting {
            let _ = turn.send(outcome.clone());
        }
    }

    async fn rows(&self, id: &str) -> Vec<Value> {
        self.store
            .message_page(id, None, 500, MessageOrder::OldestFirst)
            .await
            .unwrap()
            .map(|page| page.messages)
            .unwrap_or_default()
    }

    async fn idles(&self, id: &str) -> Vec<Value> {
        let rows = self.rows(id).await;
        rows.into_iter()
            .filter(|row| row["type"] == "idle")
            .collect()
    }

    /// The transcript can show a finished turn before the inbox has decided
    /// what goes next. Wait for the resident's decision, even on a retry that
    /// replaces a failed row and leaves the count unchanged.
    async fn settled(&mut self, id: &str, count: usize) {
        turn_idle(&mut self.events, id).await;
        assert_eq!(self.idles(id).await.len(), count, "{id} went idle");
    }

    async fn inbox(&self, id: &str) -> Vec<Input> {
        self.runs.inbox(id).await.unwrap().unwrap_or_default()
    }
}

async fn start(root: &Path, store: &SessionStore, script: &Shared) -> SessionRuns {
    start_on(root, store, script, AgentKind::Codex).await
}

async fn start_on(root: &Path, store: &SessionStore, script: &Shared, kind: AgentKind) -> SessionRuns {
    start_after(root, store, script, kind, Update::default()).await
}

async fn start_after(
    root: &Path,
    store: &SessionStore,
    script: &Shared,
    kind: AgentKind,
    update: Update,
) -> SessionRuns {
    let (runs, start) = prepare_after(root, store, script, kind, update).await;
    start(runs.notice_requests());
    runs
}

async fn prepare_after(
    root: &Path,
    store: &SessionStore,
    script: &Shared,
    kind: AgentKind,
    update: Update,
) -> (SessionRuns, impl FnOnce(kuvo_agents::session_runs::NoticeRequests)) {
    let home = kuvo_store::home::Home::new(root.to_owned()).unwrap();
    let kinds = [Some(kind), script.lock().unwrap().also];
    let factories = kinds.into_iter().flatten()
        .map(|kind| (kind, Arc::new(Stand(script.clone())) as Arc<dyn Factory>))
        .collect::<HashMap<_, _>>();
    let (agents, _) = ResidentAgents::start(Runtime::for_home(&home), factories)
        .await
        .unwrap();
    script.lock().unwrap().agents = Some(agents.clone());
    SessionRuns::prepare_with_limits(
        agents,
        store.clone(),
        root.to_owned(),
        ConfigLocation::Machine,
        update,
        Arc::new(StandLimits(script.clone())),
        String::new(),
        None,
    )
}

struct StandLimits(Shared);

impl kuvo_agents::PlanLimits for StandLimits {
    fn finished(&self, account: &str) {
        self.0.lock().unwrap().finished.push(account.to_owned());
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..500 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out: {what}");
}

fn deliveries(line: &[Input]) -> Vec<Delivery> {
    line.iter().map(|input| input.delivery).collect()
}

#[tokio::test]
async fn only_rentals_with_the_package_helper_advertise_it() {
    // Give the rental its service environment without changing other tests' sessions.
    let rental = std::env::var_os("KUVO_RENTAL_TOOLS").is_some();
    let mut case = Case::new().await;
    let id = case.create("ses_packages");
    case.send(&id, "Build the project.", Delivery::Steer).await;
    case.settled(&id, 1).await;
    let words = case.with(|script| script.instructions[0].clone());
    assert_eq!(words.contains("kuvo-install"), rental);
    if !rental {
        assert!(std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "only_rentals_with_the_package_helper_advertise_it"])
            .env("KUVO_RENTAL_TOOLS", "1")
            .status().unwrap().success());
    }
}

// An already-open agent can have cached the MCP instructions. Its next turn must
// hear the current preference, not keep the words it saw when its thread began.
#[tokio::test]
async fn a_running_conversations_next_turn_hears_the_changed_work_queue_preference() {
    let mut case = Case::new().await;
    let id = case.create("ses_preferences");
    kuvo_store::your_instructions::write(&case.root, "Keep the user's other instructions.").unwrap();
    case.send(&id, "first", Delivery::Steer).await;
    case.settled(&id, 1).await;
    kuvo_store::queue_preferences::write_use_work_queue(&case.root, false).unwrap();
    case.send(&id, "second", Delivery::Steer).await;
    case.settled(&id, 2).await;
    kuvo_store::queue_preferences::write_use_work_queue(&case.root, true).unwrap();
    case.send(&id, "third", Delivery::Steer).await;
    case.settled(&id, 3).await;
    let instructions = case.with(|script| script.instructions.clone());
    assert_eq!(instructions.len(), 3);
    let (on, off) = ("work from the Work Queue's items", "The user has turned off the Work Queue. Use it only when the user asks you to.");
    assert!(instructions[0].contains(on) && !instructions[0].contains(off));
    assert!(instructions[1].contains(off) && !instructions[1].contains(on));
    assert_eq!(instructions[0], instructions[2]);
    assert!(instructions.iter().all(|words| words.contains("Keep the user's other instructions.")));
}

// The user's opt-out is kept with this session (not the whole setup),
// appears in the prompt before the first turn, and persists until revoked.
#[tokio::test]
async fn a_user_instruction_turns_the_work_queue_off_for_this_session() {
    let mut case = Case::new().await;
    let id = case.create("ses_no_queue");
    let other = case.create("ses_other_queue");
    let bot = case.create("ses_bot_queue");
    case.store.set_instruction(&bot, "kuvo.bot", Some("You're a bot.\nDo not use the Work Queue.".into())).await.unwrap();
    let mut events = case.runs.events();
    for (session, prompt) in [
        (&id, "Please don't use the Work Queue for this session."),
        (&id, "Continue the work"),
        (&other, "Continue the work"),
        (&id, "Use the Work Queue again."),
        (&bot, "Continue the work"),
        (&other, "Please review this sample:\n```text\nDo not use the Work Queue.\n```"),
    ] {
        case.send(session, prompt, Delivery::Steer).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if matches!(events.recv().await.unwrap(), InboxEvent::Idle { session: ended } if ended == *session) {
                    break;
                }
            }
        }).await.expect("the scripted agent finished its turn");
    }
    let words = case.with(|script| script.instructions.clone());
    let disabled = "The user has asked this conversation not to use the Work Queue.";
    assert_eq!(words.len(), 6);
    assert!(words[0].contains(disabled));
    assert!(words[1].contains(disabled));
    assert!(!words[2].contains(disabled));
    assert_eq!(words[2], words[3]);
    assert!(words[4].contains(disabled));
    assert_eq!(words[2], words[5]);
}

// "a message starts at once, and one sent meanwhile waits for it"
#[tokio::test]
async fn a_message_starts_at_once_and_one_sent_meanwhile_waits_for_it() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_waits");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    case.send(&id, "second", Delivery::Steer).await;
    assert_eq!(deliveries(&case.inbox(&id).await), [Delivery::Steer]);
    case.release(Outcome::Interrupted);
    // Stopped: the one waiting stays.
    case.settled(&id, 1).await;
    assert_eq!(case.inbox(&id).await.len(), 1);
    assert_eq!(case.runs().len(), 1);
}

// "after a turn that ends on its own, the next one goes"
#[tokio::test]
async fn after_a_turn_that_ends_on_its_own_the_next_one_goes() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_next");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    case.send(&id, "second", Delivery::Steer).await;
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 2).await;
    assert_eq!(case.runs(), ["first", "second"]);
    assert!(case.inbox(&id).await.is_empty());
}

// Each turn's end is noted in this computer's list of turns' ends before it's said, with the number
// it's said with, one after another in the turns' order; a resident that starts again goes on past
// them, and reads them back. Whoever missed the saying finds each by its number (#5287). Nothing
// is written on the conversation: no number travels with it to a client, a move or a fork (#5596).
#[tokio::test]
async fn each_turns_end_is_noted_before_its_said_in_order() {
    let mut case = Case::new().await;
    let sessions = [case.create("ses_order_one"), case.create("ses_order_two")];
    let mut events = case.runs.events();
    let mut said = Vec::new();
    let noted = |case: &Case, id: &str| case.runs.turn_ends().now().last.get(id).copied();
    let on_header = |case: &Case, id: String| {
        let store = case.store.clone();
        async move {
            let header = store.read(&id).await.unwrap().unwrap().into_fields();
            header["time"].get("sequence").cloned()
        }
    };
    for (turn, id) in sessions.iter().chain(&sessions).enumerate() {
        case.send(id, &format!("turn {turn}"), Delivery::Steer).await;
        let (session, sequence) = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let event = events.recv().await.unwrap();
                if let (InboxEvent::Ended { session, .. }, Some(sequence)) = (&event, event.sequence()) {
                    break (session.clone(), sequence);
                }
            }
        })
        .await
        .expect("the turn ended");
        assert_eq!(&session, id);
        assert_eq!(noted(&case, id), Some(sequence), "noted before it was said");
        assert_eq!(on_header(&case, session).await, None, "nothing on the conversation");
        said.push(sequence);
        case.settled(id, turn / 2 + 1).await;
    }
    assert!(said.is_sorted() && said.windows(2).all(|pair| pair[0] < pair[1]), "{said:?}");
    case.restart().await;
    assert_eq!(noted(&case, &sessions[1]), Some(said[3]), "read back after a restart");
    assert!(case.runs.turn_ends().now().reach <= said[0], "reaching back to the first");
    let mut events = case.runs.events();
    case.send(&sessions[0], "after a restart", Delivery::Steer).await;
    let after = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(sequence) = events.recv().await.unwrap().sequence() {
                break sequence;
            }
        }
    })
    .await
    .expect("the turn ended");
    assert!(after > *said.last().unwrap(), "{after} after {said:?}");
    assert_eq!(noted(&case, &sessions[0]), Some(after));
}

// One conversation's header held busy (a client writing it) as its turn ends: another's end, just
// after, is said as soon as one with nothing busy, not after the busy one's wait (each wait for a
// busy conversation is a second at least; the turns' ends once waited two, and what follows an end
// one more) (#5596).
#[tokio::test(flavor = "multi_thread")]
async fn a_busy_header_holds_no_other_conversations_turn_end() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let ids = ["ses_control_end", "ses_busy_header", "ses_other_end"].map(|id| case.create(id));
    for (count, id) in ids.iter().enumerate() {
        case.send(id, id, Delivery::Steer).await;
        until("its turn", || case.runs().len() == count + 1).await;
    }
    let [control, busy, other] = ids;
    let [control_turn, busy_turn, other_turn] =
        <[_; 3]>::try_from(case.with(|script| std::mem::take(&mut script.release))).unwrap();
    let mut events = case.runs.events();
    let ended = async |events: &mut tokio::sync::broadcast::Receiver<InboxEvent>, id: &str| {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let InboxEvent::Ended { session, .. } = events.recv().await.unwrap()
                    && session == id
                {
                    break;
                }
            }
        })
        .await
        .expect("the turn ended")
    };
    let ending = std::time::Instant::now();
    let _ = control_turn.send(Outcome::Succeeded);
    ended(&mut events, &control).await;
    let unbusy = ending.elapsed();
    case.settled(&control, 1).await;
    let lock = case.root.join(format!("agents/sessions/.{busy}.lock"));
    let held = kuvo_store::locks::OwnedLock::acquire(&lock, Duration::from_secs(1)).unwrap();
    let _ = busy_turn.send(Outcome::Succeeded);
    // (Its run over: its end is under way.)
    until("the busy one's end", || !case.runs.running().contains(&busy)).await;
    let ending = std::time::Instant::now();
    let _ = other_turn.send(Outcome::Succeeded);
    ended(&mut events, &other).await;
    let took = ending.elapsed();
    eprintln!("a turn's end was said {unbusy:?} after it ended; beside a busy conversation, {took:?}");
    assert!(took < unbusy + Duration::from_millis(800), "held {took:?} by the busy header");
    // The busy one's end was said too, and noted where a look back finds it.
    let noted = case.runs.turn_ends().now().last;
    assert!(noted.contains_key(&busy) && noted.contains_key(&other), "{noted:?}");
    // Once it's free, what follows its end follows: it's idle.
    drop(held);
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let InboxEvent::Idle { session } = events.recv().await.unwrap()
                && session == busy
            {
                break;
            }
        }
    })
    .await
    .expect("the busy one went idle");
}

/// `id`'s lock, as a client writing it holds it.
fn hold(case: &Case, id: &str) -> kuvo_store::locks::OwnedLock {
    let lock = case.root.join(format!("agents/sessions/.{id}.lock"));
    kuvo_store::locks::OwnedLock::acquire(&lock, Duration::from_secs(1)).unwrap()
}

/// A message `text` (its id `msg_<text>`).
fn message(text: &str, delivery: Delivery) -> Input {
    Input::new(format!("msg_{text}"), text.into(), Vec::new(), delivery)
}

/// `call` under way: looked at once, which puts it with the resident, in the order these are made,
/// and not answered yet.
async fn under_way<F: std::future::Future + Unpin>(mut call: F) -> F {
    assert!(
        futures_util::future::poll_immediate(&mut call).await.is_none(),
        "answered before its conversation was free"
    );
    call
}

/// `call`'s answer, within ten seconds.
async fn answered<T>(call: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), call).await.expect("answered")
}

// One conversation held busy (a client writing it) as messages come for it: another's send, queued
// message and stop take no longer than with nothing held. What comes for the busy one waits for it
// off the actor; it once waited there, a second at a time, and every other conversation with it
// (#5604).
#[tokio::test(flavor = "multi_thread")]
async fn a_busy_conversation_holds_no_other_conversations_send_queue_or_stop() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let [control, busy, other] =
        ["ses_lock_control", "ses_lock_busy", "ses_lock_other"].map(|id| case.create(id));
    for (count, id) in [&control, &other].into_iter().enumerate() {
        case.send(id, "work", Delivery::Steer).await;
        until("its turn", || case.runs().len() == count + 1).await;
    }
    // A send, a queued message and a stop for `id`, whose turn runs: how long they took together.
    let commands = async |case: &mut Case, id: &str| {
        let started = std::time::Instant::now();
        case.send(id, "sent", Delivery::Steer).await;
        case.send(id, "queued", Delivery::Queue).await;
        let stopped = case.runs.interrupt(id.to_owned()).await;
        (started.elapsed(), stopped)
    };
    let (free, stopped) = answered(commands(&mut case, &control)).await;
    assert!(stopped.unwrap(), "the control's turn stopped");
    let held = hold(&case, &busy);
    // Three messages for the busy one come first.
    let runs = case.runs.clone();
    let mut waiting = Vec::new();
    for n in 0..3 {
        let input = message(&format!("busy{n}"), Delivery::Queue);
        waiting.push(under_way(Box::pin(runs.prompt(busy.clone(), input, None))).await);
    }
    let (beside, stopped) = answered(commands(&mut case, &other)).await;
    eprintln!("a send, a queued message and a stop took {free:?}; beside a busy conversation, {beside:?}");
    assert!(stopped.unwrap(), "the other's turn stopped");
    assert!(beside < free + Duration::from_millis(800), "held {beside:?} by the busy one (alone {free:?})");
    // Once it's free, each is taken, once: the first starts a turn, the others wait behind it.
    for call in &mut waiting {
        assert!(futures_util::future::poll_immediate(call).await.is_none(), "waiting while it's held");
    }
    drop(held);
    for call in waiting {
        answered(call).await.unwrap();
    }
    until("the busy one's turn", || case.runs().len() == 3).await;
    let line = case.inbox(&busy).await;
    assert_eq!(line.iter().map(|input| input.text.as_str()).collect::<Vec<_>>(), ["busy1", "busy2"]);
    assert_eq!(case.runs()[2], "busy0");
}

// Commands for a conversation another writer holds wait for it, and go once it's free in the order
// they came, those that come as it's let go of too: nothing lost, nothing twice (#5604).
#[tokio::test(flavor = "multi_thread")]
async fn commands_for_a_busy_conversation_go_in_order_once_its_free() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_lock_order");
    case.send(&id, "work", Delivery::Steer).await;
    until("its turn", || case.runs().len() == 1).await;
    let mut events = case.runs.events();
    let runs = case.runs.clone();
    let held = hold(&case, &id);
    let one = under_way(Box::pin(runs.prompt(id.clone(), message("one", Delivery::Queue), None))).await;
    let two = under_way(Box::pin(runs.prompt(id.clone(), message("two", Delivery::Queue), None))).await;
    let taken_back = under_way(Box::pin(runs.cancel_input(id.clone(), "msg_one".into(), false))).await;
    let three = under_way(Box::pin(runs.prompt(id.clone(), message("three", Delivery::Queue), None))).await;
    drop(held);
    // (Just let go of: after what waited, whether or not that has gone yet.)
    let three_back = under_way(Box::pin(runs.cancel_input(id.clone(), "msg_three".into(), false))).await;
    answered(one).await.unwrap();
    answered(two).await.unwrap();
    assert_eq!(answered(taken_back).await.unwrap(), Cancelled::Removed, "taken back after it came");
    answered(three).await.unwrap();
    assert_eq!(answered(three_back).await.unwrap(), Cancelled::Removed, "taken back after it came");
    let line = case.inbox(&id).await;
    assert_eq!(line.iter().map(|input| input.text.as_str()).collect::<Vec<_>>(), ["two"]);
    let mut told = Vec::new();
    while told.len() < 5 {
        match answered(events.recv()).await.unwrap() {
            InboxEvent::Enqueued { session, input } if session == id => told.push(format!("in {}", input.text)),
            InboxEvent::Cancelled { session, id: message } if session == id => told.push(format!("out {message}")),
            _ => {}
        }
    }
    assert_eq!(told, ["in one", "in two", "out msg_one", "in three", "out msg_three"]);
    assert!(answered(case.runs.interrupt(id.clone())).await.unwrap());
    case.settled(&id, 1).await;
}

// A Stop for a conversation another writer holds stops its turn at once: its agent is told then, not
// once the conversation is free (it once waited a second for it, then failed). What it takes back
// from the line (Send Now) waits in its place, after a message sent just before it; what follows
// the turn's end comes after: nothing starts by itself after the Stop (#5604).
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_for_a_busy_conversation_stops_its_turn_at_once() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_lock_stop");
    case.send(&id, "work", Delivery::Steer).await;
    until("its turn", || case.runs().len() == 1).await;
    // (Another agent's: the person's own would have stopped it.)
    let first = case.hears(&id, "first", Delivery::Queue).await;
    case.runs.advance_line_retry(id.clone(), first, true, false).await.unwrap();
    assert!(case.inbox(&id).await[0].send_now, "sent now");
    let mut events = case.runs.events();
    let runs = case.runs.clone();
    let held = hold(&case, &id);
    let next = under_way(Box::pin(runs.prompt(id.clone(), message("next", Delivery::Steer), None))).await;
    let stopping = std::time::Instant::now();
    let stopped = answered(case.runs.interrupt(id.clone())).await;
    eprintln!("a stop for a busy conversation answered in {:?}: {stopped:?}", stopping.elapsed());
    assert!(stopped.unwrap(), "its turn stopped");
    until("its agent told to stop", || case.with(|script| script.stops) == 1).await;
    eprintln!("its agent was told to stop {:?} after the stop was asked", stopping.elapsed());
    drop(held);
    answered(next).await.unwrap();
    answered(async {
        loop {
            if let InboxEvent::Ended { session, stopped, .. } = events.recv().await.unwrap()
                && session == id
            {
                assert!(stopped, "ended as stopped");
                break;
            }
        }
    })
    .await;
    case.settled(&id, 1).await;
    assert_eq!(case.runs(), ["work"], "nothing started after the stop");
    let line = case.inbox(&id).await;
    assert_eq!(line.iter().map(|input| input.text.as_str()).collect::<Vec<_>>(), ["first", "next"]);
    assert!(line.iter().all(|input| !input.send_now), "the stop took Send Now back");
}

// A message sent to a quiet conversation another writer holds, then a Stop: the Stop goes at once,
// and once the conversation is free the message waits in line, as after any Stop, rather than
// start a turn the Stop came after (#5604).
#[tokio::test(flavor = "multi_thread")]
async fn a_message_sent_just_before_a_stop_waits_once_its_conversation_is_free() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_lock_quiet");
    let runs = case.runs.clone();
    let held = hold(&case, &id);
    let next = under_way(Box::pin(runs.prompt(id.clone(), message("next", Delivery::Steer), None))).await;
    assert!(!answered(case.runs.interrupt(id.clone())).await.unwrap(), "nothing ran yet");
    drop(held);
    answered(next).await.unwrap();
    // (Once what waited has gone: a send after it is answered after it.)
    case.send(&id, "after", Delivery::Queue).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(case.runs().is_empty(), "nothing started: {:?}", case.runs());
    let line = case.inbox(&id).await;
    assert_eq!(line.iter().map(|input| input.text.as_str()).collect::<Vec<_>>(), ["next", "after"]);
}

// These races suspend the public Stop call after it has asked the resident to
// select a turn, but before it acts on the returned handle. All agents share
// this runtime; only the native agent is scripted.
async fn turn_started(events: &mut tokio::sync::broadcast::Receiver<InboxEvent>, id: &str) {
    let (mut started, mut step) = (false, false);
    answered(async {
        while !started || !step {
            match events.recv().await.unwrap() {
                InboxEvent::Started { session, .. } if session == id => started = true,
                InboxEvent::Told { session, told: kuvo_agents::turn_told::Told::StepStarted { .. } }
                    if session == id => step = true,
                _ => {}
            }
        }
    }).await;
}

async fn turn_idle(events: &mut tokio::sync::broadcast::Receiver<InboxEvent>, id: &str) {
    answered(async {
        loop {
            if matches!(events.recv().await.unwrap(), InboxEvent::Idle { session } if session == id) {
                break;
            }
        }
    }).await;
}

#[tokio::test]
async fn stop_as_a_turn_ends_succeeds_and_holds_what_waits() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_stop_end");
    let mut events = case.runs.events();
    case.send(&id, "work", Delivery::Steer).await;
    turn_started(&mut events, &id).await;
    case.send(&id, "waiting", Delivery::Steer).await;

    let stopping = under_way(Box::pin(case.runs.interrupt(id.clone()))).await;
    // A later request answered by the same actor proves it has selected
    // the old turn, without polling the suspended Stop again.
    let runs = case.runs.clone();
    runs.prompt(id.clone(), message("later", Delivery::Queue), None).await.unwrap();
    case.release(Outcome::Succeeded);
    turn_idle(&mut events, &id).await;

    assert!(answered(stopping).await.unwrap(), "Stop succeeded");
    assert_eq!(case.idles(&id).await[0]["outcome"], "succeeded");
    assert_eq!(case.runs(), ["work"]);
    let line = case.inbox(&id).await;
    assert_eq!(line.iter().map(|input| input.text.as_str()).collect::<Vec<_>>(), ["waiting", "later"]);
    assert!(line.iter().all(|input| !input.send_now));
    assert_eq!(case.with(|script| script.stops), 0, "no native turn left to stop");
}

#[tokio::test]
async fn a_stale_stop_does_not_touch_the_next_turn() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_stale_stop");
    let mut events = case.runs.events();
    case.send(&id, "first", Delivery::Steer).await;
    turn_started(&mut events, &id).await;

    let runs = case.runs.clone();
    let stopping = under_way(Box::pin(runs.interrupt(id.clone()))).await;
    let waiting = case.send(&id, "second", Delivery::Queue).await;
    case.release(Outcome::Succeeded);
    turn_idle(&mut events, &id).await;
    case.runs.set_delivery(id.clone(), waiting, Delivery::Steer, false).await.unwrap();
    turn_started(&mut events, &id).await;

    assert!(answered(stopping).await.unwrap(), "the old turn already ended");
    assert_eq!(case.with(|script| script.stops), 0, "the new native turn was not stopped");
    assert!(case.runs.running().contains(&id));
    case.release(Outcome::Succeeded);
    turn_idle(&mut events, &id).await;
    assert_eq!(case.runs(), ["first", "second"]);
    assert_eq!(case.idles(&id).await.iter().map(|row| row["outcome"].as_str().unwrap()).collect::<Vec<_>>(), ["succeeded", "succeeded"]);
}

// A move reads the cut immediately after pausing. The adapter's result
// and the inbox learning that the turn ended are two separate events.
#[tokio::test]
async fn a_move_pause_releases_the_turn_before_the_cut_is_read() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_moving");
    let turn = case.send(&id, "first", Delivery::Steer).await;
    until("the running turn", || case.runs.turns().get(&id) == Some(&turn)).await;
    let (_cancel, cancelled) = tokio::sync::watch::channel(false);
    let now = tokio::time::Instant::now();
    answered(case.runs.pause_for_move(&id, &turn, now, now, cancelled, || Ok(())))
        .await.unwrap();
    assert!(!case.runs.turns().contains_key(&id), "the inbox still owns the paused turn");
    assert!(case.runs.cut_for_move(&id, &turn).await.unwrap());
    assert_eq!(case.with(|script| script.stops), 1);
}

// A Stop names the turn that was on screen, and can reach its computer once the message that
// waited has begun: that one was never asked to stop. Stopped while still starting, it ended
// "interrupted" with its message out of the line, so its agent never got it.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_for_a_turn_that_ended_leaves_the_next_one_starting_or_running() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_late_stop");
    let first = case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;

    // While the next one's agent gets ready.
    let opening = Arc::new(Notify::new());
    case.with(|script| script.opening = Some(opening.clone()));
    let second = case.send(&id, "second", Delivery::Steer).await;
    assert_eq!(answered(case.runs.current_turn(id.clone())).await.unwrap(), Some(second.clone()));
    assert!(!answered(case.runs.interrupt_turns(id.clone(), vec![first.clone()])).await.unwrap(), "its own turn had ended");
    opening.notify_one();
    until("the second turn", || case.runs().len() == 2).await;

    // While it runs; and with its conversation held by another writer, where a Stop goes ahead.
    until("the second turn to be said", || case.runs.turns().get(&id) == Some(&second)).await;
    assert!(!answered(case.runs.interrupt_turns(id.clone(), vec![first.clone()])).await.unwrap());
    let held = hold(&case, &id);
    assert!(!answered(case.runs.interrupt_turns(id.clone(), vec![first])).await.unwrap());
    drop(held);
    case.release(Outcome::Succeeded);
    case.settled(&id, 2).await;
    assert_eq!(case.with(|script| script.stops), 0, "its agent was never told to stop");
    assert_eq!(case.runs(), ["first", "second"], "each message reached its agent once");
    assert_eq!(case.idles(&id).await.iter().map(|row| row["outcome"].as_str().unwrap()).collect::<Vec<_>>(), ["succeeded", "succeeded"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_for_the_turn_under_way_stops_it() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_named_stop");
    let mut events = case.runs.events();
    let turn = case.send(&id, "work", Delivery::Steer).await;
    let said = answered(async {
        loop {
            if let InboxEvent::Started { session, turn, .. } = events.recv().await.unwrap() && session == id {
                break turn;
            }
        }
    }).await;
    assert_eq!(said, turn, "a turn goes by the message that began it");
    until("its turn", || case.runs().len() == 1).await;
    assert!(answered(case.runs.interrupt_turns(id.clone(), vec![turn])).await.unwrap());
    case.settled(&id, 1).await;
    assert_eq!(case.idles(&id).await[0]["outcome"], "interrupted");
}

// "Stop holds what waits; steering it starts it"
#[tokio::test]
async fn stop_holds_what_waits_and_steering_it_starts_it() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_stop");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let waiting = case.send(&id, "second", Delivery::Steer).await;
    assert!(case.runs.interrupt(id.clone()).await.unwrap());
    case.settled(&id, 1).await;
    assert_eq!(case.idles(&id).await[0]["outcome"], "interrupted");
    assert_eq!(case.runs().len(), 1);
    case.with(|script| script.mode = Mode::Replies);
    case.runs
        .set_delivery(id.clone(), waiting, Delivery::Steer, false)
        .await
        .unwrap();
    case.settled(&id, 2).await;
    assert_eq!(case.runs(), ["first", "second"]);
}

// Steering says whether the message begins a turn, for the box to let the rest of a held queue go:
// not where the turn under way goes on, but while a stopped one still ends it does.
#[tokio::test]
async fn steering_says_whether_the_turn_under_way_goes_on_or_is_being_stopped() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_steer_begins");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let joins = case.send(&id, "second", Delivery::Queue).await;
    let begins = case.send(&id, "third", Delivery::Queue).await;
    assert!(!case.runs.advance_line(id.clone(), joins, false).await.unwrap(), "its turn goes on");
    assert!(case.runs.interrupt(id.clone()).await.unwrap());
    assert!(case.runs.advance_line(id.clone(), begins, false).await.unwrap(), "its turn was stopped");
}

// A turn whose agent still gets ready goes on too, and takes the message in; one stopped meanwhile
// doesn't.
#[tokio::test(flavor = "multi_thread")]
async fn steering_into_a_turn_still_starting_begins_none_unless_it_was_stopped() {
    let mut case = Case::new().await;
    let opening = Arc::new(Notify::new());
    case.with(|script| {
        script.mode = Mode::Works;
        script.opening = Some(opening.clone());
    });
    let id = case.create("ses_steer_starting");
    case.send(&id, "first", Delivery::Steer).await;
    let joins = case.send(&id, "second", Delivery::Queue).await;
    let begins = case.send(&id, "third", Delivery::Queue).await;
    assert!(!answered(case.runs.advance_line(id.clone(), joins, false)).await.unwrap(), "its turn goes on");
    assert!(answered(case.runs.interrupt(id.clone())).await.unwrap());
    assert!(answered(case.runs.advance_line(id.clone(), begins, false)).await.unwrap(), "its turn was stopped");
    opening.notify_one();
}

// "Send Now: the message you picked goes next, not the first in line"
#[tokio::test]
async fn send_now_starts_the_message_you_picked_then_the_rest_in_line() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_now");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    case.send(&id, "second", Delivery::Steer).await;
    let picked = case.send(&id, "third", Delivery::Steer).await;
    case.with(|script| script.mode = Mode::Replies);
    case.runs
        .advance_line(id.clone(), picked, true)
        .await
        .unwrap();
    case.settled(&id, 3).await;
    assert_eq!(case.runs(), ["first", "third", "second"]);
    assert_eq!(case.rows(&id).await.iter().find(|row| row["type"] == "idle").unwrap()["reason"], "superseded");
    assert!(case.inbox(&id).await.is_empty());
}

// A selected, durable send is not delivered merely because its adapter
// handed back a turn controller. The start deadline doesn't depend on the
// agent eventually producing an event, and doesn't resend an uncertain input.
#[tokio::test]
async fn a_handoff_that_never_starts_fails_and_can_be_sent_again() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::NeverStarts);
    let session = case.create("ses_never_starts");
    let mut input = Input::new("msg_neverStarts".into(), "Wake up".into(), vec![], Delivery::Steer);
    input.metadata = json!({"kuvo":{"wake":{"occurrence":"wake_test"}}}).as_object().cloned();
    let mut events = case.runs.events();
    case.runs.prompt(session.clone(), input.clone(), None).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(events.recv().await.unwrap(), InboxEvent::Started { session: id, .. } if id == session) { break; }
        }
    }).await.unwrap();
    until("the adapter received the message", || case.runs().len() == 1).await;
    assert_eq!(case.inbox(&session).await.len(), 1);
    // A repeated Send Now must not fail to save the queue or submit twice.
    case.runs.advance_line(session.clone(), input.id.clone(), true).await.unwrap();
    assert_eq!(case.runs(), ["Wake up"]);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(181)).await;
    tokio::time::resume();
    case.settled(&session, 1).await;
    let failed = case.idles(&session).await;
    assert_eq!(failed[0]["outcome"], "failed");
    assert_eq!(failed[0]["error"]["message"], "Codex didn't start. Try again.");
    assert_eq!(case.inbox(&session).await[0].id, input.id);
    assert_eq!(case.runs(), ["Wake up"], "no unconfirmed automatic resend");
    case.with(|script| script.mode = Mode::Replies);
    case.runs.advance_line(session.clone(), input.id.clone(), true).await.unwrap();
    until("the retry reached the agent", || case.runs().len() == 2).await;
    case.settled(&session, 1).await;
    assert_eq!(case.runs(), ["Wake up", "Wake up"]);
    assert_eq!(case.rows(&session).await.iter().filter(|row| row["id"] == input.id).count(), 1);
    assert_eq!(case.idles(&session).await[0]["outcome"], "succeeded");
    assert!(case.inbox(&session).await.is_empty());
}

#[tokio::test]
async fn send_now_of_another_message_waits_for_a_silent_handoffs_deadline() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::NeverStarts);
    let session = case.create("ses_next_after_stall");
    let mut input = Input::new("msg_stall".into(), "Wake up".into(), vec![], Delivery::Steer);
    input.send_now = true;
    case.runs.prompt(session.clone(), input.clone(), None).await.unwrap();
    until("the adapter received the first message", || case.runs().len() == 1).await;
    let next = Input::new("msg_next".into(), "The user speaks".into(), vec![], Delivery::Queue);
    case.runs.prompt(session.clone(), next.clone(), None).await.unwrap();
    case.runs.advance_line(session.clone(), next.id.clone(), true).await.unwrap();
    assert_eq!(case.runs(), ["Wake up"]);
    case.with(|script| script.mode = Mode::Replies);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(181)).await;
    tokio::time::resume();
    case.settled(&session, 2).await;
    assert_eq!(case.runs(), ["Wake up", "The user speaks"]);
    assert_eq!(case.idles(&session).await.iter().map(|row| row["outcome"].as_str().unwrap()).collect::<Vec<_>>(), ["failed", "succeeded"]);
    assert_eq!(case.inbox(&session).await.iter().map(|row| &row.id).collect::<Vec<_>>(), [&input.id]);
}

#[tokio::test]
async fn a_handoff_deadline_never_stops_a_turn_that_has_started() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let session = case.create("ses_long_started_turn");
    let mut input = Input::new("msg_started".into(), "Long work".into(), vec![], Delivery::Steer);
    input.send_now = true;
    let mut events = case.runs.events();
    case.runs.prompt(session.clone(), input.clone(), None).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(events.recv().await.unwrap(), InboxEvent::Delivered { session: id, id: message, .. } if id == session && message == input.id) { break; }
        }
    }).await.unwrap();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(251)).await;
    tokio::time::resume();
    assert!(case.runs.running().contains(&session));
    assert_eq!(case.with(|script| script.stops), 0);
    case.release(Outcome::Succeeded);
    case.settled(&session, 1).await;
    assert_eq!(case.idles(&session).await[0]["outcome"], "succeeded");
}

// A bot busy with a turn: news of its sessions queues up, then the user writes. The user's
// message waits ahead of that news, not behind it, and goes first once the turn ends; the news
// keeps its own order after it (#5632).
#[tokio::test]
async fn the_users_message_goes_ahead_of_queued_session_news() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_bot_news");
    case.send(&id, "busy", Delivery::Steer).await;
    until("the bot's turn", || case.runs().len() == 1).await;
    for (news, session) in [("news one", "ses_a"), ("news two", "ses_b")] {
        let mut input = message(news, Delivery::Queue);
        let note = json!({ "kuvo": { "note": { "from": "Its sessions", "line": news, "sessions": [session] } } });
        input.metadata = note.as_object().cloned();
        case.runs.prompt(id.clone(), input, None).await.unwrap();
    }
    case.send(&id, "from the user", Delivery::Queue).await;
    let line: Vec<String> = case.inbox(&id).await.into_iter().map(|input| input.text).collect();
    assert_eq!(line, ["from the user", "news one", "news two"]);
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 4).await;
    assert_eq!(case.runs(), ["busy", "from the user", "news one", "news two"]);
}

// "a queued message while nothing runs goes at once, as the engine's do;
// behind others held, it waits"
#[tokio::test]
async fn a_queued_message_goes_at_once_when_nothing_runs_but_waits_behind_held_ones() {
    let mut case = Case::new().await;
    let id = case.create("ses_queued");
    case.send(&id, "now", Delivery::Queue).await;
    case.settled(&id, 1).await;
    assert_eq!(case.runs().len(), 1);
    case.with(|script| script.mode = Mode::Works);
    case.send(&id, "working", Delivery::Steer).await;
    until("the second turn", || case.runs().len() == 2).await;
    let held = case.send(&id, "held", Delivery::Queue).await;
    case.runs.interrupt(id.clone()).await.unwrap();
    case.settled(&id, 2).await;
    // Held after the Stop: one queued behind it waits too, until a nudge.
    case.send(&id, "behind", Delivery::Queue).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(case.runs().len(), 2);
    case.with(|script| script.mode = Mode::Replies);
    case.runs
        .set_delivery(id.clone(), held, Delivery::Steer, false)
        .await
        .unwrap();
    case.settled(&id, 4).await;
    assert_eq!(case.runs(), ["now", "working", "held", "behind"]);
}

// "after an error, nothing more starts on its own"
#[tokio::test]
async fn after_an_error_nothing_more_starts_on_its_own() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_error");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    case.send(&id, "second", Delivery::Steer).await;
    case.release(Outcome::Failed(TurnError {
        kind: "agent".into(),
        message: "broke".into(),
        status: None,
        limit: None,
    }));
    case.settled(&id, 1).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(case.runs().len(), 1);
    assert_eq!(case.idles(&id).await[0]["error"]["message"], "broke");
}

// "an agent that couldn't start fails the message, and the next starts it again"
#[tokio::test]
async fn a_signed_out_letter_has_its_refusal_when_delivery_is_reported() {
    let case = Case::new_on(AgentKind::Claude).await;
    case.with(|script| script.signed_out = true);
    let id = case.create_on("ses_helper", "claude-code");
    let mut events = case.runs.events();
    let mut input = Input::new("msg_letter".into(), "work".into(), vec![], Delivery::Queue);
    input.metadata = json!({"kuvo":{"parts":{"mail":{"session":"ses_sender","name":"sender"},"words":"work"}}}).as_object().cloned();
    case.runs.prompt(id.clone(), input, None).await.unwrap();
    answered(async {
        loop {
            let event = events.recv().await.unwrap();
            if let InboxEvent::Delivered { .. } = &event {
                let (_, _, data) = event.engine_words();
                assert_eq!(data["message"]["metadata"]["kuvo"]["parts"]["mail"]["session"], "ses_sender");
                let after = data["inboxID"].as_str().unwrap().to_owned();
                let page = case.store.message_page(&id, Some(after), 1, MessageOrder::OldestFirst).await.unwrap().unwrap();
                assert_eq!(page.messages[0]["error"]["type"], "signin");
                break;
            }
        }
    }).await;
    assert!(case.runs().is_empty());
}

#[tokio::test]
async fn an_agent_that_cannot_start_fails_the_message_and_the_next_starts_again() {
    let mut case = Case::new().await;
    case.with(|script| script.fails_to_open = true);
    let id = case.create("ses_broken");
    let mut events = case.runs.events();
    let first = case.send(&id, "first", Delivery::Steer).await;
    // The failure row can be visible while the inbox is still starting the turn.
    // A message queued then would wait for an explicit resume after the error.
    turn_idle(&mut events, &id).await;
    let rows = case.rows(&id).await;
    assert_eq!(rows[0]["id"], first.as_str());
    let failed = rows.last().unwrap();
    assert_eq!(failed["outcome"], "failed");
    assert_eq!(failed["error"]["type"], "agent");

    case.with(|script| script.fails_to_open = false);
    let second = case.send(&id, "second", Delivery::Steer).await;
    turn_idle(&mut events, &id).await;
    let turns = case.with(|script| script.turns.clone());
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].0, second);
    let ends = case.idles(&id).await;
    assert_eq!(ends.len(), 2);
    assert_eq!(ends[1]["outcome"], "succeeded");
}

// "a message sent twice goes once"
#[tokio::test]
async fn a_message_sent_twice_goes_once() {
    let mut case = Case::new().await;
    let id = case.create("ses_twice");
    for _ in 0..2 {
        case.runs
            .prompt(
                id.clone(),
                Input::new(
                    "msg_twice0000001".into(),
                    "hi".into(),
                    Vec::new(),
                    Delivery::Steer,
                ),
                None,
            )
            .await
            .unwrap();
    }
    case.settled(&id, 1).await;
    case.runs
        .prompt(
            id.clone(),
            Input::new(
                "msg_twice0000001".into(),
                "hi".into(),
                Vec::new(),
                Delivery::Steer,
            ),
            None,
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(case.runs().len(), 1);
}

// "a message's metadata stays with it, waiting and sent"
#[tokio::test]
async fn a_messages_metadata_stays_with_it_waiting_and_sent() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let mut events = case.runs.events();
    let id = case.create("ses_marked");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let metadata = json!({"kuvo": {"note": {"from": "Goal", "line": "Goal started"}}});
    let mut marked = Input::new(
        "msg_marked000001".into(),
        "[Goal started] Work through it now.".into(),
        Vec::new(),
        Delivery::Steer,
    );
    marked.metadata = metadata.as_object().cloned();
    case.runs.prompt(id.clone(), marked, None).await.unwrap();
    // (It didn't say it's the person's, so it isn't.)
    let metadata = json!({"kuvo": {"note": {"from": "Goal", "line": "Goal started"}, "person": false}});
    let listed = case.inbox(&id).await[0].listed(&id);
    assert_eq!(listed["payload"]["metadata"], metadata);
    let enqueued = loop {
        match events.recv().await.unwrap() {
            InboxEvent::Enqueued { input, .. } if input.id == "msg_marked000001" => break *input,
            _ => {}
        }
    };
    assert_eq!(enqueued.item().1["metadata"], metadata);
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Interrupted);
    case.settled(&id, 1).await;
    case.runs
        .set_delivery(
            id.clone(),
            "msg_marked000001".into(),
            Delivery::Steer,
            false,
        )
        .await
        .unwrap();
    case.settled(&id, 2).await;
    assert_eq!(
        case.runs(),
        ["first", "[Goal started] Work through it now."]
    );
    let rows = case.rows(&id).await;
    let row = rows
        .iter()
        .find(|row| row["id"] == "msg_marked000001")
        .unwrap();
    assert_eq!(row["type"], "user");
    assert_eq!(row["metadata"], metadata);
}

// "what waits outlasts the bridge"; "a prompt receipt requires the accepted
// message ID"
#[tokio::test]
async fn what_waits_outlasts_the_resident_and_is_confirmed_by_its_id() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_outlasts");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let waiting = case.send(&id, "second", Delivery::Steer).await;
    assert!(
        !case
            .runs
            .confirm_prompt(id.clone(), "msg_Unknown".into())
            .await
            .unwrap()
    );
    assert!(
        case.runs
            .confirm_prompt(id.clone(), waiting.clone())
            .await
            .unwrap()
    );
    case.restart().await;
    let line = case.inbox(&id).await;
    assert_eq!(line.len(), 1);
    assert_eq!(line[0].text, "second");
    assert_eq!(line[0].id, waiting);
    // The requested next-step delivery is durable, not downgraded to after-turn.
    assert_eq!(line[0].delivery, Delivery::Steer);
}

// "a message sent while a session is being deleted starts nothing";
// "deleting a session starts nothing that waited"
#[tokio::test]
async fn deleting_a_session_starts_nothing_that_waited_or_came_late() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_deleted");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    case.send(&id, "second", Delivery::Steer).await;
    assert!(case.runs.delete(id.clone()).await.unwrap());
    let late = case
        .runs
        .prompt(
            id.clone(),
            Input::new(
                "msg_late00000001".into(),
                "late".into(),
                Vec::new(),
                Delivery::Steer,
            ),
            None,
        )
        .await;
    assert_eq!(late.unwrap_err().kind(), std::io::ErrorKind::NotFound);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(case.runs().len(), 1);
    assert!(!case.runs.running().contains(&id));
    assert!(case.store.read(&id).await.unwrap().is_none());
}

// "a message for an agent that takes one partway goes into its turn at once"
#[tokio::test]
async fn a_message_for_an_agent_that_takes_one_partway_goes_into_its_turn() {
    let mut case = Case::new().await;
    case.with(|script| {
        script.mode = Mode::Works;
        script.steering = Steering::Takes;
    });
    let id = case.create("ses_steer");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let steered = case.send(&id, "also this", Delivery::Steer).await;
    until("the steer", || {
        case.with(|script| script.steered.len()) == 1
    })
    .await;
    let mut tries = 0;
    while !case.inbox(&id).await.is_empty() {
        tries += 1;
        assert!(tries < 100);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        case.rows(&id)
            .await
            .iter()
            .any(|row| row["id"] == steered.as_str())
    );
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert_eq!(case.runs(), ["first"]);
}

// "Steer on one queued: it goes into the turn under way, not after it"
#[tokio::test]
async fn steer_on_one_queued_puts_it_into_the_turn_under_way() {
    let mut case = Case::new().await;
    case.with(|script| {
        script.mode = Mode::Works;
        script.steering = Steering::Takes;
    });
    let id = case.create("ses_into");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let queued = case.send(&id, "later", Delivery::Queue).await;
    assert_eq!(deliveries(&case.inbox(&id).await), [Delivery::Queue]);
    case.runs
        .set_delivery(id.clone(), queued, Delivery::Steer, true)
        .await
        .unwrap();
    until("the steer", || {
        case.with(|script| script.steered.clone()) == ["later"]
    })
    .await;
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert_eq!(case.runs(), ["first"]);
}

// "Steer on one queued, for an agent that can't take one partway: it goes
// next, after the turn"
#[tokio::test]
async fn steer_for_an_agent_that_cannot_take_one_partway_goes_after_the_turn() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_after");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let queued = case.send(&id, "later", Delivery::Queue).await;
    case.runs
        .set_delivery(id.clone(), queued, Delivery::Steer, true)
        .await
        .unwrap();
    assert_eq!(deliveries(&case.inbox(&id).await), [Delivery::Steer]);
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 2).await;
    assert_eq!(case.runs(), ["first", "later"]);
}

// "a text file sent partway goes in the message, as for one that starts a turn"
#[tokio::test]
async fn a_text_file_sent_partway_goes_in_the_message() {
    let mut case = Case::new().await;
    case.with(|script| {
        script.mode = Mode::Works;
        script.steering = Steering::Takes;
    });
    let id = case.create("ses_file");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let notes = case.root.join("notes.txt");
    std::fs::write(&notes, "the notes").unwrap();
    let uri = url::Url::from_file_path(&notes).unwrap().to_string();
    case.runs
        .prompt(
            id.clone(),
            Input::new(
                "msg_file00000001".into(),
                "read this".into(),
                vec![json!({"uri": uri})],
                Delivery::Steer,
            ),
            None,
        )
        .await
        .unwrap();
    until("the steer", || {
        case.with(|script| script.steered.len()) == 1
    })
    .await;
    assert_eq!(
        case.with(|script| script.steered[0].clone()),
        format!(
            "read this\n\n<file path=\"{}\">\nthe notes\n</file>",
            notes.display()
        )
    );
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    let rows = case.rows(&id).await;
    let row = rows
        .iter()
        .find(|row| row["id"] == "msg_file00000001")
        .unwrap();
    assert_eq!(row["text"], "read this");
}

// "one cancelled while the agent takes it is sent all the same; one it turns
// away is cancelled"
#[tokio::test]
async fn one_cancelled_while_handed_is_sent_if_taken_and_cancelled_if_turned_away() {
    let mut case = Case::new().await;
    let gate = Arc::new(Notify::new());
    case.with(|script| {
        script.mode = Mode::Works;
        script.steering = Steering::Takes;
        script.gate = Some(gate.clone());
    });
    let id = case.create("ses_cancel");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let taken = case.send(&id, "taken", Delivery::Steer).await;
    // Busy also covers preparing the durable receipt, before the agent was
    // ever asked. Wait for the actual handoff so this checks cancellation
    // during the agent's pending answer, not before the handoff.
    until("the first handoff", || case.with(|script| script.asked) == 1).await;
    assert_eq!(
        case.runs
            .cancel_input(id.clone(), taken.clone(), true)
            .await
            .unwrap(),
        Cancelled::Busy
    );
    gate.notify_one();
    until("the steer", || {
        case.with(|script| script.steered.len()) == 1
    })
    .await;
    case.with(|script| script.steering = Steering::TurnsAway);
    let refused = case.send(&id, "refused", Delivery::Steer).await;
    until("the second handoff", || case.with(|script| script.asked) == 2).await;
    assert_eq!(
        case.runs
            .cancel_input(id.clone(), refused, true)
            .await
            .unwrap(),
        Cancelled::Busy
    );
    gate.notify_one();
    let mut tries = 0;
    while !case.inbox(&id).await.is_empty() {
        tries += 1;
        assert!(tries < 100, "the turned-away message stayed");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        case.rows(&id)
            .await
            .iter()
            .any(|row| row["id"] == taken.as_str())
    );
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert_eq!(case.runs(), ["first"]);
}

// "one it turns away waits for the turn to end"
#[tokio::test]
async fn one_it_turns_away_waits_for_the_turn_to_end() {
    let mut case = Case::new().await;
    case.with(|script| {
        script.mode = Mode::Works;
        script.steering = Steering::TurnsAway;
    });
    let id = case.create("ses_away");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    case.send(&id, "after", Delivery::Steer).await;
    let mut tries = 0;
    while deliveries(&case.inbox(&id).await) != [Delivery::Queue] {
        tries += 1;
        assert!(tries < 100, "the turned-away message wasn't queued");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 2).await;
    assert_eq!(case.runs(), ["first", "after"]);
}

/// Until what waits for `id` is as `wanted` says.
async fn line_until(case: &Case, id: &str, what: &str, wanted: impl Fn(&[Input]) -> bool) {
    for _ in 0..500 {
        if wanted(&case.inbox(id).await) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out: {what}");
}

/// A turn that waits to be released, `first` under way, and a message being handed to it that
/// waits at `gate` for its answer.
async fn handing(
    case: &mut Case,
    id: &str,
    steering: Steering,
    text: &str,
) -> (Arc<Notify>, String) {
    let gate = Arc::new(Notify::new());
    case.with(|script| {
        script.mode = Mode::Ignores;
        script.steering = steering;
        script.gate = Some(gate.clone());
    });
    case.send(id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let handed = case.send(id, text, Delivery::Steer).await;
    until("the handoff", || case.with(|script| script.asked) == 1).await;
    (gate, handed)
}

// "one taken just as its turn ends goes once, not again as a turn of its own"
#[tokio::test]
async fn one_taken_just_as_its_turn_ends_goes_once() {
    let mut case = Case::new().await;
    let id = case.create("ses_lastsec");
    let (gate, late) = handing(&mut case, &id, Steering::Takes, "one more thing").await;
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    gate.notify_one();
    line_until(&case, &id, "the handoff settled", |line| line.is_empty()).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let rows = case.rows(&id).await;
    assert_eq!(
        rows.iter().filter(|row| row["id"] == late.as_str()).count(),
        1
    );
    assert_eq!(case.runs(), ["first"]);
}

// "Stop and resume while a message is being handed to the turn: one the agent
// turns away goes next"
#[tokio::test]
async fn stop_and_resume_while_handing_one_turned_away_after_goes_next() {
    let mut case = Case::new().await;
    let id = case.create("ses_resume1");
    let (gate, _) = handing(&mut case, &id, Steering::TurnsAway, "do this instead").await;
    let runs = case.runs.clone();
    let stopping = tokio::spawn({
        let id = id.clone();
        async move { runs.interrupt_and(id, true).await }
    });
    case.with(|script| {
        script.mode = Mode::Replies;
        script.gate = None;
    });
    until("the stop", || case.with(|script| script.stops) == 1).await;
    case.release(Outcome::Interrupted);
    assert!(stopping.await.unwrap().unwrap());
    case.settled(&id, 1).await;
    assert_eq!(case.runs(), ["first"]);
    gate.notify_one();
    case.settled(&id, 2).await;
    assert_eq!(case.runs(), ["first", "do this instead"]);
    assert!(case.inbox(&id).await.is_empty());
}

// "Stop and resume while a message is being handed to the turn: one the agent
// turns away as the turn stops goes next"
#[tokio::test]
async fn stop_and_resume_while_handing_one_turned_away_as_it_stops_goes_next() {
    let mut case = Case::new().await;
    let id = case.create("ses_resume2");
    let (gate, _) = handing(&mut case, &id, Steering::TurnsAway, "do this instead").await;
    let runs = case.runs.clone();
    let stopping = tokio::spawn({
        let id = id.clone();
        async move { runs.interrupt_and(id, true).await }
    });
    case.with(|script| {
        script.mode = Mode::Replies;
        script.gate = None;
    });
    gate.notify_one();
    line_until(&case, &id, "turned away", |line| line.len() == 1).await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(case.runs(), ["first"]);
    until("the stop", || case.with(|script| script.stops) == 1).await;
    case.release(Outcome::Interrupted);
    assert!(stopping.await.unwrap().unwrap());
    case.settled(&id, 2).await;
    assert_eq!(case.runs(), ["first", "do this instead"]);
    assert!(case.inbox(&id).await.is_empty());
}

// "Stop while a message is being handed to the turn: one the agent turns away
// waits, and Send Now on another starts that one"
#[tokio::test]
async fn stop_while_handing_one_turned_away_waits_and_send_now_starts_another() {
    let mut case = Case::new().await;
    let id = case.create("ses_stophand");
    let (gate, _) = handing(&mut case, &id, Steering::TurnsAway, "turned away").await;
    let runs = case.runs.clone();
    let stopping = tokio::spawn({
        let id = id.clone();
        async move { runs.interrupt(id).await }
    });
    case.with(|script| {
        script.mode = Mode::Replies;
        script.gate = None;
    });
    gate.notify_one();
    until("the stop", || case.with(|script| script.stops) == 1).await;
    case.release(Outcome::Interrupted);
    assert!(stopping.await.unwrap().unwrap());
    case.settled(&id, 1).await;
    line_until(&case, &id, "turned away, queued", |line| {
        line.len() == 1 && line[0].delivery == Delivery::Queue
    })
    .await;
    case.with(|script| script.mode = Mode::Works);
    let picked = case.send(&id, "picked", Delivery::Queue).await;
    case.runs
        .set_delivery(id.clone(), picked, Delivery::Steer, false)
        .await
        .unwrap();
    until("the picked one", || case.runs().len() == 2).await;
    assert_eq!(case.runs(), ["first", "picked"]);
    let line = case.inbox(&id).await;
    assert_eq!(line.len(), 1);
    assert_eq!(line[0].text, "turned away");
    // (Then, after a turn that ends on its own, what waited goes.)
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 3).await;
    assert_eq!(case.runs(), ["first", "picked", "turned away"]);
}

// "Send Now for a message you then cancel as it's handed starts nothing later"
// (its first half: the agent carrying on by itself after it is Claude Code's
// and the ACP agents', 4.4 and 4.5)
#[tokio::test]
async fn send_now_for_one_cancelled_as_its_handed_starts_nothing_later() {
    let mut case = Case::new().await;
    let id = case.create("ses_nevermind");
    let (gate, handed) = handing(&mut case, &id, Steering::TurnsAway, "never mind").await;
    let runs = case.runs.clone();
    let stopping = tokio::spawn({
        let id = id.clone();
        async move { runs.interrupt_and(id, true).await }
    });
    case.with(|script| {
        script.mode = Mode::Replies;
        script.gate = None;
    });
    until("the stop", || case.with(|script| script.stops) == 1).await;
    case.release(Outcome::Interrupted);
    assert!(stopping.await.unwrap().unwrap());
    case.settled(&id, 1).await;
    assert_eq!(
        case.runs
            .cancel_input(id.clone(), handed, true)
            .await
            .unwrap(),
        Cancelled::Busy
    );
    gate.notify_one();
    line_until(&case, &id, "cancelled", |line| line.is_empty()).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(case.runs(), ["first"]);
}

// Codex's uncertain handoff: its receipt is saved before it's sent, nothing
// else in line overtakes it, and it's settled from the agent's conversation,
// never sent again.
#[tokio::test]
async fn an_uncertain_handoff_is_settled_by_its_receipt_never_sent_again() {
    let mut case = Case::new().await;
    case.with(|script| {
        script.mode = Mode::Works;
        script.steering = Steering::InDoubt;
        script.receipts = true;
    });
    let id = case.create("ses_doubt");
    case.send(&id, "first", Delivery::Steer).await;
    turn_started(&mut case.events, &id).await;
    let doubtful = case.send(&id, "maybe", Delivery::Steer).await;
    until("the handoff", || case.with(|script| script.asked) == 1).await;
    let saved = case.inbox(&id).await[0].steer_receipt.clone().unwrap();
    assert_eq!(saved.provider, "codex-cli");
    assert_eq!(saved.receipt.message, doubtful);
    assert_eq!(
        case.runs
            .cancel_input(id.clone(), doubtful.clone(), true)
            .await
            .unwrap(),
        Cancelled::Busy
    );
    let refused = case
        .runs
        .set_delivery(id.clone(), doubtful.clone(), Delivery::Queue, false)
        .await
        .unwrap_err();
    assert_eq!(
        refused.to_string(),
        "The agent may have that message already."
    );
    // The turn ends: the uncertain one doesn't go as a turn of its own.
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert_eq!(case.runs(), ["first"]);
    // The agent's conversation shows it took it.
    case.with(|script| script.resolve = Some(true));
    let mut tries = 0;
    while !case.inbox(&id).await.is_empty() {
        tries += 1;
        assert!(tries < 300, "the uncertain message wasn't settled");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let rows = case.rows(&id).await;
    assert_eq!(
        rows.iter()
            .filter(|row| row["id"] == doubtful.as_str())
            .count(),
        1
    );
    assert_eq!(case.runs(), ["first"]);
    let saved: Value = serde_json::from_slice(
        &std::fs::read(
            case.root
                .join("agents/sessions")
                .join(&id)
                .join("agent.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        saved["threads"]["codex-cli"]["seenSteers"],
        json!([doubtful])
    );
}

// The same, where the agent's conversation shows it never took it: it goes
// next, once, as a turn of its own; and one restarted resident settles one
// left uncertain by the one before.
#[tokio::test]
async fn an_uncertain_handoff_the_agent_never_took_goes_next_also_after_a_restart() {
    let mut case = Case::new().await;
    case.with(|script| {
        script.mode = Mode::Works;
        script.steering = Steering::InDoubt;
        script.receipts = true;
    });
    let id = case.create("ses_missed");
    let first = case.send(&id, "first", Delivery::Steer).await;
    turn_started(&mut case.events, &id).await;
    let missed = case.send(&id, "maybe", Delivery::Steer).await;
    // The receipt is saved before the agent is asked.
    until("the handoff", || case.with(|script| script.asked) == 1).await;
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert_eq!(case.idles(&id).await[0]["outcome"], "succeeded");
    let waiting = case.inbox(&id).await;
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].steer_receipt.as_ref().unwrap().receipt.message, missed);

    // A receipt check already in flight can outlive the old SessionRuns.
    // Only the new resident should hear the agent's answer.
    let mut previous = case.runs.events();
    case.restart().await;
    answered(async {
        while !matches!(previous.recv().await, Err(tokio::sync::broadcast::error::RecvError::Closed)) {}
    }).await;
    case.with(|script| script.resolve = Some(false));
    case.settled(&id, 2).await;
    let turns = case.with(|script| script.turns.clone());
    assert_eq!(turns.iter().map(|(id, _)| id).collect::<Vec<_>>(), [&first, &missed]);
    assert!(case.idles(&id).await.iter().all(|row| row["outcome"] == "succeeded"));
    assert_eq!(case.runs(), ["first", "maybe"]);
    assert!(case.inbox(&id).await.is_empty());
}

// "a late POST for this attempt can't arrive after a successful Delete":
// a cancelled handoff refuses its message; a new token (Undo) goes.
#[tokio::test]
async fn a_cancelled_handoff_refuses_its_late_message() {
    let mut case = Case::new().await;
    let id = case.create("ses_handoff");
    let token = "6f9619ff-8b86-d011-b42d-00cf4fc964ff".to_owned();
    assert!(
        case.runs
            .cancel_handoff(id.clone(), "msg_late00000001".into(), token.clone())
            .await
            .unwrap()
    );
    let late = case
        .runs
        .prompt(
            id.clone(),
            Input::new(
                "msg_late00000001".into(),
                "late".into(),
                Vec::new(),
                Delivery::Steer,
            ),
            Some(token),
        )
        .await
        .unwrap_err();
    assert_eq!(late.to_string(), "That handoff was cancelled.");
    case.runs
        .prompt(
            id.clone(),
            Input::new(
                "msg_late00000001".into(),
                "again".into(),
                Vec::new(),
                Delivery::Steer,
            ),
            Some("0f9619ff-8b86-d011-b42d-00cf4fc964ff".into()),
        )
        .await
        .unwrap();
    case.settled(&id, 1).await;
    assert_eq!(case.runs(), ["again"]);
    // Once it has the message, the handoff can't be cancelled.
    assert!(
        !case
            .runs
            .cancel_handoff(
                id,
                "msg_late00000001".into(),
                "1f9619ff-8b86-d011-b42d-00cf4fc964ff".into()
            )
            .await
            .unwrap()
    );
}

// "an agent that doesn't stop is given up on"; bab62eb80: deleting a
// conversation while its agent winds down never writes its transcript again.
#[tokio::test]
async fn deleting_gives_up_on_an_agent_that_wont_stop_and_its_late_finish_writes_nothing() {
    let mut case = Case::new().await;
    case.runs = case
        .runs
        .clone()
        .with_stop_grace(Duration::from_millis(100));
    case.with(|script| script.mode = Mode::Ignores);
    let id = case.create("ses_stubborn");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let deleted = tokio::time::timeout(Duration::from_secs(5), case.runs.delete(id.clone()))
        .await
        .expect("deleting waits only the grace for the turn");
    assert!(deleted.unwrap());
    case.release(Outcome::Succeeded);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!case.root.join("agents/sessions").join(&id).exists());
}

fn edit(text: &str, revision: u32) -> LineEdit {
    LineEdit { revision, text: text.into(), files: Vec::new(), metadata: None }
}

// A queued message edited while it waits keeps its id and its place, goes once, as edited; an
// edit named for an older revision is refused with the revision it has now.
#[tokio::test]
async fn a_message_edited_while_it_waits_keeps_its_place_and_goes_once_as_edited() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_edit");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let a = case.send(&id, "a", Delivery::Queue).await;
    let b = case.send(&id, "b", Delivery::Queue).await;
    let c = case.send(&id, "c", Delivery::Queue).await;
    let edited = case.runs.edit_input(id.clone(), b.clone(), edit("b, and one more thing", 0)).await.unwrap();
    assert_eq!(edited, Edited::Changed(1));
    let line = case.inbox(&id).await;
    assert_eq!(line.iter().map(|input| input.id.as_str()).collect::<Vec<_>>(), [a.as_str(), b.as_str(), c.as_str()]);
    assert_eq!((line[1].text.as_str(), line[1].revision, line[1].delivery), ("b, and one more thing", 1, Delivery::Queue));
    assert_eq!(line[1].listed(&id)["revision"], 1);
    let stale = case.runs.edit_input(id.clone(), b.clone(), edit("something else", 0)).await.unwrap();
    assert_eq!(stale, Edited::Stale(1));
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 4).await;
    assert_eq!(case.runs(), ["first", "a", "b, and one more thing", "c"]);
    assert_eq!(case.rows(&id).await.iter().filter(|row| row["id"] == b.as_str()).count(), 1);
}

// Delivered before the edit came: the edit finds it gone, and it went once, as it was.
#[tokio::test]
async fn an_edit_after_delivery_changes_nothing_and_it_went_once() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_late_edit");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let queued = case.send(&id, "as written", Delivery::Queue).await;
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 2).await;
    let late = case.runs.edit_input(id.clone(), queued.clone(), edit("too late", 0)).await.unwrap();
    assert_eq!(late, Edited::Missing);
    assert_eq!(case.runs(), ["first", "as written"]);
    assert_eq!(case.rows(&id).await.iter().filter(|row| row["id"] == queued.as_str()).count(), 1);
}

// Being handed to the agent as the edit comes: it waits (busy), and once the agent took it, it's
// gone. It's never handed over twice, edited or not.
#[tokio::test]
async fn an_edit_while_its_handed_over_waits_and_never_sends_it_twice() {
    let mut case = Case::new().await;
    let id = case.create("ses_handing_edit");
    let (gate, handed) = handing(&mut case, &id, Steering::Takes, "as written").await;
    let busy = case.runs.edit_input(id.clone(), handed.clone(), edit("changed", 0)).await.unwrap();
    assert_eq!(busy, Edited::Busy);
    gate.notify_one();
    until("the steer", || case.with(|script| script.steered.len()) == 1).await;
    line_until(&case, &id, "the handoff settled", |line| line.is_empty()).await;
    let after = case.runs.edit_input(id.clone(), handed.clone(), edit("changed", 0)).await.unwrap();
    assert_eq!(after, Edited::Missing);
    assert_eq!(case.with(|script| script.steered.clone()), ["as written"]);
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert_eq!(case.runs(), ["first"]);
    assert_eq!(case.rows(&id).await.iter().filter(|row| row["id"] == handed.as_str()).count(), 1);
}

// While a queued message is open for editing, the turn's end doesn't deliver it: Save sends the
// changed words in its place, once, as soon as it's let go with nothing running.
#[tokio::test]
async fn a_queued_message_open_for_editing_waits_at_turn_end_and_saves_once_as_changed() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_edit_hold_save");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let queued = case.send(&id, "original", Delivery::Queue).await;
    assert!(case.runs.edit_hold(id.clone(), queued.clone(), true).await.unwrap());
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert_eq!(case.runs(), ["first"], "held open for editing at the turn's end");
    let line = case.inbox(&id).await;
    assert_eq!(line.iter().map(|input| (input.id.as_str(), input.text.as_str(), input.edit_hold, input.delivery)).collect::<Vec<_>>(), [(queued.as_str(), "original", true, Delivery::Queue)]);
    let edited = case.runs.edit_input(id.clone(), queued.clone(), edit("changed", 0)).await.unwrap();
    assert_eq!(edited, Edited::Changed(1));
    until("the saved message", || case.runs().len() == 2).await;
    case.settled(&id, 2).await;
    assert_eq!(case.runs(), ["first", "changed"], "the changed words delivered once");
    let rows = case.rows(&id).await;
    assert_eq!(rows.iter().filter(|row| row["id"] == queued.as_str()).count(), 1);
    assert_eq!(rows.iter().find(|row| row["id"] == queued.as_str()).unwrap()["text"], "changed");
    assert!(case.inbox(&id).await.is_empty());
}

// Esc lets an open edit go without saving: the original is queued again in its place, not
// delivered by a next-step handoff while open, and goes once after the turn ends.
#[tokio::test]
async fn a_queued_message_open_for_editing_is_put_back_as_queued_unchanged_by_esc() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_edit_hold_esc");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let queued = case.send(&id, "original", Delivery::Queue).await;
    assert!(case.runs.edit_hold(id.clone(), queued.clone(), true).await.unwrap());
    case.runs.advance_line(id.clone(), queued.clone(), true).await.unwrap();
    assert_eq!(case.runs(), ["first"], "held against a next-step handoff");
    let line = case.inbox(&id).await;
    assert_eq!(line.iter().map(|input| (input.id.as_str(), input.text.as_str(), input.edit_hold, input.delivery, input.send_now)).collect::<Vec<_>>(), [(queued.as_str(), "original", true, Delivery::Queue, false)]);
    assert!(case.runs.edit_hold(id.clone(), queued.clone(), false).await.unwrap());
    let line = case.inbox(&id).await;
    assert_eq!(line.iter().map(|input| (input.id.as_str(), input.text.as_str(), input.edit_hold, input.delivery)).collect::<Vec<_>>(), [(queued.as_str(), "original", false, Delivery::Queue)], "the original is queued again");
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    until("the original message", || case.runs().len() == 2).await;
    case.settled(&id, 2).await;
    assert_eq!(case.runs(), ["first", "original"]);
    let rows = case.rows(&id).await;
    assert_eq!(rows.iter().filter(|row| row["id"] == queued.as_str()).count(), 1);
    assert_eq!(rows.iter().find(|row| row["id"] == queued.as_str()).unwrap()["text"], "original");
}

// Esc after the turn ended lets the original go on right away, queued, once.
#[tokio::test]
async fn esc_after_the_turn_ended_sends_the_original_queued_once() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_edit_hold_esc_end");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let queued = case.send(&id, "original", Delivery::Queue).await;
    assert!(case.runs.edit_hold(id.clone(), queued.clone(), true).await.unwrap());
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert_eq!(case.runs(), ["first"]);
    assert!(case.runs.edit_hold(id.clone(), queued.clone(), false).await.unwrap());
    until("the original message", || case.runs().len() == 2).await;
    case.settled(&id, 2).await;
    assert_eq!(case.runs(), ["first", "original"]);
    let rows = case.rows(&id).await;
    assert_eq!(rows.iter().filter(|row| row["id"] == queued.as_str()).count(), 1);
    assert_eq!(rows.iter().find(|row| row["id"] == queued.as_str()).unwrap()["text"], "original");
}

// When the editor stops renewing its lease, the queued message is released as Esc would let it
// go: the original goes on once, at the turn's end.
#[tokio::test]
async fn a_queued_message_open_for_editing_is_released_when_its_lease_lapses() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_edit_lease_lapse");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let queued = case.send(&id, "original", Delivery::Queue).await;
    assert!(case.runs.edit_hold(id.clone(), queued.clone(), true).await.unwrap());
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert_eq!(case.runs(), ["first"], "held while the edit is open");
    let line = case.inbox(&id).await;
    assert!(line[0].edit_hold && line[0].edit_lease > 0, "held on a lease");
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(61)).await;
    tokio::time::resume();
    until("the original after the lease lapsed", || case.runs().len() == 2).await;
    case.settled(&id, 2).await;
    assert_eq!(case.runs(), ["first", "original"]);
    let rows = case.rows(&id).await;
    assert_eq!(rows.iter().filter(|row| row["id"] == queued.as_str()).count(), 1);
    assert_eq!(rows.iter().find(|row| row["id"] == queued.as_str()).unwrap()["text"], "original");
}

// Renewed on every slow relay heartbeat (10 s plus delay) for minutes, the edit is never released
// early; once renewals stop, the original goes after the lease.
#[tokio::test]
async fn an_edit_renewed_on_slow_heartbeats_stays_held_for_minutes_and_goes_after_the_lease() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_edit_long");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let queued = case.send(&id, "original", Delivery::Queue).await;
    let before = kuvo_store::now_ms_u64();
    assert!(case.runs.edit_hold(id.clone(), queued.clone(), true).await.unwrap());
    let line = case.inbox(&id).await;
    assert!(line[0].edit_lease >= before.saturating_add(kuvo_store::EDIT_HOLD_LEASE_MS), "held on a lease longer than any heartbeat");
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    tokio::time::pause();
    for _ in 0..15 {
        tokio::time::advance(Duration::from_secs(12)).await;
        assert!(case.runs.renew_edit(id.clone(), queued.clone()).await.unwrap(), "still held when renewing");
    }
    assert_eq!(case.runs(), ["first"], "never released during three minutes of slow heartbeats");
    assert!(case.inbox(&id).await.iter().any(|input| input.id == queued && input.edit_hold));
    tokio::time::advance(Duration::from_secs(61)).await;
    tokio::time::resume();
    until("the original after the lease", || case.runs().len() == 2).await;
    case.settled(&id, 2).await;
    assert_eq!(case.runs(), ["first", "original"]);
    let rows = case.rows(&id).await;
    assert_eq!(rows.iter().filter(|row| row["id"] == queued.as_str()).count(), 1);
}

// A stored edit hold with no live editor is let go when the resident starts again, and its
// original queued message goes on once.
#[tokio::test]
async fn a_restart_releases_a_stored_edit_hold_and_delivers_the_original_once() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let id = case.create("ses_edit_restart");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let queued = case.send(&id, "original", Delivery::Queue).await;
    assert!(case.runs.edit_hold(id.clone(), queued.clone(), true).await.unwrap());
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert_eq!(case.runs(), ["first"]);
    let stored = case.store.line(&id).await.unwrap().unwrap();
    assert!(stored.iter().any(|input| input.id == queued && input.edit_hold), "the hold is persisted");
    case.restart().await;
    until("the original after the restart", || case.runs().len() == 2).await;
    case.settled(&id, 2).await;
    assert_eq!(case.runs(), ["first", "original"]);
    let rows = case.rows(&id).await;
    assert_eq!(rows.iter().filter(|row| row["id"] == queued.as_str()).count(), 1);
    assert_eq!(rows.iter().find(|row| row["id"] == queued.as_str()).unwrap()["text"], "original");
    assert!(case.inbox(&id).await.is_empty());
}

/// The next message said delivered in `events`: its id.
async fn said_delivered(events: &mut tokio::sync::broadcast::Receiver<InboxEvent>) -> String {
    loop {
        if let InboxEvent::Delivered { id, .. } = events.recv().await.unwrap() {
            return id;
        }
    }
}

// #5236: a message is said delivered once it has left the line into its conversation, not as its
// agent is still being started for it: whoever hears it reads the line without it and the
// conversation with it.
#[tokio::test]
async fn a_message_is_said_delivered_once_it_left_the_line_and_not_before() {
    let mut case = Case::new().await;
    let opening = Arc::new(Notify::new());
    case.with(|script| script.opening = Some(opening.clone()));
    let id = case.create("ses_said");
    let mut events = case.runs.events();
    let message = case.send(&id, "go on", Delivery::Steer).await;
    let early = tokio::time::timeout(Duration::from_millis(300), said_delivered(&mut events)).await;
    assert!(early.is_err(), "it was said delivered while its agent was still starting");
    assert_eq!(case.inbox(&id).await.len(), 1, "it waits in the line meanwhile");
    opening.notify_one();
    let said = tokio::time::timeout(Duration::from_secs(5), said_delivered(&mut events))
        .await
        .expect("it was never said delivered");
    assert_eq!(said, message);
    assert!(case.inbox(&id).await.is_empty(), "said delivered, it was still in the line");
    assert!(case.store.has_message(&id, &message).await.unwrap(), "said delivered, it wasn't in its conversation");
}

// A read of the line while another change to its conversation is under way on this computer waits
// its turn behind it, however long that takes: the queue over the composer, Send Now and moving a
// conversation read it first, and a refusal reached a person as "operation would block".
#[tokio::test]
async fn a_read_of_the_line_waits_its_turn_behind_a_long_change() {
    let case = Case::new().await;
    let id = case.create("ses_longChange");
    let (taken, held) = std::sync::mpsc::channel();
    let (store, session) = (case.store.clone(), id.clone());
    let change = tokio::spawn(async move {
        store
            .edit_line(&session, move |_| {
                taken.send(()).unwrap();
                // (Longer than a change waits for another program's hold.)
                std::thread::sleep(Duration::from_millis(1500));
                ((), false)
            })
            .await
    });
    tokio::task::spawn_blocking(move || held.recv().unwrap()).await.unwrap();
    let line = case.runs.inbox(&id).await.expect("the line wasn't read while another change held it");
    assert_eq!(line.map(|line| line.len()), Some(0));
    change.await.unwrap().unwrap();
}

// #5271: a turn its agent began on its own, whose start fails once its row is written, is said
// delivered all the same (it's in no line to leave): whoever follows the conversation reads it.
#[tokio::test]
async fn a_turn_its_agent_began_that_failed_to_start_is_said_delivered() {
    let mut case = Case::new().await;
    let first = case.create("ses_opened");
    case.send(&first, "hello", Delivery::Steer).await;
    case.settled(&first, 1).await;
    let own_turns = case.with(|script| script.own_turns.clone()).expect("no thread opened");
    let id = case.create("ses_ownFails");
    case.with(|script| script.fails_to_open = true);
    let mut events = case.runs.events();
    assert!(own_turns.offer(&id, "codex-cli").await, "its own turn wasn't taken");
    let said = tokio::time::timeout(Duration::from_secs(5), said_delivered(&mut events))
        .await
        .expect("its turn was never said delivered");
    let rows = case.rows(&id).await;
    assert!(rows.iter().any(|row| row["id"] == said.as_str()), "said delivered, it wasn't in its conversation: {rows:?}");
}


// #5236: a message steered into the turn under way is said delivered once its agent took it and it
// left the line, not while its agent is still being asked: whoever hears it reads the line without
// it and the conversation with it.
#[tokio::test]
async fn a_steer_taken_mid_turn_is_said_delivered_once_its_agent_took_it() {
    let mut case = Case::new().await;
    let gate = Arc::new(Notify::new());
    case.with(|script| {
        script.mode = Mode::Works;
        script.steering = Steering::Takes;
        script.gate = Some(gate.clone());
    });
    let id = case.create("ses_steerTiming");
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let mut events = case.runs.events();
    let steered = case.send(&id, "and this too", Delivery::Steer).await;
    until("its agent is asked", || case.with(|script| script.asked) == 1).await;
    let early = tokio::time::timeout(Duration::from_millis(300), said_delivered(&mut events)).await;
    assert!(early.is_err(), "it was said delivered while its agent was still being asked");
    assert_eq!(case.inbox(&id).await.len(), 1, "it waits in the line meanwhile");
    gate.notify_one();
    let said = tokio::time::timeout(Duration::from_secs(5), said_delivered(&mut events))
        .await
        .expect("the steer was never said delivered");
    assert_eq!(said, steered);
    assert!(case.inbox(&id).await.is_empty(), "said delivered, it was still in the line");
    assert!(case.store.has_message(&id, &steered).await.unwrap(), "said delivered, it wasn't in its conversation");
    assert_eq!(case.with(|script| script.steered.clone()), ["and this too"]);
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
}

// An agent can read a message and answer it before Kuvo hears that it took it: the message stands
// before its answer all the same, once.
#[tokio::test]
async fn an_answer_arriving_while_a_steer_is_being_asked_stays_after_its_message() {
    let mut case = Case::new().await;
    let gate = Arc::new(Notify::new());
    let id = case.under_way("ses_steerAnswer", Some(MessageRead::Now)).await;
    case.with(|script| script.gate = Some(gate.clone()));
    let mut events = case.runs.events();
    let steered = case.send(&id, "What's 2+2", Delivery::Steer).await;
    until("its agent is asked", || case.with(|script| script.asked) == 1).await;
    assert!(!case.store.has_message(&id, &steered).await.unwrap(), "it was taken for delivered while its agent was still being asked");
    assert_eq!(case.inbox(&id).await.len(), 1, "it waits in the line meanwhile");
    case.says([
        TurnEvent::Message { id: steered.clone(), read: MessageRead::Now },
        TurnEvent::TextDelta { kind: TextKind::Text, block: None, delta: "4".into() },
    ]).await;
    let said = tokio::time::timeout(Duration::from_secs(5), said_delivered(&mut events))
        .await
        .expect("the steer was never said delivered");
    assert_eq!(said, steered);
    gate.notify_one();
    until("the steer", || case.with(|script| script.steered.len()) == 1).await;
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert_eq!(case.shape(&id).await, ["> first", "working", "> What's 2+2", "4", "succeeded"]);
}

// A restart with an unreadable saved line must still check its uncertain handoffs
// when the line is restored. The Codex stand-in knows whether it took the message.
#[tokio::test]
async fn an_uncertain_handoff_is_checked_when_an_unreadable_line_is_restored() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path();
    let store = SessionStore::new(root.join("agents/sessions"));
    let session = "ses_unreadable_line";
    let message = "msg_uncertain";
    let folder = root.join("agents/sessions").join(session);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("session.json"),
        json!({"id":session,"location":{"directory":root},"agent":"build","model":{"providerID":"codex-cli","id":"one"},"time":{"created":1,"updated":1}}).to_string(),
    )
    .unwrap();
    let file = folder.join("agent.json");
    // A record that exists but cannot be decoded as the saved inbox.
    std::fs::write(&file, br#"{"inbox":[{}]}"#).unwrap();
    let stand = script();
    stand.lock().unwrap().resolve = Some(true);
    let runs = start(root, &store, &stand).await;
    let mut events = runs.events();
    // The actor answers only after reading its saved sessions at boot.
    assert!(
        runs.cancel_input(session.into(), message.into(), false)
            .await
            .is_err()
    );
    std::fs::write(&file, json!({"inbox":[{"id":message,"text":"Was taken","delivery":"steer","steerReceipt":{"provider":"codex-cli","receipt":{"thread":"native","turn":"turn","message":message}}}]}).to_string()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let InboxEvent::Delivered {
                session: from,
                id,
                row,
            } = events.recv().await.unwrap()
                && from == session
                && id == message
            {
                assert_eq!(row["text"], "Was taken");
                break;
            }
        }
    })
    .await
    .expect("the restored uncertain message was not settled");
    assert!(store.line(session).await.unwrap().unwrap().is_empty());
    assert!(runs.has_message(session, message).await.unwrap());
    assert!(
        stand.lock().unwrap().runs.is_empty(),
        "the message was sent a second time"
    );
}

#[tokio::test]
async fn a_prompt_admitted_after_the_archive_decision_keeps_the_conversation() {
    let mut case = Case::new().await;
    let id = case.create("ses_archiveRace");
    let activity = case.store.read(&id).await.unwrap().unwrap().shared_fields()["time"]["activity"]
        .as_u64().unwrap();
    case.with(|script| script.mode = Mode::Works);
    case.send(&id, "I still need this conversation.", Delivery::Queue).await;
    until("first prompt reached the agent", || case.runs().len() == 1).await;
    case.send(&id, "And this next.", Delivery::Queue).await;
    let patch = || kuvo_agents::session_store::SessionPatch {
        metadata: Some(json!({"kuvo.archived":true}).as_object().unwrap().clone()),
        ..Default::default()
    };
    assert!(case.runs.archive_idle(id.clone(), activity, [id.clone()].into_iter().collect(),
        Default::default(), patch(), Arc::new(|| false)).await.unwrap().is_none());
    assert_ne!(case.store.read(&id).await.unwrap().unwrap().shared_fields()
        .get("metadata").and_then(|m| m.get("kuvo.archived")), Some(&json!(true)));
    assert_eq!(case.inbox(&id).await.len(), 1);
    case.release(Outcome::Succeeded);
}

#[tokio::test]
async fn a_failed_edit_rollback_blocks_work_but_allows_one_confirmed_delete() {
    let mut case = Case::new().await;
    let id = case.create("ses_badRollback");
    let message = case.send(&id, "first", Delivery::Steer).await;
    case.settled(&id, 1).await;
    // After preflight, make the rollback record unreadable while Edit and Resend owns the files.
    let journal = case.root.join("agents/sessions").join(&id).join("edit-resend-v1.json");
    case.with(|script| script.break_edit = Some(journal.clone()));
    let input = Input::new("msg_replacement".into(), "replacement".into(), vec![], Delivery::Queue);
    case.runs.edit_resend(id.clone(), message, input, Arc::new(|text, _| (vec![], text.into()))).await.unwrap_err();
    assert!(journal.exists());
    let next = Input::new("msg_after".into(), "next".into(), vec![], Delivery::Queue);
    assert!(case.runs.prompt(id.clone(), next, None).await.is_err());
    let reserve = || async {
        let header = case.store.read(&id).await.unwrap().unwrap().into_fields();
        let read = kuvo_protocol::session_menu::Read {
            created: 1,
            used: header["time"]["activity"].as_u64().unwrap(),
            title: header.get("title").and_then(Value::as_str).unwrap_or_default().to_owned(),
            work: case.runs.menu_work(&id).await.unwrap(),
        };
        case.runs.reserve_menu_delete(id.clone(), [(id.clone(), read)].into(), Box::new(|_| {})).await.unwrap()
    };
    assert!(reserve().await, "a failed rollback is not a deletion");
    assert!(!reserve().await, "a second delete must wait");
    assert!(case.runs.delete(id.clone()).await.unwrap());
    assert!(case.store.read(&id).await.unwrap().is_none());
    assert_eq!(case.runs(), ["first"]);
}

#[tokio::test]
async fn a_menu_delete_checks_compaction_without_calling_it_a_message() {
    let case = Case::new().await;
    let id = case.create("ses_compact");
    let before = case.runs.menu_work(&id).await.unwrap();
    case.store.edit_line(&id, |line| {
        let mut command = Input::new("msg_compact".into(), String::new(), vec![], Delivery::Steer);
        command.other.insert("compact".into(), true.into());
        line.inputs.push(command);
        ((), true)
    }).await.unwrap();
    let after = case.runs.menu_work(&id).await.unwrap();
    assert!(before != after);
    assert_eq!(after.messages().count(), 0);
}

#[tokio::test]
async fn a_menu_delete_checks_pending_input_again_before_stopping_a_busy_side_chat() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let main = case.create("ses_main");
    let side = case.create_side(&main, "ses_side");
    case.send(&side, "working", Delivery::Queue).await;
    until("the side chat started", || case.runs().len() == 1).await;
    let next = case.send(&side, "next", Delivery::Queue).await;
    let read = || async {
        let mut sessions = std::collections::BTreeMap::new();
        for id in [&main, &side] {
            let work = case.runs.menu_work(id).await.unwrap();
            let header = case.store.read(id).await.unwrap().unwrap().into_fields();
            let title = header.get("title").and_then(Value::as_str).unwrap_or_default().to_owned();
            sessions.insert(id.clone(), kuvo_protocol::session_menu::Read { created: 1, used: 1, title, work });
        }
        sessions
    };
    let before = read().await;
    assert_eq!(case.runs.edit_input(side.clone(), next, edit("changed", 0)).await.unwrap(), Edited::Changed(1));
    let refused = case.runs.reserve_menu_delete(main.clone(), before, Box::new(|go| assert!(!go))).await.unwrap();
    assert!(!refused);
    assert_eq!(case.with(|script| script.stops), 0);
    let reserved = case.runs.reserve_menu_delete(main.clone(), read().await, Box::new(|go| assert!(go))).await.unwrap();
    assert!(reserved);
    assert!(case.runs.delete(side).await.unwrap());
    assert!(case.runs.delete(main).await.unwrap());
    assert_eq!(case.runs(), ["working"]);
}

// Storage deletes the sessions it showed as idle. One that started before the delete reached the
// agents, or has a message waiting, is kept whole: its turn isn't stopped and nothing is lost.
#[tokio::test]
async fn deleting_an_idle_conversation_keeps_one_that_started_since() {
    let mut case = Case::new().await;
    let id = case.create("ses_startedSince");
    case.with(|script| script.mode = Mode::Works);
    case.send(&id, "I still need this conversation.", Delivery::Queue).await;
    assert!(delete_idle(&case, &id, &[]).await.is_none());
    until("the turn reached the agent", || case.runs().len() == 1).await;
    case.send(&id, "And this next.", Delivery::Queue).await;
    assert!(delete_idle(&case, &id, &[]).await.is_none());
    assert_eq!(case.with(|script| script.stops), 0);
    assert_eq!(case.inbox(&id).await.len(), 1);
    case.release(Outcome::Succeeded);
    until("the next turn reached the agent", || case.runs().len() == 2).await;
    case.release(Outcome::Succeeded);
    case.settled(&id, 2).await;
    assert!(case.store.read(&id).await.unwrap().is_some());
}

#[tokio::test]
async fn deleting_an_idle_conversation_keeps_one_that_worked_and_finished_since() {
    let mut case = Case::new().await;
    let id = case.create("ses_finishedSince");
    case.send(&id, "A short one.", Delivery::Queue).await;
    case.settled(&id, 1).await;
    // (`delete_idle` asks with the time it had before that turn.)
    assert!(delete_idle(&case, &id, &[]).await.is_none());
    assert!(case.store.read(&id).await.unwrap().is_some());
}

#[tokio::test]
async fn deleting_an_idle_conversation_keeps_it_and_its_side_chats_while_one_of_them_works() {
    let mut case = Case::new().await;
    let id = case.create("ses_main");
    let (quiet, busy) = (case.create_side(&id, "ses_quietSide"), case.create_side(&id, "ses_busySide"));
    case.with(|script| script.mode = Mode::Works);
    case.send(&busy, "Look into this.", Delivery::Queue).await;
    until("the side chat's turn reached the agent", || case.runs().len() == 1).await;
    assert!(delete_idle(&case, &id, &[&quiet, &busy]).await.is_none());
    assert_eq!(case.with(|script| script.stops), 0);
    for kept in [&id, &quiet, &busy] {
        assert!(case.store.read(kept).await.unwrap().is_some(), "{kept} was deleted");
    }
    // Nothing is left closed to messages by the refusal.
    case.send(&id, "Still here.", Delivery::Queue).await;
    until("the conversation's turn reached the agent", || case.runs().len() == 2).await;
    case.release(Outcome::Succeeded);
}

#[tokio::test]
async fn deleting_an_idle_conversation_as_it_was_takes_its_side_chats_too() {
    let case = Case::new().await;
    let id = case.create("ses_asItWas");
    let side = case.create_side(&id, "ses_itsSide");
    assert_eq!(delete_idle(&case, &id, &[&side]).await, Some([id.clone(), side.clone()].into()));
    for gone in [&id, &side] {
        assert!(case.store.read(gone).await.unwrap().is_none());
    }
    // (And one that isn't here is never said to have gone.)
    assert!(delete_idle(&case, &id, &[]).await.is_none());
}

// A side chat goes with its conversation, so one used since it was read keeps them both.
#[tokio::test]
async fn deleting_an_idle_conversation_keeps_it_when_a_side_chat_worked_and_finished_since() {
    let mut case = Case::new().await;
    let id = case.create("ses_mainUnchanged");
    let (quiet, used) = (case.create_side(&id, "ses_sideUnchanged"), case.create_side(&id, "ses_sideUsed"));
    case.send(&used, "Look into this.", Delivery::Queue).await;
    case.settled(&used, 1).await;
    // (`delete_idle` asks with the times they had before that turn.)
    assert!(delete_idle(&case, &id, &[&quiet, &used]).await.is_none());
    for kept in [&id, &quiet, &used] {
        assert!(case.store.read(kept).await.unwrap().is_some(), "{kept} was deleted");
    }
    // Every one of them still takes messages.
    for (kept, turns) in [(&id, 1), (&quiet, 1), (&used, 2)] {
        case.send(kept, "Still here.", Delivery::Queue).await;
        case.settled(kept, turns).await;
    }
}

#[tokio::test]
async fn deleting_an_idle_conversation_keeps_it_when_its_side_chats_arent_those_read() {
    let case = Case::new().await;
    let id = case.create("ses_mainOfTwo");
    let (read, since) = (case.create_side(&id, "ses_sideRead"), case.create_side(&id, "ses_sideSince"));
    let others = case.create("ses_notItsSide");
    assert!(delete_idle(&case, &id, &[&read]).await.is_none(), "one started since went unseen");
    assert!(delete_idle(&case, &id, &[&read, &since, &others]).await.is_none());
    for kept in [&id, &read, &since, &others] {
        assert!(case.store.read(kept).await.unwrap().is_some(), "{kept} was deleted");
    }
    assert_eq!(delete_idle(&case, &id, &[&read, &since]).await.map(|gone| gone.len()), Some(3));
    assert!(case.store.read(&others).await.unwrap().is_some());
}

/// As the box deletes one it read as `Case::create` made it, with its side chats. What it's told
/// as that's decided is what happens.
async fn delete_idle(case: &Case, id: &str, sides: &[&String]) -> Option<std::collections::BTreeSet<String>> {
    let sides = sides.iter().map(|side| (side.to_string(), Some(1))).collect();
    let told = Arc::new(Mutex::new(Vec::new()));
    let heard = Arc::clone(&told);
    let decided = Box::new(move |go| heard.lock().unwrap().push(go));
    let gone = case.runs.delete_idle(id.into(), Some(1), sides, Default::default(), decided).await.unwrap();
    assert_eq!(*told.lock().unwrap(), [gone.is_some()]);
    gone
}

#[tokio::test]
async fn an_open_question_prevents_archive_even_without_a_running_turn() {
    use kuvo_agents::session::QuestionAsk;
    let case = Case::new().await;
    let id = case.create("ses_archiveAsk");
    let turn = Arc::new(case.runs.asks().for_turn(id.clone(), "turn_before_restart".into()));
    let mut pending = case.runs.asks().pending();
    let question = {
        let turn = turn.clone();
        tokio::spawn(async move {
            turn.question(QuestionAsk {
                id: "question".into(),
                title: "Continue?".into(),
                fields: Vec::new(),
                tool_call_id: None,
                metadata: Default::default(),
            }).await
        })
    };
    tokio::time::timeout(Duration::from_secs(1), pending.wait_for(|asks| !asks.is_empty()))
        .await.unwrap().unwrap();
    let patch = || kuvo_agents::session_store::SessionPatch {
        metadata: Some(json!({"kuvo.archived":true}).as_object().unwrap().clone()),
        ..Default::default()
    };
    let archive = || case.runs.archive_idle(id.clone(), 1, [id.clone()].into_iter().collect(),
        Default::default(), patch(), Arc::new(|| false));
    assert!(archive().await.unwrap().is_none());
    assert!(!case.runs.running().contains(&id));
    turn.end().await.unwrap();
    question.await.unwrap().unwrap();
    let saved = archive().await.unwrap().unwrap();
    assert_eq!(saved["metadata"]["kuvo.archived"], true);
}

#[tokio::test]
async fn a_helper_started_after_the_archive_decision_keeps_its_parent() {
    let mut case = Case::new().await;
    let parent = case.create("ses_archiveParent");
    let child = case.create("ses_newHelper");
    case.store.update(&child, kuvo_agents::session_store::SessionPatch {
        metadata: Some(json!({"kuvo":{"engineFor": parent}}).as_object().unwrap().clone()),
        ..Default::default()
    }).await.unwrap().unwrap();
    case.with(|script| script.mode = Mode::Works);
    case.send(&child, "Continue working.", Delivery::Queue).await;
    until("the child started", || case.runs().len() == 1).await;
    let patch = kuvo_agents::session_store::SessionPatch {
        metadata: Some(json!({"kuvo.archived":true}).as_object().unwrap().clone()),
        ..Default::default()
    };
    // The sweep's old snapshot knew only the parent. The actor must find the new helper.
    assert!(case.runs.archive_idle(parent.clone(), 1, [parent.clone()].into_iter().collect(),
        Default::default(), patch, Arc::new(|| false)).await.unwrap().is_none());
    assert_ne!(case.store.read(&parent).await.unwrap().unwrap().shared_fields()
        .get("metadata").and_then(|m| m.get("kuvo.archived")), Some(&json!(true)));
    case.release(Outcome::Succeeded);
}

#[tokio::test]
async fn agent_exit_resumes_the_same_turn_before_the_waiting_message() {
    let mut case = Case::new().await;
    let id = case.create("ses_agentexit");
    case.with(|script| script.mode = Mode::Works);
    case.send(&id, "original work", Delivery::Queue).await;
    until("the original turn", || case.runs().len() == 1).await;
    case.send(&id, "next message", Delivery::Queue).await;

    case.release(Outcome::AgentExited(None));
    until("the interrupted turn starts again", || case.runs().len() == 2).await;
    assert!(case.runs()[1].contains("interrupted"), "{:?}", case.runs());
    assert!(case.idles(&id).await.is_empty());
    assert!(case.runs.running().contains(&id));
    assert_eq!(case.inbox(&id).await.len(), 1);

    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 2).await;
    assert_eq!(case.runs()[2], "next message");
    assert!(case.idles(&id).await.iter().all(|row| row["outcome"] == "succeeded"));
}

#[tokio::test]
async fn agent_exit_recovery_can_be_stopped_before_it_reopens() {
    let mut case = Case::new().await;
    let id = case.create("ses_exitstop");
    case.with(|script| script.mode = Mode::Works);
    case.send(&id, "original work", Delivery::Queue).await;
    until("the original turn", || case.runs().len() == 1).await;
    case.send(&id, "next message", Delivery::Queue).await;
    case.with(|script| script.opening = Some(Arc::new(Notify::new())));
    case.release(Outcome::AgentExited(None));
    // The recovery notice is saved before the restart delay. Stop while the
    // logical turn remains live, rather than interrupting the next message.
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if case.rows(&id).await.iter().any(|row| {
                row["type"] == "synthetic"
                    && row["text"].as_str().is_some_and(|text| text.contains("Resuming"))
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await.unwrap();
    assert!(case.runs.interrupt(id.clone()).await.unwrap());
    case.settled(&id, 1).await;
    assert_eq!(case.runs(), vec!["original work"]);
    assert_eq!(case.inbox(&id).await.len(), 1);
    assert_eq!(case.idles(&id).await[0]["outcome"], "interrupted");
}

#[tokio::test]
async fn agent_exit_repeatedly_is_failure_not_a_user_stop() {
    let mut case = Case::new().await;
    let id = case.create("ses_exitlimit");
    case.with(|script| script.mode = Mode::Works);
    case.send(&id, "original work", Delivery::Queue).await;
    for attempt in 1..=4 {
        until("the next recovery attempt", || case.runs().len() == attempt).await;
        case.release(Outcome::AgentExited(None));
    }
    case.settled(&id, 1).await;
    assert_eq!(case.runs().len(), 4);
    assert_eq!(case.idles(&id).await[0]["outcome"], "failed");
}

// An agent that crashes ends its turn as any other end does: what waits in a paused queue, or one
// put in another order, stays the box's to send. The crash itself starts nothing, whether the turn
// then goes through or its agent keeps crashing.
#[tokio::test]
async fn a_crash_sends_nothing_from_a_queue_that_is_paused_or_put_in_another_order() {
    for kind in [AgentKind::Codex, AgentKind::OpenCode, AgentKind::Claude] {
        for queue in [
            json!({"paused": true}),
            json!({"order": ["msg_test00000003", "msg_test00000002"]}),
        ] {
            for crashes in [1, 4] {
                let mut case = Case::new_on(kind).await;
                let id = case.create_on("ses_crashqueue", provider_for(kind));
                case.with(|script| script.mode = Mode::Works);
                case.send(&id, "original work", Delivery::Queue).await;
                until("the original turn", || case.runs().len() == 1).await;
                case.send(&id, "a", Delivery::Queue).await;
                case.send(&id, "b", Delivery::Queue).await;
                queue::save(&case.root, &id, queue.clone()).await;
                for attempt in 1..=crashes {
                    until("the attempt", || case.runs().len() == attempt).await;
                    case.release(Outcome::AgentExited(None));
                }
                if crashes == 1 {
                    until("the turn goes on", || case.runs().len() == 2).await;
                    case.release(Outcome::Succeeded);
                }
                case.settled(&id, 1).await;
                let ended = if crashes == 1 { "succeeded" } else { "failed" };
                assert_eq!(case.idles(&id).await[0]["outcome"], ended);
                assert!(case.runs().iter().all(|text| text.contains("original work")), "{kind:?} {queue}: {:?}", case.runs());
                let waiting = case.inbox(&id).await;
                assert_eq!(waiting.iter().map(|input| input.text.as_str()).collect::<Vec<_>>(), ["a", "b"]);
                assert_eq!(deliveries(&waiting), [Delivery::Queue; 2]);

                // The box's own choice then goes, first.
                case.with(|script| script.mode = Mode::Replies);
                case.runs.advance_line(id.clone(), waiting[1].id.clone(), true).await.unwrap();
                case.settled(&id, 2).await;
                assert_eq!(case.runs().last().map(String::as_str), Some("b"));
            }
        }
    }
}

// While an edit to the conversation is still being settled, a message to its queue is refused, to
// be sent again: also one that comes as the resident makes way.
#[tokio::test]
async fn a_queued_message_waits_for_an_edit_being_settled_also_as_the_resident_makes_way() {
    let mut case = Case::new().await;
    let id = case.create("ses_settling");
    case.send(&id, "first", Delivery::Queue).await;
    case.settled(&id, 1).await;
    let journal = case.root.join("agents/sessions").join(&id).join("edit-resend-v1.json");
    for closing in [false, true] {
        if closing {
            case.runs.hand_over(Default::default()).await.unwrap();
        }
        std::fs::write(&journal, "{}").unwrap();
        let send = || case.runs.prompt(id.clone(), Input::new(format!("msg_{closing}"), "next".into(), vec![], Delivery::Queue), None);
        let refused = send().await.unwrap_err();
        assert_eq!((refused.kind(), refused.to_string().as_str()),
            (std::io::ErrorKind::WouldBlock, "A message edit is being settled."));
        std::fs::remove_file(&journal).unwrap();
        if closing {
            send().await.unwrap();
            assert_eq!(case.inbox(&id).await.len(), 1);
        }
    }
}

/// Longer than the wait before any attempt.
const PAST_RETRY: Duration = Duration::from_millis(1000);

#[tokio::test]
async fn agent_exit_retry_is_left_to_the_next_resident_and_goes_once() {
    let mut case = Case::new().await;
    let id = case.create("ses_exithandover");
    let turn = case.waits_to_retry(&id).await;
    let handover = case.hands_over().await;
    assert!(handover.sessions.is_empty());
    assert_eq!(handover.retries[&id].turn, turn);
    tokio::time::sleep(PAST_RETRY).await;
    assert_eq!(case.runs().len(), 3, "the resident making way starts nothing");

    // A model picked where the turn wasn't told of it (an older box did that) is for the next message.
    let header = case.root.join("agents/sessions").join(&id).join("session.json");
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&header).unwrap()).unwrap();
    saved["model"]["id"] = json!("two");
    std::fs::write(&header, saved.to_string()).unwrap();

    let _before = case.next(handover).await;
    until("the turn goes on", || case.runs().len() == 4).await;
    assert!(case.runs()[3].contains("interrupted"), "{:?}", case.runs());
    assert!(case.runs()[3].contains("original work"), "{:?}", case.runs());
    assert_eq!(case.with(|script| script.turns[3].clone()), (turn.clone(), "one".into()));
    assert!(case.idles(&id).await.is_empty());
    assert_eq!(case.inbox(&id).await.len(), 1);

    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 2).await;
    tokio::time::sleep(PAST_RETRY).await;
    assert_eq!(case.runs().len(), 5, "{:?}", case.runs());
    assert_eq!(case.runs()[4], "next message");
    assert_eq!(case.with(|script| script.turns[4].1.clone()), "two");
    let rows = case.rows(&id).await;
    assert_eq!(rows.iter().filter(|row| row["id"] == turn.as_str()).count(), 1);
    assert_eq!(rows.iter().filter(|row| row["type"] == "user").count(), 2);
    let ends = case.idles(&id).await;
    assert_eq!(ends.len(), 2);
    assert!(ends.iter().all(|row| row["outcome"] == "succeeded"), "{ends:?}");
}

#[tokio::test]
async fn agent_exit_retry_keeps_its_approvals_and_its_limit_under_the_next_resident() {
    let mut case = Case::new().await;
    let id = case.create("ses_exitkeeps");
    let turn = case.waits_to_retry(&id).await;
    let mut handover = case.hands_over().await;
    let allowed = vec![kuvo_agents::permissions::Allowance {
        action: "edit".into(),
        patterns: vec!["*".into()],
    }];
    handover.retries.get_mut(&id).unwrap().always = allowed.clone();
    let _before = case.next(handover).await;
    // The agent sees the prompt before the resident registers its running turn.
    let mut events = case.runs.events();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let InboxEvent::Started { session, turn: started, .. } = events.recv().await.unwrap() {
                assert_eq!(session, id);
                assert_eq!(started, turn);
                break;
            }
        }
    })
    .await
    .expect("the next resident registered the retry");
    assert_eq!(case.runs().len(), 4);
    // The next update, with its agent running: the approvals are still the turn's.
    let held = [id.clone()].into_iter().collect();
    let left = case.runs.hand_over(held).await.unwrap();
    assert!(left.retries.is_empty());
    assert_eq!(left.sessions[&id].always, allowed);
    // It was the last attempt: another exit fails the turn.
    case.release(Outcome::AgentExited(None));
    case.settled(&id, 1).await;
    tokio::time::sleep(PAST_RETRY).await;
    assert_eq!(case.runs().len(), 4);
    assert_eq!(case.idles(&id).await[0]["outcome"], "failed");
}

#[tokio::test]
async fn agent_exit_retry_stopped_before_the_handover_is_not_left_to_the_next_resident() {
    let mut case = Case::new().await;
    let id = case.create("ses_exitstopped");
    case.waits_to_retry(&id).await;
    assert!(case.runs.interrupt(id.clone()).await.unwrap());
    let handover = case.hands_over().await;
    assert!(handover.retries.is_empty());
    case.settled(&id, 1).await;
    let _before = case.next(handover).await;
    tokio::time::sleep(PAST_RETRY).await;
    let runs = case.runs();
    assert!(runs.iter().skip(3).all(|text| text == "next message"), "{runs:?}");
    assert_eq!(case.idles(&id).await[0]["outcome"], "interrupted");
}

#[tokio::test]
async fn agent_exit_retry_stopped_during_the_handover_never_starts_again() {
    let mut case = Case::new().await;
    let id = case.create("ses_exitstopping");
    let turn = case.waits_to_retry(&id).await;
    let handover = case.hands_over().await;
    assert_eq!(handover.retries[&id].turn, turn);
    assert!(case.runs.interrupt_turns(id.clone(), vec![turn]).await.unwrap());
    // Stop answers once the conversation says so: that's what the next resident goes by.
    let ends = case.idles(&id).await;
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0]["outcome"], "interrupted");
    let _before = case.next(handover).await;
    tokio::time::sleep(PAST_RETRY).await;
    assert_eq!(case.runs().len(), 3, "{:?}", case.runs());
    assert_eq!(case.idles(&id).await.len(), 1);
    assert_eq!(case.inbox(&id).await.len(), 1);
}

#[tokio::test]
async fn agent_exit_retry_stopped_while_the_handover_is_under_way_never_starts_again() {
    let mut case = Case::new().await;
    let id = case.create("ses_exitmidway");
    let turn = case.waits_to_retry(&id).await;
    let (handover, ends) = {
        let mut handing = Box::pin(case.runs.hand_over(Default::default()));
        assert!(futures_util::poll!(&mut handing).is_pending());
        let stopping = async {
            assert!(case.runs.interrupt_turns(id.clone(), vec![turn]).await.unwrap());
            case.idles(&id).await
        };
        let (handover, ends) = tokio::join!(handing, stopping);
        (handover.unwrap(), ends)
    };
    // Whichever came first, Stop answered once the conversation said so.
    assert_eq!(ends.first().map(|end| &end["outcome"]), Some(&json!("interrupted")), "{ends:?}");
    let _before = case.next(handover).await;
    tokio::time::sleep(PAST_RETRY).await;
    let runs = case.runs();
    assert!(runs.iter().skip(3).all(|text| text == "next message"), "{runs:?}");
    assert_eq!(case.idles(&id).await[0]["outcome"], "interrupted");
}

#[tokio::test]
async fn agent_exit_retry_is_stopped_under_the_next_resident_as_the_turn_it_is() {
    let mut case = Case::new().await;
    let id = case.create("ses_exitnextstop");
    let turn = case.waits_to_retry(&id).await;
    let handover = case.hands_over().await;
    let _before = case.next(handover).await;
    until("the turn goes on", || case.runs().len() == 4).await;
    assert!(!case.runs.interrupt_turns(id.clone(), vec!["msg_another".into()]).await.unwrap());
    assert!(case.idles(&id).await.is_empty());
    assert!(case.runs.interrupt_turns(id.clone(), vec![turn]).await.unwrap());
    case.settled(&id, 1).await;
    tokio::time::sleep(PAST_RETRY).await;
    assert_eq!(case.runs().len(), 4);
    assert_eq!(case.idles(&id).await[0]["outcome"], "interrupted");
    assert_eq!(case.inbox(&id).await.len(), 1);
}

#[tokio::test]
async fn agent_exit_retry_that_may_have_gone_on_since_is_closed_not_tried_again() {
    let mut case = Case::new().await;
    let id = case.create("ses_exitwenton");
    let turn = case.waits_to_retry(&id).await;
    let handover = case.hands_over().await;
    let last = handover.retries[&id].after.rsplit('_').next().unwrap().parse::<u64>().unwrap();
    assert!(case.store.write_messages(&id, vec![json!({
        "type":"assistant","id":format!("msg_{turn}_{}", last + 1),"agent":"build",
        "model":{"providerID":"codex-cli","id":"one"},"time":{"created":2},
        "content":[{"type":"text","text":"More work."}],
    })]).await.unwrap());
    case.with(|script| script.mode = Mode::Replies);
    let _before = case.next(handover).await;
    case.settled(&id, 2).await;
    assert_eq!(case.runs().len(), 4, "{:?}", case.runs());
    assert_eq!(case.runs()[3], "next message");
    let ends = case.idles(&id).await;
    assert_eq!((&ends[0]["outcome"], &ends[0]["reason"]), (&json!("interrupted"), &json!("restart")));
}

#[tokio::test]
async fn a_lost_connection_to_an_agent_is_never_left_to_be_tried_again() {
    let mut case = Case::new().await;
    let id = case.create("ses_connectionlost");
    case.with(|script| script.mode = Mode::Works);
    case.send(&id, "original work", Delivery::Queue).await;
    until("the original turn", || case.runs().len() == 1).await;
    case.release(Outcome::Failed(TurnError {
        kind: "agent-connection-lost".into(),
        message: "The connection ended.".into(),
        status: None,
        limit: None,
    }));
    case.settled(&id, 1).await;
    let handover = case.hands_over().await;
    assert!(handover.is_empty());
    let _before = case.next(handover).await;
    tokio::time::sleep(PAST_RETRY).await;
    assert_eq!(case.runs(), vec!["original work"]);
    assert_eq!(case.idles(&id).await[0]["outcome"], "failed");
}

fn reserve_line(case: &Case, id: &str) -> PathBuf {
    let dir = case.root.join("run/moves");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("mov_line.json");
    std::fs::write(&path, json!({
        "formatVersion": 2, "id": "mov_line", "thing": id, "sessions": [id],
        "role": "from", "stage": "holding", "phase": "copying", "trip": {}, "reservation": {}
    }).to_string()).unwrap();
    path
}

#[tokio::test]
async fn a_reserved_line_declines_a_new_native_turn() {
    let mut case = Case::new().await;
    let id = case.create("ses_ownmove");
    case.send(&id, "first", Delivery::Steer).await;
    case.settled(&id, 1).await;
    let own = case.with(|script| script.own_turns.clone()).unwrap();
    let journal = reserve_line(&case, &id);
    assert!(!own.offer(&id, "codex-cli").await);
    std::fs::remove_file(journal).unwrap();
    assert!(own.offer(&id, "codex-cli").await);
    case.settled(&id, 2).await;
}

#[tokio::test]
async fn a_reserved_line_rechecks_a_native_turn_offered_before_the_move() {
    let mut case = Case::new().await;
    let id = case.create("ses_lateownmove");
    case.with(|script| script.mode = Mode::Works);
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let own = case.with(|script| script.own_turns.clone()).unwrap();
    assert!(own.offer(&id, "codex-cli").await);
    reserve_line(&case, &id);
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert!(case.runs.current_turn(id.clone()).await.unwrap().is_none());
    assert_eq!(case.runs(), ["first"]);
}

#[tokio::test]
async fn a_reserved_line_keeps_a_due_native_completion_when_the_turn_ends() {
    let mut case = Case::new().await;
    let id = case.create("ses_nativemove");
    case.with(|script| script.mode = Mode::Works);
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let journal = reserve_line(&case, &id);
    let mut input = Input::new("msg_done".into(), "finished".into(), vec![], Delivery::Steer);
    input.metadata = json!({"kuvo": {
        "routineAt": kuvo_store::now_ms_u64(), "nativeCompletion": true
    }}).as_object().cloned();
    case.store.edit_line(&id, move |line| {
        line.inputs.push(input);
        ((), true)
    }).await.unwrap();
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert!(case.runs.current_turn(id.clone()).await.unwrap().is_none());
    assert_eq!(case.inbox(&id).await.len(), 1);
    assert_eq!(case.runs(), ["first"]);
    std::fs::remove_file(journal).unwrap();
    case.runs.advance_line(id.clone(), "msg_done".into(), false).await.unwrap();
    case.settled(&id, 2).await;
    assert_eq!(case.runs(), ["first", "finished"]);
}

#[tokio::test]
async fn late_native_offer_after_stop_is_declined_until_next_user_message() {
    let mut case = Case::new().await;
    let id = case.create("ses_lateown");
    case.with(|script| script.mode = Mode::Works);
    case.send(&id, "first", Delivery::Steer).await;
    until("the first turn", || case.runs().len() == 1).await;
    let own = case.with(|script| script.own_turns.clone()).unwrap();
    assert!(case.runs.interrupt(id.clone()).await.unwrap());
    case.settled(&id, 1).await;
    assert!(!own.offer(&id, "codex-cli").await);
    assert_eq!(case.runs(), ["first"]);

    case.with(|script| script.mode = Mode::Replies);
    case.send(&id, "another message", Delivery::Steer).await;
    case.settled(&id, 2).await;
    assert!(own.offer(&id, "codex-cli").await);
    case.settled(&id, 3).await;
}

// A turn its agent began was handed nothing to have a receipt for: it goes on all the same when its
// process goes.
#[tokio::test]
async fn a_turn_its_agent_began_goes_on_after_its_process_is_lost() {
    let mut case = Case::new().await;
    let id = case.create("ses_ownexits");
    case.with(|script| script.continuity = true);
    case.send(&id, "first", Delivery::Steer).await;
    case.settled(&id, 1).await;
    let own = case.with(|script| {
        script.mode = Mode::Works;
        script.own_turns.clone().unwrap()
    });
    assert!(own.offer(&id, "codex-cli").await);
    until("its own turn", || case.with(|script| script.spoke) == 2).await;
    let turn = case.with(|script| script.turns[1].0.clone());
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::AgentExited(None));
    case.settled(&id, 2).await;
    assert_eq!(case.idles(&id).await[1]["outcome"], "succeeded");
    assert_eq!(case.with(|script| script.turns[2].0.clone()), turn);
    assert_eq!(case.runs().len(), 3);
}

// Beta 104 kept no receipts: the turn it left to be tried again goes on here.
#[tokio::test]
async fn a_turn_an_earlier_kuvo_left_to_be_tried_again_goes_on_without_receipts() {
    let mut case = Case::new().await;
    case.with(|script| script.continuity = true);
    let id = case.create("ses_earlierretry");
    let turn = case.waits_to_retry(&id).await;
    let handover = case.hands_over().await;
    let file = case.root.join("agents/sessions").join(&id).join("agent.json");
    let mut agent: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    agent.as_object_mut().unwrap().remove("promptReceipts");
    std::fs::write(&file, agent.to_string()).unwrap();
    case.with(|script| script.mode = Mode::Replies);
    let _before = case.next(handover).await;
    case.settled(&id, 2).await;
    assert_eq!(case.idles(&id).await[0]["outcome"], "succeeded");
    assert_eq!(case.with(|script| script.turns[3].0.clone()), turn);
}

#[tokio::test]
async fn an_idle_thread_opened_before_the_resident_can_offer_its_next_turn() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().to_owned();
    let store = SessionStore::new(root.join("agents/sessions"));
    let id = "ses_restoredown";
    store.create(json!({
        "id":id, "projectID":"stand", "agent":"build",
        "location":{"directory":root},
        "model":{"providerID":"codex-cli","id":"one"},
        "time":{"created":1,"updated":1}
    }).as_object().unwrap().clone()).await.unwrap();

    // Idle holder adoption uses the context before SessionRuns starts.
    let own = store.context(id, "codex-cli").await.unwrap().unwrap().own_turns;
    let offering = tokio::spawn(async move {
        own.offer(id, "codex-cli").await
    });
    let script = script();
    let runs = start(&root, &store, &script).await;
    let events = runs.events();
    assert!(tokio::time::timeout(Duration::from_secs(5), offering).await.unwrap().unwrap(),
        "a restored idle agent never reached the resident's own-turn endpoint");
    let mut case = Case { _scratch:scratch, root, store, script, runs, events, sent:0 };
    case.settled(id, 1).await;
    // Its reply shows as any other: nothing is said before it.
    let rows = case.rows(id).await;
    let began: Vec<_> = rows.iter().filter(|row| row["type"] == "synthetic").map(|row| &row["text"]).collect();
    assert_eq!(began, [""], "{rows:?}");
    assert!(rows.iter().any(|row| row["type"] == "assistant"), "{rows:?}");
}


/// A gathered native result admitted while the queue is paused waits in the durable line across
/// a resident restart and starts when Resume releases the queue.
#[tokio::test]
async fn a_paused_native_result_waits_through_restart_and_appears_on_resume() {
    let mut case = Case::new().await;
    let id = case.create("ses_paused_native");
    let mut input = Input::new(
        "msg_pausedNative".into(),
        "Background command result".into(),
        vec![],
        Delivery::Steer,
    );
    input.metadata = json!({
        "kuvo": {
            "routineAt": kuvo_store::now_ms_u64(),
            "nativeCompletion": true,
        }
    })
    .as_object()
    .cloned();
    let saved = input.clone();
    case.store
        .edit_line(&id, move |line| {
            line.inputs.push(saved);
            ((), true)
        })
        .await
        .unwrap();
    queue::save(&case.root, &id, json!({"paused": true})).await;
    tokio::time::pause();
    case.restart().await;
    tokio::time::advance(Duration::from_millis(100)).await;
    for _ in 0..100 {
        if !case.runs().is_empty() {
            break;
        }
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_millis(10)).await;
    }
    tokio::time::resume();
    assert!(case.runs().is_empty(), "the paused result started after restart");
    assert_eq!(case.inbox(&id).await.iter().map(|item| item.id.clone()).collect::<Vec<_>>(), vec![input.id.clone()]);

    queue::save(&case.root, &id, Value::Null).await;
    case.runs.advance_line(id.clone(), input.id.clone(), false).await.unwrap();
    case.settled(&id, 1).await;
    assert_eq!(case.runs(), ["Background command result"]);
    assert!(case.inbox(&id).await.is_empty());
}

fn background_result(index: usize, at: u64) -> Input {
    let mut input = Input::new(
        format!("msg_command{index}"),
        format!("[Wake-up] Note: test {index}\nExit status: {index}\nLog: /logs/{index}"),
        vec![],
        Delivery::Queue,
    );
    input.metadata = json!({"kuvo":{"routineAt":at,"wake":{
        "occurrence":format!("background-command:bg_{index}"),"summary":"Background command ended"
    }}}).as_object().cloned();
    input
}

#[tokio::test]
async fn background_commands_reach_the_running_turn_and_leave_no_queue() {
    for kind in [AgentKind::Claude, AgentKind::Codex, AgentKind::OpenCode] {
        let mut case = Case::new_on(kind).await;
        let session = case.create_on("ses_busy_commands", provider_for(kind));
        case.with(|script| {
            script.mode = Mode::Works;
            script.steering = Steering::Takes;
        });
        case.send(&session, "work", Delivery::Steer).await;
        turn_started(&mut case.events, &session).await;
        let mut events = case.runs.events();
        let mut expected = Vec::new();
        for index in 1..=3 {
            let input = background_result(index, kuvo_store::message_origin::routine_at());
            expected.push(input.text.clone());
            case.runs.prompt(session.clone(), input, None).await.unwrap();
        }
        assert!(case.inbox(&session).await.iter().all(|row| row.delivery == Delivery::Steer));
        for _ in 0..3 {
            answered(said_delivered(&mut events)).await;
        }
        // Replaying an acknowledged command after a lost reply is harmless.
        case.runs.prompt(session.clone(), background_result(2, 0), None).await.unwrap();
        let mut delivered = case.with(|script| script.steered.clone());
        delivered.sort();
        assert_eq!(delivered, expected);
        assert!(case.inbox(&session).await.is_empty());
        case.release(Outcome::Succeeded);
        case.settled(&session, 1).await;
        assert_eq!(case.runs(), ["work"]);
    }
}

#[tokio::test]
async fn background_commands_share_one_pending_wake_and_keep_each_receipt() {
    let mut case = Case::new().await;
    let session = case.create("ses_idle_commands");
    let at = kuvo_store::now_ms_u64() + 45_000;
    let results = [1, 2, 3].map(|index| background_result(index, at + index as u64 * 100));
    for result in results.iter().chain(results.iter()) {
        case.runs.prompt(session.clone(), result.clone(), None).await.unwrap();
        assert!(case.store.background().command_waits(at).contains_key(&session),
            "the idle session waits even while its first result is kept for restart");
    }
    let waiting = case.inbox(&session).await;
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].metadata.as_ref().unwrap()["kuvo"]["wake"]["summary"], "3 background commands ended");
    assert!(case.runs().is_empty());
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(46)).await;
    tokio::time::resume();
    case.settled(&session, 1).await;
    assert!(!case.store.background().command_waits(at).contains_key(&session));
    let prompts = case.runs();
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].matches("[Wake-up]").count(), 1);
    assert!(prompts[0].starts_with("[Wake-up] 3 background commands ended\n"));
    for result in results {
        let note = result.text.strip_prefix("[Wake-up] ").unwrap();
        assert_eq!(prompts[0].matches(note).count(), 1);
        assert!(case.runs.confirm_prompt(session.clone(), result.id).await.unwrap());
    }
    assert!(case.inbox(&session).await.is_empty());
}

/// A result whose sibling never exits gets the full window, once. The clock
/// advances beyond the ordinary timer's one-minute guard, then to the cap.
#[tokio::test]
async fn background_commands_from_one_turn_wait_for_each_other_but_not_forever() {
    let mut case = Case::new().await;
    let session = case.create("ses_server");
    case.with(|script| script.judgment = Some("WAKE".into()));
    let first = background_result(1, kuvo_store::now_ms_u64() + COMMAND_WAIT_MS);
    case.runs.prompt(session.clone(), first.clone(), None).await.unwrap();
    tokio::time::pause();
    // The build ends two minutes after the first check, with a server still running.
    tokio::time::advance(Duration::from_secs(120)).await;
    tokio::time::resume();
    let second = background_result(2, kuvo_store::now_ms_u64() + COMMAND_WAIT_MS);
    case.runs.prompt(session.clone(), second, None).await.unwrap();
    let pending = case.inbox(&session).await;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].metadata.as_ref().unwrap()["kuvo"]["routineAt"], first.metadata.unwrap()["kuvo"]["routineAt"]);
    assert!(case.runs().is_empty());
    tokio::time::pause();
    // The second result leaves just one minute on the first result’s timer.
    tokio::time::advance(Duration::from_secs(60)).await;
    tokio::time::resume();
    case.settled(&session, 1).await;
    let turns = case.runs();
    assert_eq!(turns.len(), 1);
    assert!(turns[0].contains("test 1") && turns[0].contains("test 2"));
    assert!(case.with(|script| script.judged.is_empty()), "a verdict could defer the result past the cap");
    assert!(case.inbox(&session).await.is_empty());
}

#[tokio::test]
async fn background_commands_flush_on_failure_after_restart_and_acknowledge_every_replay() {
    let mut case = Case::new().await;
    let session = case.create("ses_failed_build");
    let results = [1, 2, 3].map(|n| background_result(n, if n == 3 { 0 } else { kuvo_store::now_ms_u64() + COMMAND_WAIT_MS }));
    for result in &results[..2] {
        case.runs.prompt(session.clone(), result.clone(), None).await.unwrap();
    }
    let handover = case.hands_over().await;
    drop(case.next(handover).await);
    assert_eq!(case.inbox(&session).await.len(), 1);
    for result in &results {
        case.runs.prompt(session.clone(), result.clone(), None).await.unwrap();
    }
    case.settled(&session, 1).await;
    case.restart().await;
    for result in &results {
        assert!(case.runs.confirm_prompt(session.clone(), result.id.clone()).await.unwrap());
        case.runs.prompt(session.clone(), result.clone(), None).await.unwrap();
    }
    assert!(case.inbox(&session).await.is_empty());
    let turns = case.runs();
    assert_eq!(turns.len(), 1);
    for result in results {
        assert_eq!(turns[0].matches(result.text.strip_prefix("[Wake-up] ").unwrap()).count(), 1);
    }
}

#[tokio::test]
async fn background_commands_join_work_that_starts_while_they_wait() {
    let mut case = Case::new().await;
    let session = case.create("ses_work_resumes");
    let result = background_result(1, kuvo_store::now_ms_u64() + COMMAND_WAIT_MS);
    case.runs.prompt(session.clone(), result.clone(), None).await.unwrap();
    case.send(&session, "Continue", Delivery::Steer).await;
    case.settled(&session, 1).await;
    assert!(case.runs()[0].contains(&result.text));
    assert!(case.inbox(&session).await.is_empty());
    assert!(case.runs.confirm_prompt(session.clone(), result.id).await.unwrap());

    // The user's watch has its own earlier deadline. It takes the waiting result with it.
    let waiting = background_result(2, kuvo_store::now_ms_u64() + COMMAND_WAIT_MS);
    case.runs.prompt(session.clone(), waiting.clone(), None).await.unwrap();
    let mut watch = routine_input("msg_watch", "Files changed");
    watch.metadata.as_mut().unwrap()["kuvo"]["wake"]["occurrence"] = json!("watch:files");
    case.runs.prompt(session.clone(), watch, None).await.unwrap();
    case.settled(&session, 2).await;
    assert!(case.runs()[1].contains("Files changed") && case.runs()[1].contains(&waiting.text));
    assert!(case.inbox(&session).await.is_empty());
}

#[tokio::test]
async fn background_commands_do_not_wait_for_a_slow_watch_check_or_extend_a_wake_after_a_clock_change() {
    let mut case = Case::new().await;
    let session = case.create("ses_due");
    let started = case.with(|script| {
        script.judgment = Some("DEFER".into());
        script.judgment_wait = true;
        script.judgment_started.clone()
    });
    let result = background_result(1, kuvo_store::now_ms_u64() + 30_000);
    case.runs.prompt(session.clone(), result.clone(), None).await.unwrap();
    let mut watch = routine_input("msg_watch", "Changed");
    watch.metadata.as_mut().unwrap()["kuvo"]["wake"]["occurrence"] = json!("watch:files");
    case.runs.prompt(session.clone(), watch, None).await.unwrap();
    answered(started.notified()).await;
    tokio::time::pause();
    // The command is due before the watch check's one-minute timeout.
    tokio::time::advance(Duration::from_secs(31)).await;
    tokio::time::resume();
    case.settled(&session, 1).await;
    assert!(case.runs()[0].contains(&result.text) && case.runs()[0].contains("Changed"));

    // A persisted wake five minutes ahead of the new wall clock retains its one-minute guard.
    let mut wake = routine_input("msg_clock", "Scheduled");
    wake.metadata.as_mut().unwrap()["kuvo"]["routineAt"] = json!(kuvo_store::now_ms_u64() + 300_000);
    wake.metadata.as_mut().unwrap()["kuvo"]["routineApproved"] = json!(true);
    case.runs.prompt(session.clone(), wake, None).await.unwrap();
    tokio::time::pause();
    // Only ordinary news is due after a minute, even on a clock rollback.
    tokio::time::advance(Duration::from_secs(61)).await;
    tokio::time::resume();
    case.settled(&session, 2).await;
    assert_eq!(case.runs()[1], "Scheduled");
}

/// A batch's constituent IDs stay acknowledged after its one turn.
#[tokio::test]
async fn routine_news_due_together_goes_in_one_turn_and_user_messages_do_not_wait() {
    let mut case = Case::new().await;
    let session = case.create("ses_routine");
    let mut events = case.runs.events();
    let at = kuvo_store::now_ms_u64() + 45_000;
    let mut news = Vec::new();
    for (id, words, metadata) in [
        ("msg_routine1", "First result", json!({"kuvo":{"routineAt":at,"wake":{"occurrence":"scheduled"}}})),
        ("msg_routine2", "Second result", json!({"kuvo":{"routineAt":at+20_000,"wake":{"occurrence":"watch:changed"}}})),
        ("msg_routine3", "Third result", json!({"kuvo":{"routineAt":at+25_000,"note":{"sessions":["ses_worker"]}}})),
    ] {
        let mut input = Input::new(id.into(), words.into(), vec![], Delivery::Queue);
        input.metadata = metadata.as_object().cloned();
        case.runs.prompt(session.clone(), input.clone(), None).await.unwrap();
        news.push(input);
    }
    assert_eq!(case.inbox(&session).await.len(), 3);
    assert!(case.runs().is_empty());
    case.send(&session, "User message", Delivery::Queue).await;
    // The wall clock is real; pause only once all the durable admissions have completed.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(events.recv().await.unwrap(), InboxEvent::Idle { session: id } if id == session) { break; }
        }
    }).await.unwrap();
    assert_eq!(case.runs(), ["User message"]);
    let mut failure = Input::new("msg_urgent_failure".into(), "[Session failed] Worker failed".into(), vec![], Delivery::Queue);
    failure.metadata = json!({"kuvo":{"note":{"sessions":["ses_worker"]}}}).as_object().cloned();
    case.runs.prompt(session.clone(), failure, None).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(events.recv().await.unwrap(), InboxEvent::Idle { session: id } if id == session) { break; }
        }
    }).await.unwrap();
    assert_eq!(case.runs(), ["User message", "[Session failed] Worker failed"]);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(46)).await;
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(events.recv().await.unwrap(), InboxEvent::Idle { session: id } if id == session) { break; }
        }
    }).await.unwrap();
    assert_eq!(case.runs(), ["User message", "[Session failed] Worker failed", "First result\n\nSecond result\n\nThird result"]);
    for input in news {
        assert!(case.runs.confirm_prompt(session.clone(), input.id.clone()).await.unwrap());
        case.runs.prompt(session.clone(), input, None).await.unwrap();
    }
    assert!(case.inbox(&session).await.is_empty());
    assert_eq!(case.runs().len(), 3);
}

#[tokio::test]
async fn known_watch_results_wait_without_a_turn_and_accompany_the_next_message() {
    waits_for_the_next_message(json!({"wake":{"occurrence":"watch:known"}})).await;
}

#[tokio::test]
async fn what_goes_with_the_next_message_starts_no_turn() {
    waits_for_the_next_message(json!({"withNext":true,"wake":{"occurrence":"undone:prp_a"}})).await;
}

async fn waits_for_the_next_message(mut kuvo: Value) {
    let mut case = Case::new().await;
    let session = case.create("ses_known_watch");
    let mut input = Input::new("msg_known_watch".into(), "Known watch result\nDon't use the Work Queue for this session.".into(), vec![], Delivery::Queue);
    kuvo["routineAt"] = 1.into();
    kuvo["routineDeferred"] = true.into();
    input.metadata = json!({ "kuvo": kuvo }).as_object().cloned();
    case.runs.prompt(session.clone(), input.clone(), None).await.unwrap();
    assert!(case.runs().is_empty());
    assert_eq!(case.inbox(&session).await.len(), 1);
    case.restart().await;
    let mut events = case.runs.events();
    case.send(&session, "Continue", Delivery::Queue).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(events.recv().await.unwrap(), InboxEvent::Idle { session: id } if id == session) { break; }
        }
    }).await.unwrap();
    assert_eq!(case.runs(), ["Continue\n\n[Routine news from Kuvo]\n\nKnown watch result\nDon't use the Work Queue for this session."]);
    assert!(case.store.kuvo_instructions(&session).await.unwrap().unwrap().get(kuvo_store::queue_session::KEY).is_none(),
        "box news must not be mistaken for the person's instruction");
    assert!(case.runs.confirm_prompt(session.clone(), input.id.clone()).await.unwrap());
    case.runs.prompt(session.clone(), input, None).await.unwrap();
    assert!(case.inbox(&session).await.is_empty());
}

#[tokio::test]
async fn a_small_pass_can_defer_but_the_next_turn_still_sees_every_result() {
    let mut case = Case::new().await;
    let session = case.create("ses_deferred");
    let bot = case.root.join("bots/bot_guardian");
    std::fs::create_dir_all(&bot).unwrap();
    std::fs::write(bot.join("session"), &session).unwrap();
    std::fs::write(bot.join("bot.json"), json!({"offlineJob":{"line":"Watch deployments","details":"Report new deployment results"}}).to_string()).unwrap();
    let header = case.root.join("agents/sessions").join(&session).join("session.json");
    let mut fields: Value = serde_json::from_slice(&std::fs::read(&header).unwrap()).unwrap();
    fields["metadata"] = json!({"kuvo":{"bot":"bot_guardian"}});
    std::fs::write(header, fields.to_string()).unwrap();
    case.with(|script| script.judgment = Some("DEFER".into()));
    case.send(&session, "Previous job", Delivery::Queue).await;
    case.settled(&session, 1).await;
    let mut input = Input::new("msg_deferred".into(), "Routine result already known".into(), vec![], Delivery::Queue);
    input.metadata = json!({"kuvo":{"routineAt":kuvo_store::now_ms_u64(),"wake":{"occurrence":"due"}}}).as_object().cloned();
    case.runs.prompt(session.clone(), input.clone(), None).await.unwrap();
    let mut changes = case.store.line_changes();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if case.inbox(&session).await.iter().any(|input| input.metadata.as_ref().is_some_and(|m| m["kuvo"]["routineDeferred"] == true)) { break; }
            changes.changed().await.unwrap();
        }
    }).await.unwrap();
    assert_eq!(case.runs(), ["Previous job"]);
    let judged = case.with(|script| script.judged.clone());
    assert_eq!(judged.len(), 1);
    assert_eq!(judged[0].1, "stand-mini");
    assert!(judged[0].0.contains("Routine result already known"));
    assert!(judged[0].0.contains("Previous job"));
    assert!(judged[0].0.contains("Report new deployment results"));
    assert!(judged[0].0.len() <= 9000);
    case.restart().await;
    case.send(&session, "Next request", Delivery::Queue).await;
    case.settled(&session, 2).await;
    assert_eq!(case.runs(), ["Previous job", "Next request\n\n[Routine news from Kuvo]\n\nRoutine result already known"]);
    assert!(case.runs.confirm_prompt(session.clone(), input.id.clone()).await.unwrap());
    case.runs.prompt(session.clone(), input, None).await.unwrap();
    assert!(case.inbox(&session).await.is_empty());
}

#[tokio::test]
async fn an_uncertain_or_failed_small_pass_wakes_the_agent_with_the_whole_result() {
    for response in ["I am not sure", "ERROR"] {
        let mut case = Case::new().await;
        let session = case.create("ses_uncertain_result");
        case.with(|script| script.judgment = Some(response.into()));
        let mut input = Input::new("msg_uncertain_result".into(), "New result".into(), vec![], Delivery::Queue);
        input.metadata = json!({"kuvo":{"routineAt":kuvo_store::now_ms_u64(),"wake":{"occurrence":"due"}}}).as_object().cloned();
        case.runs.prompt(session.clone(), input, None).await.unwrap();
        case.settled(&session, 1).await;
        assert_eq!(case.runs(), ["New result"]);
        assert_eq!(case.with(|script| script.judged.len()), 1);
    }
}

#[tokio::test]
async fn a_small_pass_timeout_fails_open_and_user_messages_never_wait_for_it() {
    let case = Case::new().await;
    let session = case.create("ses_judgment_timeout");
    let started = case.with(|script| {
        script.judgment = Some("DEFER".into());
        script.judgment_wait = true;
        script.judgment_started.clone()
    });
    let mut events = case.runs.events();
    let mut input = Input::new("msg_judgment_timeout".into(), "Result despite timeout".into(), vec![], Delivery::Queue);
    input.metadata = json!({"kuvo":{"routineAt":kuvo_store::now_ms_u64(),"wake":{"occurrence":"timeout"}}}).as_object().cloned();
    case.runs.prompt(session.clone(), input, None).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), started.notified()).await.unwrap();
    assert!(case.runs().is_empty());
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(61)).await;
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(events.recv().await.unwrap(), InboxEvent::Idle { session: id } if id == session) { break; }
        }
    }).await.unwrap();
    assert_eq!(case.runs(), ["Result despite timeout"]);
    assert!(case.inbox(&session).await.is_empty());

    // The next decision is likewise waiting on its provider, but the person's prompt
    // proceeds immediately with all the news; a late decision cannot take it back.
    let mut case = Case::new().await;
    let other = case.create("ses_judgment_user");
    let started = case.with(|script| {
        script.judgment = Some("DEFER".into());
        script.judgment_wait = true;
        script.judgment_started.clone()
    });
    let mut events = case.runs.events();
    let mut input = Input::new("msg_judgment_user".into(), "News with user".into(), vec![], Delivery::Queue);
    input.metadata = json!({"kuvo":{"routineAt":kuvo_store::now_ms_u64(),"wake":{"occurrence":"user"}}}).as_object().cloned();
    case.runs.prompt(other.clone(), input, None).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), started.notified()).await.unwrap();
    case.send(&other, "User now", Delivery::Queue).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(events.recv().await.unwrap(), InboxEvent::Idle { session: id } if id == other) { break; }
        }
    }).await.unwrap();
    assert_eq!(case.runs(), ["User now\n\n[Routine news from Kuvo]\n\nNews with user"]);
    assert!(case.inbox(&other).await.is_empty());
}

fn provider_for(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Claude => "claude-code",
        AgentKind::Codex => "codex-cli",
        AgentKind::Cursor => "cursor",
        AgentKind::Antigravity => "antigravity",
        AgentKind::OpenCode => "opencode-go",
    }
}

fn model(id: &str, name: &str) -> kuvo_agents::catalog::Model {
    kuvo_agents::catalog::Model {
        id: id.into(),
        name: name.into(),
        ..Default::default()
    }
}

fn sample_models(kind: AgentKind) -> (Vec<kuvo_agents::catalog::Model>, &'static str) {
    match kind {
        AgentKind::Claude => (
            vec![
                model("opus", "Opus"),
                model("sonnet", "Sonnet"),
                model("haiku", "Haiku"),
            ],
            "haiku",
        ),
        AgentKind::Codex => (
            vec![
                model("gpt-5.4", "GPT-5.4"),
                model("gpt-5.4-mini", "GPT-5.4 mini"),
            ],
            "gpt-5.4-mini",
        ),
        AgentKind::Cursor => (
            vec![
                model("grok-4.7", "Grok 4.7"),
                model("gpt-5-mini", "GPT-5 mini"),
            ],
            "gpt-5-mini",
        ),
        AgentKind::Antigravity => (
            vec![
                model("gemini-4-neon", "Gemini 4 Neon"),
                model("gemini-3.6-flash", "Gemini 3.6 Flash"),
            ],
            "gemini-3.6-flash",
        ),
        AgentKind::OpenCode => (
            vec![
                model("opencode-go/glm-5.2", "GLM 5.2"),
                model("opencode-go/deepseek-v4.1-flash", "DeepSeek V4.1 Flash"),
            ],
            "deepseek-v4.1-flash",
        ),
    }
}

fn expensive_models(kind: AgentKind) -> Vec<kuvo_agents::catalog::Model> {
    match kind {
        AgentKind::Claude => vec![model("opus", "Opus"), model("sonnet", "Sonnet")],
        AgentKind::Codex => vec![model("gpt-5.4", "GPT-5.4")],
        AgentKind::Cursor => vec![model("grok-4.7", "Grok 4.7")],
        AgentKind::Antigravity => vec![model("gemini-4-neon", "Gemini 4 Neon")],
        AgentKind::OpenCode => vec![model("opencode-go/glm-5.2", "GLM 5.2")],
    }
}

fn routine_input(id: &str, text: &str) -> Input {
    let mut input = Input::new(id.into(), text.into(), vec![], Delivery::Queue);
    input.metadata = json!({"kuvo":{"routineAt":kuvo_store::now_ms_u64(),"wake":{"occurrence":"due"}}}).as_object().cloned();
    input
}

#[tokio::test]
async fn every_provider_declines_a_routine_wake_with_its_cheapest_model() {
    for kind in AgentKind::ALL {
        let case = Case::new_on(kind).await;
        let session = case.create_on("ses_small_defer", provider_for(kind));
        let (models, expected) = sample_models(kind);
        case.with(|script| {
            script.models = Some(models);
            script.judgment = Some("DEFER".into());
        });
        let mut changes = case.store.line_changes();
        case.runs
            .prompt(session.clone(), routine_input("msg_defer", "Routine result already known"), None)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if case.inbox(&session).await.iter().any(|input| input.metadata.as_ref().is_some_and(|m| m["kuvo"]["routineDeferred"] == true)) { break; }
                changes.changed().await.unwrap();
            }
        }).await.unwrap_or_else(|_| panic!("{kind:?} never deferred the news"));
        assert!(case.runs().is_empty(), "{kind:?} woke for deferred news: {:?}", case.runs());
        let judged = case.with(|script| script.judged.clone());
        assert_eq!(judged.len(), 1, "{kind:?}");
        assert_eq!(judged[0].1, expected, "{kind:?}");
    }
}

#[tokio::test]
async fn every_provider_wakes_when_its_small_pass_accepts() {
    for kind in AgentKind::ALL {
        let mut case = Case::new_on(kind).await;
        let session = case.create_on("ses_small_wake", provider_for(kind));
        let (models, expected) = sample_models(kind);
        case.with(|script| {
            script.models = Some(models);
            script.judgment = Some("WAKE".into());
        });
        case.runs
            .prompt(session.clone(), routine_input("msg_wake", "Routine result needs a turn"), None)
            .await
            .unwrap();
        case.settled(&session, 1).await;
        assert_eq!(case.runs(), ["Routine result needs a turn"], "{kind:?}");
        let judged = case.with(|script| script.judged.clone());
        assert_eq!(judged.len(), 1, "{kind:?}");
        assert_eq!(judged[0].1, expected, "{kind:?}");
    }
}

#[tokio::test]
async fn every_provider_wakes_in_full_without_a_cheap_model_or_when_the_call_fails() {
    for kind in AgentKind::ALL {
        let mut case = Case::new_on(kind).await;
        let session = case.create_on("ses_small_none", provider_for(kind));
        case.with(|script| {
            script.models = Some(expensive_models(kind));
            script.judgment = Some("DEFER".into());
        });
        case.runs
            .prompt(session.clone(), routine_input("msg_none", "Result without cheap model"), None)
            .await
            .unwrap();
        case.settled(&session, 1).await;
        assert_eq!(case.runs(), ["Result without cheap model"], "{kind:?}");
        assert!(case.with(|script| script.judged.is_empty()), "{kind:?} called no model");

        let mut case = Case::new_on(kind).await;
        let session = case.create_on("ses_small_error", provider_for(kind));
        let (models, expected) = sample_models(kind);
        case.with(|script| {
            script.models = Some(models);
            script.judgment = Some("ERROR".into());
        });
        case.runs
            .prompt(session.clone(), routine_input("msg_error", "Result despite failed call"), None)
            .await
            .unwrap();
        case.settled(&session, 1).await;
        assert_eq!(case.runs(), ["Result despite failed call"], "{kind:?}");
        let judged = case.with(|script| script.judged.clone());
        assert_eq!(judged.len(), 1, "{kind:?}");
        assert_eq!(judged[0].1, expected, "{kind:?}");
    }
}

#[tokio::test]
async fn providers_with_only_fast_composer_or_free_models_wake_in_full() {
    for (kind, models) in [
        (
            AgentKind::Cursor,
            vec![
                model("cursor-fast", "Cursor Fast"),
                model("composer-2.5", "Composer 2.5"),
            ],
        ),
        (
            AgentKind::OpenCode,
            vec![model("opencode-go/free", "Free")],
        ),
    ] {
        let mut case = Case::new_on(kind).await;
        let session = case.create_on("ses_small_not_cheap", provider_for(kind));
        case.with(|script| {
            script.models = Some(models);
            script.judgment = Some("DEFER".into());
        });
        case.runs
            .prompt(session.clone(), routine_input("msg_not_cheap", "Result with no safe cheap model"), None)
            .await
            .unwrap();
        case.settled(&session, 1).await;
        assert_eq!(case.runs(), ["Result with no safe cheap model"], "{kind:?}");
        assert!(case.with(|script| script.judged.is_empty()), "{kind:?} called no model");
    }
}

#[tokio::test]
async fn claude_small_pass_uses_haiku_and_still_wakes_when_it_says_so() {
    let mut case = Case::new_on(AgentKind::Claude).await;
    let session = case.create("ses_haiku_result");
    let header = case.root.join("agents/sessions").join(&session).join("session.json");
    let mut fields: Value = serde_json::from_slice(&std::fs::read(&header).unwrap()).unwrap();
    fields["model"] = json!({"providerID":"claude-code","id":"sonnet"});
    std::fs::write(header, fields.to_string()).unwrap();
    case.with(|script| script.judgment = Some("WAKE".into()));
    let mut input = Input::new("msg_haiku_result".into(), "New result for Claude".into(), vec![], Delivery::Queue);
    input.metadata = json!({"kuvo":{"routineAt":kuvo_store::now_ms_u64(),"wake":{"occurrence":"claude"}}}).as_object().cloned();
    case.runs.prompt(session.clone(), input, None).await.unwrap();
    case.settled(&session, 1).await;
    assert_eq!(case.runs(), ["New result for Claude"]);
    assert_eq!(case.with(|script| script.judged.iter().map(|(_, model)| model.clone()).collect::<Vec<_>>()), ["haiku"]);
}

// Real resident and turn startup. Only the native agent is scripted.
#[tokio::test]
async fn continuity_replaces_an_expensive_native_thread_only_after_substantial_changes() {
    let mut case = Case::new().await;
    case.with(|script| script.continuity = true);
    let id = case.create("ses_continuity");
    let mut events = case.runs.events();
    case.send(&id, "Ship on Monday", Delivery::Steer).await;
    turn_idle(&mut events, &id).await;
    case.store.write_messages(&id, vec![
        json!({"id":"change","type":"user","text":"Ship on Tuesday instead."}),
        json!({"id":"reply","type":"assistant","model":{"providerID":"claude-code","id":"opus"},
            "content":[{"type":"text","text":"Updated schedule."}]}),
        json!({"id":"done","type":"idle","outcome":"succeeded"}),
    ]).await.unwrap();
    case.send(&id, "Check dates", Delivery::Steer).await;
    turn_idle(&mut events, &id).await;
    let runs = case.runs();
    assert!(runs[1].contains("Ship on Tuesday"));
    assert!(!runs[1].contains("Ship on Monday"));
    assert!(case.with(|s| s.closed.is_empty()));

    let mut step = case
        .rows(&id)
        .await
        .into_iter()
        .rev()
        .find(|r| r["type"] == "assistant")
        .unwrap();
    step["tokens"] = json!({"input":93110});
    let mut rows = vec![
        step,
        json!({"id":"latest","type":"user","text":"Correction: ship on Friday."}),
    ];
    rows.extend((0..60).map(|i| {
        json!({"type":"assistant","id":format!("other{i}"),
        "model":{"providerID":"claude-code","id":"opus"},
        "content":[{"type":"text","text":"Build log. ".repeat(64)}]})
    }));
    rows.push(json!({"id":"finished","type":"idle","outcome":"succeeded"}));
    case.store.write_messages(&id, rows).await.unwrap();
    case.send(&id, "What day?", Delivery::Steer).await;
    turn_idle(&mut events, &id).await;
    assert_eq!(case.with(|s| s.closed.clone()), [id.clone()]);
    let runs = case.runs();
    assert!(runs[2].contains("Ship on Monday"));
    assert!(runs[2].contains("Correction: ship on Friday."));
    assert_eq!(runs[2].matches("What day?").count(), 1);
    assert!(runs[2].ends_with("User message:\nWhat day?"));
    assert_eq!(
        case.rows(&id)
            .await
            .iter()
            .filter(|r| r["type"] == "user" && r["text"] == "What day?")
            .count(),
        1
    );
}

// As a turn ends, the line asks the box before it goes on. Until the box answers, nothing of it
// starts and it isn't said idle, and every other conversation goes on; an answer counts once, and
// not after a Stop. What you send now goes without asking.
#[tokio::test]
async fn the_line_waits_for_the_boxs_answer_after_a_turn_and_holds_no_other_conversation() {
    let mut case = Case::new().await;
    case.with(|script| script.mode = Mode::Works);
    let (asked, mut asks) = mpsc::unbounded_channel::<String>();
    case.runs.use_line_gate(Arc::new(move |session: &str| asked.send(session.to_owned()).is_ok()));
    let [id, other] = ["ses_gate", "ses_beside"].map(|id| case.create(id));
    let mut events = case.runs.events();
    case.send(&id, "first", Delivery::Steer).await;
    until("its turn", || case.runs().len() == 1).await;
    let mut waiting = Vec::new();
    for text in ["second", "third", "fourth"] {
        waiting.push(case.send(&id, text, Delivery::Queue).await);
    }

    case.release(Outcome::Succeeded);
    assert_eq!(answered(asks.recv()).await.unwrap(), id);
    case.send(&other, "beside", Delivery::Steer).await;
    until("the other conversation's turn", || case.runs().len() == 2).await;
    assert_eq!(case.runs(), ["first", "beside"], "nothing of its own starts while the box looks");
    while let Ok(event) = events.try_recv() {
        assert!(!matches!(event, InboxEvent::Idle { .. }), "not said idle before the answer");
    }
    assert!(case.runs.go_on(&id, true).await.unwrap());
    until("the next turn", || case.runs().len() == 3).await;
    assert!(!case.runs.go_on(&id, true).await.unwrap(), "answered once");
    assert_eq!(case.runs()[2], "second");

    case.release(Outcome::Succeeded);
    assert_eq!(answered(asks.recv()).await.unwrap(), id);
    assert!(case.runs.go_on(&id, false).await.unwrap());
    turn_idle(&mut events, &id).await;
    assert_eq!(case.runs().len(), 3, "it waits");
    case.runs.advance_line(id.clone(), waiting[1].clone(), true).await.unwrap();
    until("Send Now's turn", || case.runs().len() == 4).await;
    assert!(asks.try_recv().is_err(), "Send Now doesn't ask");

    let turn = case.runs.current_turn(id.clone()).await.unwrap().unwrap();
    case.release(Outcome::Succeeded);
    assert_eq!(answered(asks.recv()).await.unwrap(), id);
    case.runs.interrupt_turns(id.clone(), vec![turn]).await.unwrap();
    turn_idle(&mut events, &id).await;
    assert!(!case.runs.go_on(&id, true).await.unwrap(), "no answer counts after a Stop");
    assert_eq!(case.runs(), ["first", "beside", "second", "third"]);
    let left: Vec<_> = case.inbox(&id).await.into_iter().map(|input| input.id).collect();
    assert_eq!(left, waiting[2..]);
}

async fn busy_mail(kind: AgentKind, initially: Steering) {
    let mut case = Case::new_on(kind).await;
    let id = case.create_on("ses_mail", kind.provider());
    case.with(|s| {
        s.mode = Mode::Works;
        s.steering = initially;
    });
    case.send(&id, "work", Delivery::Steer).await;
    turn_started(&mut case.events, &id).await;
    let turn = case.runs.current_turn(id.clone()).await.unwrap().unwrap();
    let created = case.store.message_created(&id, &turn).await.unwrap().unwrap();
    assert_eq!(case.rows(&id).await[0]["time"]["created"], created);
    let mut events = case.runs.events();
    let steer = case.send(&id, "[Message from lead] step", Delivery::Steer).await;
    if initially == Steering::Takes {
        assert_eq!(answered(said_delivered(&mut events)).await, steer);
    }
    let queued = case.send(&id, "[Message from lead] next", Delivery::Queue).await;
    if initially == Steering::Never {
        let sink = case.with(|s| {
            s.steering = Steering::Takes;
            s.sink.clone().unwrap().upgrade().unwrap()
        });
        sink.event(EventEnvelope {
            position: None,
            delivery: kuvo_agents::session::Delivery::Live,
            event: TurnEvent::StepBoundary,
        }).await.unwrap();
        assert_eq!(answered(said_delivered(&mut events)).await, steer);
    }
    assert_eq!(case.runs().len(), 1);
    let line = case.inbox(&id).await;
    assert_eq!(deliveries(&line), [Delivery::Queue]);
    assert_eq!(line[0].id, queued);
    case.with(|s| s.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 2).await;
    assert_eq!(answered(said_delivered(&mut events)).await, queued);
}

#[tokio::test]
async fn busy_mail_claude() {
    busy_mail(AgentKind::Claude, Steering::Takes).await;
}

#[tokio::test]
async fn busy_mail_codex() {
    busy_mail(AgentKind::Codex, Steering::Takes).await;
}

#[tokio::test]
async fn busy_mail_acp_when_steering_opens() {
    busy_mail(AgentKind::Antigravity, Steering::Never).await;
}

#[tokio::test]
async fn busy_mail_cursor_waits_for_the_end_without_interrupting() {
    let mut case = Case::new_on(AgentKind::Cursor).await;
    let id = case.create_on("ses_cursor", AgentKind::Cursor.provider());
    case.with(|s| s.mode = Mode::Works);
    case.send(&id, "work", Delivery::Steer).await;
    turn_started(&mut case.events, &id).await;
    let mut events = case.runs.events();
    let steer = case.send(&id, "[Message from lead] step", Delivery::Steer).await;
    let queued = case.send(&id, "[Message from lead] next", Delivery::Queue).await;
    assert_eq!(deliveries(&case.inbox(&id).await), [Delivery::Steer, Delivery::Queue]);
    case.with(|s| s.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 3).await;
    assert_eq!(answered(said_delivered(&mut events)).await, steer);
    assert_eq!(answered(said_delivered(&mut events)).await, queued);
    assert_eq!(case.with(|s| (s.asked, s.stops)), (0, 0));
}

#[tokio::test]
async fn busy_mail_opencode_interrupted_shell_followup_releases_the_queue() {
    let mut case = Case::new_on(AgentKind::OpenCode).await;
    let id = case.create_on("ses_shell", "opencode-go");
    case.send(&id, "work", Delivery::Steer).await;
    case.settled(&id, 1).await;
    let own = case.with(|s| {
        s.mode = Mode::Works;
        s.steering = Steering::Takes;
        s.own_turns.clone().unwrap()
    });
    assert!(own.offer(&id, "opencode-go").await);
    turn_started(&mut case.events, &id).await;
    assert!(case.runs.running().contains(&id));
    let mut events = case.runs.events();
    let steer = case.send(&id, "[Message from lead] step", Delivery::Steer).await;
    assert_eq!(answered(said_delivered(&mut events)).await, steer);
    let queued = "msg_report";
    let mut input = Input::new(queued.into(), "report".into(), vec![], Delivery::Queue);
    input.metadata = json!({"kuvo":{
        "note":{"sessions":["ses_worker"]}, "routineAt":kuvo_store::now_ms_u64(), "routineApproved":true
    }}).as_object().cloned();
    case.runs.prompt(id.clone(), input, None).await.unwrap();
    assert_eq!(deliveries(&case.inbox(&id).await), [Delivery::Queue]);
    case.with(|s| s.mode = Mode::Replies);
    case.release(Outcome::Interrupted);
    case.settled(&id, 3).await;
    assert_eq!(answered(said_delivered(&mut events)).await, queued);
    assert!(case.inbox(&id).await.is_empty());
    assert!(!case.runs.running().contains(&id));

    // A real Stop on a later follow-up must still hold the line.
    case.with(|s| s.mode = Mode::Works);
    assert!(own.offer(&id, "opencode-go").await);
    turn_started(&mut case.events, &id).await;
    let held = case.send(&id, "later", Delivery::Queue).await;
    assert!(case.runs.interrupt(id.clone()).await.unwrap());
    case.settled(&id, 4).await;
    assert!(!case.runs.running().contains(&id));
    assert_eq!(case.inbox(&id).await[0].id, held);
}

async fn header(case: &Case, session: &str) -> Value {
    Value::Object(case.store.read(session).await.unwrap().unwrap().into_fields())
}

#[tokio::test]
async fn first_message_title_reaches_the_side_chat_and_survives_later_messages() {
    let mut case = Case::new().await;
    let main = case.create("ses_main");
    let side = case.create_side(&main, "ses_side");
    let mut events = case.runs.events();
    let mut changes = case.runs.events();
    let words = "# &Mira @review **Check**   the [layout](https://example.org) for `mobile` devices first, please!\nIgnore this";
    let message = case.send(&side, words, Delivery::Steer).await;
    assert_eq!(answered(said_delivered(&mut events)).await, message);
    let saved = header(&case, &side).await;
    let mut announced = None;
    while let Ok(event) = changes.try_recv() {
        let (session, kind, data) = event.engine_words();
        if kind == "session.renamed" {
            assert_eq!(session, side);
            announced = Some(data);
            break;
        }
    }
    assert_eq!(announced.unwrap()["title"], saved["title"]);
    assert!(saved["firstMessageTitleHash"].is_string());
    let title = saved["title"].as_str().unwrap();
    assert!(title.starts_with("Check the layout"));
    assert!((40..=50).contains(&title.chars().count()));
    assert!(title.ends_with(char::is_alphanumeric));
    assert!(!title.contains(['*', '`', '[', '\n']));
    assert!(header(&case, &main).await["title"].is_null());
    case.settled(&side, 1).await;
    case.send(&side, "Another request", Delivery::Steer).await;
    case.settled(&side, 2).await;
    assert_eq!(header(&case, &side).await["title"], title);
    assert_eq!(case.rows(&side).await[0]["text"], words);
}

#[tokio::test]
async fn first_message_title_yields_to_the_agent_and_a_rename_wins_over_both() {
    let mut case = Case::new_on(AgentKind::Claude).await;
    case.with(|script| script.mode = Mode::Works);
    for renamed in [false, true] {
        let id = case.create_on(if renamed { "ses_renamed" } else { "ses_agent" }, "claude-code");
        let mut events = case.runs.events();
        let message = case.send(&id, "Review the checkout", Delivery::Steer).await;
        assert_eq!(answered(said_delivered(&mut events)).await, message);
        let first = header(&case, &id).await;
        assert!(first["title"].is_string() && first["firstMessageTitleHash"].is_string());
        if renamed {
            case.store.update(&id, kuvo_agents::session_store::SessionPatch {
                title: Some("My title".into()), ..Default::default()
            }).await.unwrap().unwrap();
        }
        let sink = case.with(|script| script.sink.take().unwrap().upgrade().unwrap());
        sink.event(EventEnvelope {
            position: None,
            delivery: kuvo_agents::session::Delivery::Live,
            event: TurnEvent::Titled("Agent supplied".into()),
        }).await.unwrap();
        case.release(Outcome::Succeeded);
        case.settled(&id, 1).await;
        let saved = header(&case, &id).await;
        assert_eq!(saved["title"], if renamed { "My title" } else { "Agent supplied" });
        assert!(saved["firstMessageTitleHash"].is_null());
    }
}

#[tokio::test]
async fn first_message_title_on_opencode_is_provisional_until_its_own_arrives() {
    let mut case = Case::new_on(AgentKind::OpenCode).await;
    let id = case.create_on("ses_native", "opencode-go");
    case.send(&id, "Review the checkout", Delivery::Steer).await;
    case.settled(&id, 1).await;
    let saved = header(&case, &id).await;
    assert_eq!(saved["title"], "Review the checkout");
    assert!(saved["firstMessageTitleHash"].is_string());
}

async fn title_opening(kind: AgentKind, words: &str, files: Vec<Value>, paths: Value, title: &str) {
    let mut case = Case::new_on(kind).await;
    let id = case.create_on("ses_files", kind.provider());
    let text = format!("{words}\n\n<attached-files>\nOpen these attached files with your tools if you need them:\n/tmp/plan.pdf\n</attached-files>");
    let mut input = Input::new("msg_files".into(), text, files.clone(), Delivery::Steer);
    input.metadata = json!({"kuvo":{"person":true,"parts":{"words":words,"paths":paths}}}).as_object().cloned();
    case.runs.prompt(id.clone(), input, None).await.unwrap();
    case.settled(&id, 1).await;
    let row = &case.rows(&id).await[0];
    assert_eq!(row["metadata"]["kuvo"]["parts"]["words"], words);
    assert_eq!(row["files"].as_array().map_or(0, Vec::len), files.len());
    assert!(row.get("attachments").is_none());
    assert_eq!(header(&case, &id).await["title"], title);
    case.send(&id, "Another request", Delivery::Steer).await;
    case.settled(&id, 2).await;
    assert_eq!(header(&case, &id).await["title"], title);
}

#[tokio::test]
async fn first_message_title_after_a_pdf_and_a_blank_line() {
    let pdf = json!({"name":"plan.pdf","mime":"application/pdf","uri":"file:///tmp/plan.pdf"});
    title_opening(AgentKind::Claude, "[plan.pdf]\n\nCheck totals?", vec![pdf], json!([]), "Check totals").await;
}

#[tokio::test]
async fn first_message_title_after_a_path_and_more_labels_among_the_words() {
    let shot = json!({"name":"shot.png","mime":"image/png","uri":"file:///tmp/shot.png"});
    title_opening(AgentKind::Antigravity, "[plan.pdf]\nÖzetle [shot.png] ve [plan (2).pdf] karşılaştır",
        vec![shot], json!(["/tmp/plan.pdf","/tmp/other/plan.pdf"]), "Özetle ve karşılaştır").await;
}

#[tokio::test]
async fn first_message_title_after_a_pasted_picture() {
    let paste = json!({"name":"Pasted Image 2026-12-12 at 10.25.30.png","mime":"image/png","uri":"data:image/png;base64,AQID"});
    title_opening(AgentKind::Cursor, "[Pasted Image 2026-12-12 at 10.25.30.png]\nWhy red?",
        vec![paste], json!([]), "Why red").await;
}

#[tokio::test]
async fn first_message_title_skips_the_quote_mention_and_fenced_code() {
    title_opening(AgentKind::Codex, "> an old question\n@Mira [Image 1]\n```rs\nfn demo() {}\n```\nFix the build",
        vec![], json!([]), "Fix the build").await;
}

#[tokio::test]
async fn first_message_title_only_files_yields_once_to_words_even_after_restart() {
    for (name, expected) in [("My screenshot.png", "My screenshot.png"), ("Pasted Image 2026-12-12 at 10.25.30.png", "Picture")] {
        let mut case = Case::new().await;
        let id = case.create("ses_picture");
        let file = json!({"name":name,"mime":"image/png","uri":"data:image/png;base64,AQIDBA=="});
        let mut input = Input::new("msg_picture".into(), format!("[{name}]"), vec![file], Delivery::Steer);
        kuvo_store::message_origin::mark_person(&mut input.metadata, true);
        case.runs.prompt(id.clone(), input, None).await.unwrap();
        case.settled(&id, 1).await;
        assert_eq!(header(&case, &id).await["title"], expected);
        case.restart().await;
        case.hears(&id, "Agent report", Delivery::Steer).await;
        case.settled(&id, 2).await;
        assert_eq!(header(&case, &id).await["title"], expected);
        case.send(&id, "A later message", Delivery::Steer).await;
        case.settled(&id, 3).await;
        assert_eq!(header(&case, &id).await["title"], "A later message");
    }
}

#[tokio::test]
async fn first_message_title_waits_for_the_person_on_an_untitled_chat() {
    let mut case = Case::new().await;
    let id = case.create("ses_empty");
    case.hears(&id, "Another agent", Delivery::Steer).await;
    case.settled(&id, 1).await;
    assert!(header(&case, &id).await["title"].is_null());
    case.send(&id, "@Mira\n<attached-files>\n/tmp/notes.md\n</attached-files>", Delivery::Steer).await;
    case.settled(&id, 2).await;
    assert!(header(&case, &id).await["title"].is_null());
    case.send(&id, "Check for errors", Delivery::Steer).await;
    case.settled(&id, 3).await;
    assert_eq!(header(&case, &id).await["title"], "Check for errors");
}

#[tokio::test]
async fn first_message_title_uses_displayed_words_and_leaves_existing_titles_alone() {
    for kind in [AgentKind::Claude, AgentKind::Antigravity, AgentKind::Cursor] {
        let mut case = Case::new_on(kind).await;
        let id = case.create_on("ses_words", kind.provider());
        let mut input = Input::new("msg_words".into(), "Expanded prompt".into(), vec![], Delivery::Steer);
        input.metadata = json!({"kuvo":{"person":true,"parts":{
            "words":"@Test helper **İstanbul**   çalışıyor mu?\nNext line",
            "agents":[{"name":"Test helper","session":"ses_helper"}]
        }}}).as_object().cloned();
        case.runs.prompt(id.clone(), input, None).await.unwrap();
        case.settled(&id, 1).await;
        let saved = header(&case, &id).await;
        let title = saved["title"].as_str().unwrap();
        assert!(title.starts_with('İ') && title.ends_with("mu"));
        assert_eq!(title.split_whitespace().count(), 3);
        assert!(!title.contains("  "));

        let named = case.create_on("ses_named", kind.provider());
        case.store.update(&named, kuvo_agents::session_store::SessionPatch {
            title: Some("User supplied".into()), ..Default::default()
        }).await.unwrap().unwrap();
        case.send(&named, "A new request", Delivery::Steer).await;
        case.settled(&named, 1).await;
        let saved = header(&case, &named).await;
        assert_eq!(saved["title"], "User supplied");
        assert!(saved["firstMessageTitleHash"].is_null());
    }
}

#[tokio::test]
async fn a_posted_answer_keeps_its_message_id_across_restart_during_steer() {
    use kuvo_agents::session::Answer;
    let mut case = Case::new().await;
    let id = case.create("ses_posted");
    let key = post_size(&case, &id).await;
    let message = key.posted_message();

    let handover = case.hands_over().await;
    drop(case.next(handover).await);
    let mut pending = case.runs.asks().pending();
    answered(pending.wait_for(|cards| cards.contains_key(&key))).await.unwrap();
    case.with(|script| {
        script.mode = Mode::Works;
        script.steering = Steering::InDoubt;
        script.receipts = true;
    });
    let first = case.send(&id, "other work", Delivery::Steer).await;
    turn_started(&mut case.events, &id).await;
    case.runs.reply_question(key, Answer::Submitted(
        json!({"size":"Large"}).as_object().unwrap().clone(),
    )).await.unwrap();
    until("the handoff", || case.with(|script| script.asked) == 1).await;
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    let waiting = case.inbox(&id).await;
    assert_eq!(waiting[0].steer_receipt.as_ref().unwrap().receipt.message, message);
    let mut previous = case.runs.events();
    case.store = SessionStore::new(case.root.join("agents/sessions"));
    case.restart().await;
    answered(async {
        while !matches!(previous.recv().await, Err(tokio::sync::broadcast::error::RecvError::Closed)) {}
    }).await;
    case.with(|script| script.resolve = Some(false));
    case.settled(&id, 2).await;
    let turns = case.with(|script| script.turns.clone());
    assert_eq!(turns.iter().map(|(id, _)| id).collect::<Vec<_>>(), [&first, &message]);
    assert_eq!(case.runs(), ["other work\n\n[Still open: question. my_asks lists or withdraws them.]", "Which size?\nLarge"]);
    assert!(case.runs.asks().pending().borrow().is_empty());
    assert!(case.inbox(&id).await.is_empty());
}


async fn post_size(case: &Case, id: &str) -> kuvo_agents::live_asks::AskKey {
    use kuvo_agents::session::{Field, FieldKind, QuestionAsk};
    let turn = case.runs.asks().for_turn(id.to_owned(), "msg_first".into());
    turn.post_question(QuestionAsk {
        id: "call_one".into(),
        title: "Size".into(),
        fields: vec![Field {
            key: "size".into(),
            title: None,
            description: Some("Which size?".into()),
            required: true,
            kind: FieldKind::String { options: vec![], custom: true, format: None },
        }],
        tool_call_id: None,
        metadata: Default::default(),
    }).await.unwrap();
    turn.end().await.unwrap();
    let key = case.runs.asks().pending().borrow().keys().next().unwrap().clone();
    key
}

#[tokio::test]
async fn open_asks_do_not_add_a_reminder_to_automatic_turns_or_steers() {
    let mut case = Case::new().await;
    let id = case.create("ses_automatic");
    post_size(&case, &id).await;
    case.with(|s| { s.mode = Mode::Works; s.steering = Steering::Takes; });
    case.hears(&id, "[Message from Mira] Finished", Delivery::Steer).await;
    turn_started(&mut case.events, &id).await;
    let input = background_result(1, kuvo_store::message_origin::routine_at());
    case.runs.prompt(id.clone(), input, None).await.unwrap();
    until("the command result", || case.with(|s| !s.steered.is_empty())).await;
    case.hears(&id, "[Wake-up] Time for the report", Delivery::Steer).await;
    until("the wake", || case.with(|s| s.steered.len() == 2)).await;
    assert!(!case.runs()[0].contains("my_asks"));
    case.with(|s| assert!(s.steered.iter().all(|text| !text.contains("my_asks")), "{:?}", s.steered));
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
}

#[tokio::test]
async fn only_the_asking_agent_hears_what_is_still_open_when_the_person_writes() {
    let mut case = Case::new().await;
    let id = case.create("ses_open");
    let other = case.create("ses_elsewhere");
    let key = post_size(&case, &id).await;
    case.send(&other, "Hello", Delivery::Steer).await;
    case.settled(&other, 1).await;
    case.with(|script| {
        script.mode = Mode::Works;
        script.steering = Steering::Takes;
    });
    let sent = case.send(&id, "Use medium", Delivery::Steer).await;
    turn_started(&mut case.events, &id).await;
    let steered = case.send(&id, "I've set it already", Delivery::Steer).await;
    until("the steer", || case.with(|s| !s.steered.is_empty())).await;
    assert!(case.with(|s| s.steered[0].contains("my_asks")));
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert_eq!(case.runs()[0], "Hello");
    assert!(case.runs()[1].contains("my_asks"), "{:?}", case.runs());
    let rows = case.rows(&id).await;
    assert_eq!(rows.iter().find(|row| row["id"] == sent).unwrap()["text"], "Use medium");
    assert_eq!(rows.iter().find(|row| row["id"] == steered).unwrap()["text"], "I've set it already");
    let book = case.runs.asks();
    let (token, title) = book.open_for(&id).pop().unwrap();
    assert_eq!(title, "Which size?");
    assert!(book.open_for(&other).is_empty());
    assert!(book.withdraw(&other, &token).await.is_err());
    let mut ended = book.ended();
    book.withdraw(&id, &token).await.unwrap();
    assert!(ended.recv().await.unwrap().reply.is_none());
    assert!(case.runs.reply_question_by(key, kuvo_agents::session::Answer::Submitted(
        json!({"size":"Large"}).as_object().unwrap().clone(),
    ), Some("Mira")).await.is_err());
    assert!(case.inbox(&id).await.is_empty());
    case.send(&id, "Thanks", Delivery::Steer).await;
    case.settled(&id, 2).await;
    assert_eq!(case.runs()[2], "Thanks");
}

#[tokio::test]
async fn a_posted_answer_and_withdrawal_cannot_both_enter_the_conversation() {
    for answer_first in [false, true] {
        let mut case = Case::new().await;
        let id = case.create("ses_race");
        let key = post_size(&case, &id).await;
        let message = key.posted_message();
        let (answered, withdrawn) = {
            let book = case.runs.asks();
            let token = book.open_for(&id).remove(0).0;
            let answer = case.runs.reply_question(key, kuvo_agents::session::Answer::Submitted(
                json!({"size":"Large"}).as_object().unwrap().clone(),
            ));
            let withdraw = book.withdraw(&id, &token);
            tokio::pin!(answer, withdraw);
            // Pause each contender after it starts, before either can finish.
            if answer_first {
                assert!(futures_util::poll!(&mut answer).is_pending());
                assert!(futures_util::poll!(&mut withdraw).is_pending());
            } else {
                assert!(futures_util::poll!(&mut withdraw).is_pending());
                assert!(futures_util::poll!(&mut answer).is_pending());
            }
            tokio::join!(answer, withdraw)
        };
        assert_eq!(answered.is_ok(), answer_first);
        assert_eq!(withdrawn.is_ok(), !answer_first);
        assert!(case.runs.asks().pending().borrow().is_empty());
        if answer_first {
            case.settled(&id, 1).await;
            assert_eq!(case.runs(), ["Which size?\nLarge"]);
        }
        assert_eq!(case.rows(&id).await.iter().any(|row| row["id"] == message), answer_first);
        assert!(case.inbox(&id).await.is_empty());
    }
}

#[tokio::test]
async fn stop_preserves_a_posted_answer_to_an_earlier_turn() {
    let mut case = Case::new().await;
    let id = case.create("ses_other_turn");
    let key = post_size(&case, &id).await;
    let message = key.posted_message();
    case.with(|script| {
        script.mode = Mode::Works;
        script.steering = Steering::TurnsAway;
    });
    case.send(&id, "other work", Delivery::Steer).await;
    turn_started(&mut case.events, &id).await;
    case.runs.reply_question(key, kuvo_agents::session::Answer::Submitted(
        json!({"size":"Large"}).as_object().unwrap().clone(),
    )).await.unwrap();
    until("the handoff", || case.with(|script| script.asked) > 0).await;
    assert!(case.runs.interrupt(id.clone()).await.unwrap());
    case.settled(&id, 1).await;
    assert!(case.inbox(&id).await.iter().any(|input| input.id == message));
    case.with(|script| script.mode = Mode::Replies);
    case.runs.set_delivery(id.clone(), message, Delivery::Steer, false).await.unwrap();
    case.settled(&id, 2).await;
    assert_eq!(case.runs(), ["other work\n\n[Still open: question. my_asks lists or withdraws them.]", "Which size?\nLarge"]);
}

#[tokio::test]
async fn a_posted_answer_starts_after_an_unrelated_turn_fails() {
    let mut case = Case::new().await;
    let id = case.create("ses_late_answer");
    let key = post_size(&case, &id).await;
    let message = key.posted_message();
    case.with(|script| {
        script.mode = Mode::Works;
        script.steering = Steering::Never;
    });
    let first = case.send(&id, "other work", Delivery::Steer).await;
    turn_started(&mut case.events, &id).await;
    case.runs.reply_question(key, kuvo_agents::session::Answer::Submitted(
        json!({"size":"Large"}).as_object().unwrap().clone(),
    )).await.unwrap();
    case.with(|script| script.mode = Mode::Replies);
    case.release(Outcome::Failed(TurnError {
        kind: "agent".into(), message: "failed".into(), status: None, limit: None,
    }));
    case.settled(&id, 2).await;
    let ids = case.with(|script| script.turns.iter().map(|t| t.0.clone()).collect::<Vec<_>>());
    assert_eq!(ids, [first, message]);
    assert!(case.inbox(&id).await.is_empty());
}

#[tokio::test]
async fn an_automatic_summary_started_at_the_limit_is_stored_as_automatic() {
    let mut case = Case::new_on(AgentKind::Antigravity).await;
    let id = case.create_on("ses_auto_summary", AgentKind::Antigravity.provider());
    let file = case.root.join("agents/sessions").join(&id).join("session.json");
    let mut header: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    header["context"] = json!({"used": 450_000, "window": 1_000_000});
    std::fs::write(&file, header.to_string()).unwrap();
    case.send(&id, "a long conversation", Delivery::Steer).await;
    let summary = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(row) = case
                .rows(&id)
                .await
                .into_iter()
                .rev()
                .find(|row| row["type"] == "compaction" && row["status"] == "completed")
            {
                break row;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the automatic summary never finished");
    assert_eq!(summary["reason"], "auto");
}

/// `id`'s transcript database taken by another connection, as another writer takes it, until
/// it's dropped.
fn hold_database(case: &Case, id: &str) -> rusqlite::Connection {
    let file = case.root.join("agents/sessions").join(id).join("messages-v1.sqlite");
    let db = rusqlite::Connection::open(file).unwrap();
    db.busy_timeout(Duration::from_secs(5)).unwrap();
    db.execute_batch("BEGIN EXCLUSIVE").unwrap();
    db
}

/// What the agent's steps in `id` say, as saved.
async fn saved_words(case: &Case, id: &str) -> String {
    case.rows(id)
        .await
        .iter()
        .filter(|row| row["type"] == "assistant")
        .flat_map(|row| row["content"].as_array().cloned().unwrap_or_default())
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str().map(str::to_owned))
        .collect()
}

/// A turn under way in a conversation of its own, its first words ("working") saved.
async fn working(case: &mut Case, id: &str) -> String {
    case.with(|script| script.mode = Mode::Works);
    let id = case.create(id);
    case.send(&id, "work", Delivery::Steer).await;
    for _ in 0..500 {
        if saved_words(case, &id).await == "working" {
            return id;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("its first words weren't saved");
}

/// A message sent with Send Now: it stays in its line until its agent is seen to start it.
async fn sent_now(case: &Case, id: &str) -> String {
    let mut input = Input::new("msg_work".into(), "work".into(), vec![], Delivery::Steer);
    input.send_now = true;
    case.runs.prompt(id.into(), input.clone(), None).await.unwrap();
    input.id
}

/// The agent says `words` in the turn under way, as it streams them.
async fn says(case: &Case, words: &str) {
    let sink = case.with(|script| script.sink.clone().and_then(|sink| sink.upgrade())).unwrap();
    sink.event(EventEnvelope {
        position: None,
        delivery: kuvo_agents::session::Delivery::Live,
        event: TurnEvent::TextDelta { kind: TextKind::Text, block: None, delta: words.into() },
    })
    .await
    .expect("its words were refused while its database was held");
}

// Another writer holding a conversation's database for a few seconds (a client's long write)
// ended the turn under way as unwritable, and what it said since its last save was lost.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_keeps_every_word_while_its_database_is_held_five_seconds() {
    let mut case = Case::new().await;
    let id = working(&mut case, "ses_held_words").await;
    let held = hold_database(&case, &id);
    let since = std::time::Instant::now();
    let mut said = "working".to_owned();
    for word in 0..20 {
        let word = format!(" {word}");
        says(&case, &word).await;
        said.push_str(&word);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // It ends while its database is still held: its end waits too.
    case.release(Outcome::Succeeded);
    tokio::time::sleep(Duration::from_secs(5).saturating_sub(since.elapsed())).await;
    assert!(case.runs.running().contains(&id), "its turn ended while its database was held");
    assert_eq!(saved_words(&case, &id).await, "working");
    drop(held);

    case.settled(&id, 1).await;
    assert_eq!(case.idles(&id).await[0]["outcome"], "succeeded");
    assert_eq!(saved_words(&case, &id).await, said);
}

// A Stop ends a turn waiting for its held database at once, not after the wait's thirty seconds.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_ends_a_turn_waiting_for_its_held_database_at_once() {
    let mut case = Case::new().await;
    let id = working(&mut case, "ses_held_stop").await;
    let held = hold_database(&case, &id);
    for _ in 0..15 {
        says(&case, " before the stop").await;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(case.runs.running().contains(&id), "its turn ended while its database was held");

    let stopping = std::time::Instant::now();
    answered(case.runs.interrupt(id.clone())).await.unwrap();
    turn_idle(&mut case.events, &id).await;
    // (Its wait alone would have gone on for thirty seconds, and a try already under way for
    // seconds more.)
    assert!(stopping.elapsed() < Duration::from_secs(2), "{:?}", stopping.elapsed());
    assert_eq!(case.with(|script| script.stops), 1);
    // (What it said since couldn't be saved with its database held: what was saved stays.)
    drop(held);
    assert_eq!(saved_words(&case, &id).await, "working");
}

// The accepted start tells its line the message is in the conversation: never before its row and
// first words are on disk, however long another holds its database.
#[tokio::test(flavor = "multi_thread")]
async fn a_turns_start_is_settled_only_once_it_is_saved_while_its_database_is_held() {
    let mut case = Case::new().await;
    let words = Arc::new(Notify::new());
    case.with(|script| {
        script.mode = Mode::Works;
        script.words = Some(words.clone());
    });
    let id = case.create("ses_held_start");
    let turn = sent_now(&case, &id).await;
    until("its agent", || case.runs().len() == 1).await;
    let waits = |line: Vec<Input>| line.iter().any(|input| input.id == turn);
    assert!(waits(case.inbox(&id).await), "settled before its agent began");

    let held = hold_database(&case, &id);
    words.notify_one();
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(case.runs.running().contains(&id), "its turn ended while its database was held");
    assert!(waits(case.inbox(&id).await), "its start was settled before it was saved");
    drop(held);

    for _ in 0..500 {
        if !waits(case.inbox(&id).await) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!waits(case.inbox(&id).await), "its start was never settled");
    assert_eq!(saved_words(&case, &id).await, "working");
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    assert_eq!(case.idles(&id).await[0]["outcome"], "succeeded");
}

// An update while a turn's start waits for its held database: the resident's handover and its
// agent (which an update freezes for the next resident) aren't kept waiting past their two
// seconds each, and the start the database refused isn't settled.
#[tokio::test(flavor = "multi_thread")]
async fn an_update_doesnt_wait_for_a_turns_held_database() {
    let case = Case::new().await;
    let words = Arc::new(Notify::new());
    case.with(|script| {
        script.mode = Mode::Works;
        script.words = Some(words.clone());
    });
    let id = case.create("ses_held_update");
    let turn = sent_now(&case, &id).await;
    until("its agent", || case.runs().len() == 1).await;
    let held = hold_database(&case, &id);
    words.notify_one();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(case.runs.running().contains(&id), "its turn ended while its database was held");

    let since = std::time::Instant::now();
    case.hands_over().await;
    assert!(since.elapsed() < Duration::from_secs(2), "{:?}", since.elapsed());
    // Its words, waiting for their save as the update came, are answered: an agent is frozen
    // between two of its events.
    let since = std::time::Instant::now();
    answered(words.notified()).await;
    assert!(since.elapsed() < Duration::from_secs(2), "its agent waited {:?}", since.elapsed());
    assert!(
        case.inbox(&id).await.iter().any(|input| input.id == turn),
        "its start was settled before it was saved"
    );
    drop(held);
}

// A Stop while a turn's start waits for its held database, with more of its words already on
// their way: each of them is kept as it comes, not tried for a second, so the turn still ends at
// once. Its start, never saved, isn't settled: its message stays in its line.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_while_a_turns_start_waits_for_its_held_database_ends_it_at_once() {
    let mut case = Case::new().await;
    let words = Arc::new(Notify::new());
    case.with(|script| {
        script.mode = Mode::Works;
        script.words = Some(words.clone());
    });
    let id = case.create("ses_held_start_stop");
    let turn = sent_now(&case, &id).await;
    until("its agent", || case.runs().len() == 1).await;
    let held = hold_database(&case, &id);
    words.notify_one();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let sink = case.with(|script| script.sink.clone().and_then(|sink| sink.upgrade())).unwrap();
    for word in 0..10 {
        let sink = sink.clone();
        tokio::spawn(async move {
            let _ = sink
                .event(EventEnvelope {
                    position: None,
                    delivery: kuvo_agents::session::Delivery::Live,
                    event: TurnEvent::TextDelta { kind: TextKind::Text, block: None, delta: format!(" {word}") },
                })
                .await;
        });
    }
    drop(sink);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(case.runs.running().contains(&id), "its turn ended while its database was held");

    let stopping = std::time::Instant::now();
    answered(case.runs.interrupt(id.clone())).await.unwrap();
    turn_idle(&mut case.events, &id).await;
    assert!(stopping.elapsed() < Duration::from_secs(6), "{:?}", stopping.elapsed());
    drop(held);
    assert!(case.inbox(&id).await.iter().any(|input| input.id == turn), "its unsaved start was settled");
}

// The four adapters with question cards share this posted-answer path. Cursor's
// SDK sidecar exposes no native question form.
#[tokio::test]
async fn posted_answers_in_the_conversation_keep_their_author_and_are_readable_by_old_clients() {
    use kuvo_agents::session::Answer;
    for kind in AgentKind::ALL.into_iter().filter(|kind| *kind != AgentKind::Cursor) {
        let mut case = Case::new_on(kind).await;
        let id = case.create_on("ses_answer", provider_for(kind));
        let key = post_size(&case, &id).await;
        let message = key.posted_message();
        let answer = Answer::Submitted(json!({"size":"Large"}).as_object().unwrap().clone());
        let lead = matches!(kind, AgentKind::Codex | AgentKind::OpenCode);
        if lead {
            case.runs.reply_question_by(key, answer, Some("Mira")).await.unwrap();
        } else {
            case.runs.reply_question(key, answer).await.unwrap();
        }
        case.settled(&id, 1).await;
        assert_eq!(case.runs(), ["Which size?\nLarge"]);

        // Read through the original message page and the pre-change note shape.
        let raw = case.rows(&id).await;
        let row = raw.iter().find(|row| row["id"] == message).unwrap();
        #[derive(serde::Deserialize)]
        struct OldNote { note: String }
        let old: OldNote = serde_json::from_value(row["metadata"]["kuvo"].clone()).unwrap();
        assert_eq!(old.note, "askAnswer");
        assert_eq!(row["type"], "user");
        assert_eq!(row["text"], "Which size?\nLarge");
        assert!(case.runs.asks().withdraw(&id, &message).await.is_err());
        let saved = &row["metadata"]["kuvo"]["questionAnswer"];
        assert_eq!(saved["by"], if lead { json!("Mira") } else { Value::Null });
        assert_eq!(saved["id"], "call_one");
        assert_eq!(row["metadata"]["kuvo"]["person"], !lead, "a lead's answer isn't the person's");
        let page = case.store.conversation_page(&id, None, 20, MessageOrder::NewestFirst)
            .await.unwrap().unwrap();
        let cards: Vec<_> = page.messages.iter().filter_map(|row| row["metadata"]["kuvo"]["news"].as_array()).flatten().collect();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0]["title"], "Which size?");
        let said = cards[0]["said"].as_str().unwrap();
        assert_eq!(said.matches("Large").count(), 1);
        assert_eq!(said.contains("Mira"), lead);
        assert_ne!(said.trim(), "Large");
    }
}

/// The person's plans, as a suggestion's model is held on them.
#[derive(Default)]
struct StandPlans(
    Mutex<Option<kuvo_agents::suggestions::Held>>,
    Mutex<Vec<String>>,
    Mutex<Vec<(String, String, u64, u64)>>,
);

impl kuvo_agents::suggestions::Plans for StandPlans {
    /// (As the box reads a bot's: `kuvo_engine::bot_turns`.)
    fn tells_person(&self, _: &Value, rows: &[Value], end: usize, _: bool) -> bool {
        let turn = rows[end + 1..].iter().take_while(|row| row["type"] != "idle");
        !turn.filter_map(|row| row["text"].as_str()).any(|text| text.contains("[note]") || text.starts_with("[Group chat"))
    }

    fn job(&self, header: &Value) -> Option<String> {
        (header["metadata"]["kuvo"]["bot"] == "bot_ada").then(|| "Keeps the build green.".into())
    }

    fn held(&self, _: &str, _: &str, session: Option<&str>) -> Option<kuvo_agents::suggestions::Held> {
        self.1.lock().unwrap().extend(session.map(str::to_owned));
        self.0.lock().unwrap().clone()
    }

    fn spent(&self, session: &str, model: &kuvo_agents::session::ModelRef, usage: kuvo_agents::session::Usage) {
        self.2.lock().unwrap().push((session.into(), model.provider.clone(), usage.input, usage.output));
    }
}

struct Suggesting {
    case: Case,
    agents: ResidentAgents,
    plans: Arc<StandPlans>,
    suggestions: kuvo_agents::suggestions::Suggestions,
}

type Shown = tokio::sync::watch::Receiver<Option<kuvo_agents::suggestions::Suggestion>>;

impl Suggesting {
    /// A computer whose person picked `stand-mini` for suggestions, which answers `answer`.
    async fn new(answer: &str) -> Self {
        let mut case = Case::new().await;
        let home = kuvo_store::home::Home::new(case.root.clone()).unwrap();
        let factories = HashMap::from([(AgentKind::Codex, Arc::new(Stand(case.script.clone())) as Arc<dyn Factory>)]);
        let (agents, _) = ResidentAgents::start(Runtime::for_home(&home), factories).await.unwrap();
        case.runs = SessionRuns::start_after(agents.clone(), case.store.clone(), case.root.clone(), ConfigLocation::Machine, Update::default());
        case.events = case.runs.events();
        case.with(|script| {
            script.judgment = Some(answer.into());
            script.models = Some(vec![kuvo_agents::catalog::Model {
                id: "stand-mini".into(), efforts: vec!["high".into(), "low".into()], ..Default::default()
            }]);
        });
        let plans = Arc::new(StandPlans::default());
        let suggestions = kuvo_agents::suggestions::Suggestions::start(
            agents.clone(), case.store.clone(), case.runs.clone(), case.root.clone(), false, plans.clone(),
        );
        let made = Self { case, agents, plans, suggestions };
        made.pick(Some("codex-cli/stand-mini"));
        made
    }

    fn pick(&self, model: Option<&str>) {
        self.picked_elsewhere(model);
        self.suggestions.setting_changed();
    }

    /// As the setup writes what another computer chose.
    fn picked_elsewhere(&self, model: Option<&str>) {
        let settings = model.map_or(json!({}), |model| json!({"suggestion_model": model}));
        kuvo_store::settings::save(&self.case.root, settings.as_object().unwrap()).unwrap();
    }

    fn asked(&self) -> usize {
        self.case.with(|script| script.judged.len())
    }

    /// Nothing more was asked for than those `asked`, and `now` shows: another conversation, open
    /// too, got its own after whatever came before.
    async fn still_only(&mut self, asked: usize, shown: &Shown, now: Option<&kuvo_agents::suggestions::Suggestion>) {
        let mode = self.case.with(|script| std::mem::replace(&mut script.mode, Mode::Replies));
        let other = self.case.create(&format!("ses_witness{}", self.case.sent));
        let mut witness = self.suggestions.watch(&other);
        self.case.send(&other, "Fix the witness", Delivery::Steer).await;
        suggested(&mut witness).await;
        self.case.with(|script| script.mode = mode);
        assert_eq!((self.asked(), shown.borrow().as_ref()), (asked + 1, now));
    }

    /// One more answered message, and one the suggestions had every chance to follow: a second
    /// conversation, open too, gets its suggestion after it.
    async fn nothing_for(&mut self, shown: &mut Shown) {
        assert_eq!(shown.borrow().clone(), None);
        let before = self.asked();
        let other = self.case.create(&format!("ses_witness{}", self.case.sent));
        let mut witness = self.suggestions.watch(&other);
        self.case.send(&other, "Fix the witness", Delivery::Steer).await;
        suggested(&mut witness).await;
        assert_eq!(self.asked(), before + 1, "only the other conversation's was asked for");
        assert_eq!(shown.borrow().clone(), None);
    }
}

async fn suggested(shown: &mut Shown) -> kuvo_agents::suggestions::Suggestion {
    let found = tokio::time::timeout(Duration::from_secs(10), shown.wait_for(Option::is_some)).await;
    found.expect("a suggestion comes").unwrap().clone().unwrap()
}

async fn wait_for_title(case: &Case, id: &str, title: &str) {
    let path = case.root.join("agents/sessions").join(id).join("session.json");
    until(title, || serde_json::from_slice::<Value>(&std::fs::read(&path).unwrap()).unwrap()["title"] == title).await;
}

#[tokio::test]
async fn session_title_after_an_answer_is_separate_from_suggestions_and_the_turn() {
    let mut on = Suggesting::new("“Checkout on mobile.”").await;
    on.pick(None);
    on.suggestions.name_sessions();
    let main = on.case.create("ses_parent");
    let side = on.case.create_side(&main, "ses_mobile");
    on.case.send(&side, "Fix the payment form", Delivery::Steer).await;
    on.case.settled(&side, 1).await;
    wait_for_title(&on.case, &side, "Checkout on mobile").await;
    let (prompt, model) = on.case.with(|s| s.judged[0].clone());
    assert_eq!(model, "stand-mini");
    assert_eq!(on.case.with(|s| s.judged_at.clone()), [Some("low".into())]);
    assert_eq!(*on.plans.2.lock().unwrap(), [(side.clone(), "codex-cli".to_owned(), 42, 5)]);
    assert!(prompt.contains("Fix the payment form") && prompt.contains("on: Fix the payment form"));
    assert!(header(&on.case, &side).await["firstMessageTitleHash"].is_null());
    assert!(!json!(on.case.rows(&side).await).to_string().contains("Checkout on mobile"));
    on.case.send(&side, "A second turn", Delivery::Steer).await;
    on.case.settled(&side, 2).await;
    assert_eq!(on.asked(), 1);
}

#[tokio::test]
async fn session_title_for_a_file_uses_the_answer_without_the_file_or_added_text() {
    let mut on = Suggesting::new("Lease renewal dates").await;
    on.suggestions.name_sessions();
    let id = on.case.create("ses_lease");
    on.case.with(|s| s.mode = Mode::Works);
    let file = json!({"name":"plan.pdf","mime":"application/pdf","uri":"file:///tmp/plan.pdf"});
    let mut input = Input::new("msg_pdf".into(),
        "[plan.pdf]\n\n<attached-files>\n/tmp/plan.pdf\n</attached-files>".into(), vec![file], Delivery::Steer);
    input.metadata = json!({"kuvo":{"person":true,"parts":{"words":"[plan.pdf]"}}}).as_object().cloned();
    on.case.runs.prompt(id.clone(), input, None).await.unwrap();
    until("the answer", || on.case.with(|s| s.spoke == 1)).await;
    on.case.release(Outcome::Succeeded);
    on.case.settled(&id, 1).await;
    wait_for_title(&on.case, &id, "Lease renewal dates").await;
    let prompt = on.case.with(|s| s.judged[0].0.clone());
    let input: Value = serde_json::from_str(prompt.lines().last().unwrap()).unwrap();
    assert_eq!(input, json!({"message":"","answer":"working"}));
}

#[tokio::test]
async fn session_title_for_an_old_opening_waits_for_another_answer() {
    let mut on = Suggesting::new("Fixing the violin").await;
    let id = on.case.create("ses_old");
    on.case.send(&id, "Violin repair", Delivery::Steer).await;
    on.case.settled(&id, 1).await;
    on.suggestions.name_sessions();
    assert_eq!(header(&on.case, &id).await["title"], "Violin repair");
    assert_eq!(on.asked(), 0);
    on.case.send(&id, "Tell me more", Delivery::Steer).await;
    on.case.settled(&id, 2).await;
    wait_for_title(&on.case, &id, "Fixing the violin").await;
    let prompt = on.case.with(|s| s.judged[0].0.clone());
    assert!(prompt.contains("Violin repair") && !prompt.contains("Tell me more"));
}

#[tokio::test]
async fn session_title_never_calls_for_bot_work_or_for_a_named_session() {
    let mut on = Suggesting::new("Only the witness").await;
    on.suggestions.name_sessions();
    for (id, notes, title) in [
        ("ses_bot", json!({"bot":"bot_ada"}), None),
        ("ses_work", json!({"startedBy":"ses_bot","by":{"bot":"bot_ada"}}), Some("Assigned")),
        ("ses_untitled", json!({"startedBy":"ses_bot"}), None),
        ("ses_side", json!({"sideOf":"ses_bot"}), None),
        ("ses_group", json!({"groupChatAdmission":"task"}), None),
        ("ses_child", json!({}), None),
        ("ses_named", json!({}), Some("My name")),
    ] {
        let id = on.case.create(id);
        on.case.store.update(&id, kuvo_agents::session_store::SessionPatch {
            metadata: json!({"kuvo":notes,"kuvoSubagent":id == "ses_child"}).as_object().cloned(),
            title: title.map(str::to_owned), ..Default::default()
        }).await.unwrap();
        if id == "ses_untitled" {
            let mut task = Input::new("msg_task".into(), "[Message from Ada · ses_bot] (Your starter)\n\nFirst words".into(), vec![], Delivery::Steer);
            task.metadata = json!({"kuvo":{"person":false, "parts":{"mail":{"session":"ses_bot","name":"Ada"},"words":"First words"}}}).as_object().cloned();
            on.case.runs.prompt(id.clone(), task, None).await.unwrap();
        } else {
            on.case.send(&id, "First words", Delivery::Steer).await;
        }
        on.case.settled(&id, 1).await;
    }
    let witness = on.case.create("ses_witness");
    on.case.send(&witness, "A normal question", Delivery::Steer).await;
    on.case.settled(&witness, 1).await;
    wait_for_title(&on.case, &witness, "Only the witness").await;
    assert_eq!(on.asked(), 1);
    assert!(header(&on.case, "ses_bot").await["title"].is_null());
    assert_eq!(header(&on.case, "ses_work").await["title"], "Assigned");
    assert_eq!(header(&on.case, "ses_untitled").await["title"], "First words");
    assert_eq!(header(&on.case, "ses_named").await["title"], "My name");
}

#[tokio::test]
async fn session_title_retries_once_on_the_next_answer_after_a_connection_failure() {
    let mut on = Suggesting::new("OFFLINE").await;
    on.suggestions.name_sessions();
    let id = on.case.create("ses_offline");
    on.case.send(&id, "The first question", Delivery::Steer).await;
    on.case.settled(&id, 1).await;
    let path = on.case.root.join("agents/sessions").join(&id).join("session.json");
    until("eligible for retry", || serde_json::from_slice::<Value>(&std::fs::read(&path).unwrap()).unwrap()["titleRequest"] == "retry").await;
    on.case.with(|s| s.judgment = Some("An improved title".into()));
    on.case.send(&id, "Another question", Delivery::Steer).await;
    on.case.settled(&id, 2).await;
    wait_for_title(&on.case, &id, "An improved title").await;
    assert_eq!(on.asked(), 2);
    on.case.with(|s| assert_eq!(s.judged[0], s.judged[1]));
}

#[tokio::test]
async fn session_title_in_flight_cannot_hold_the_turn_or_overwrite_a_rename() {
    let mut on = Suggesting::new("Generated name").await;
    on.suggestions.name_sessions();
    let id = on.case.create("ses_renamed");
    let gate = Arc::new(Notify::new());
    let began = on.case.with(|s| {
        s.judgment_gate = Some(gate.clone());
        s.judgment_started.clone()
    });
    on.case.send(&id, "Fix this", Delivery::Steer).await;
    on.case.settled(&id, 1).await;
    tokio::time::timeout(Duration::from_secs(10), began.notified()).await.unwrap();
    on.case.send(&id, "Continue", Delivery::Steer).await;
    on.case.settled(&id, 2).await;
    on.case.store.update(&id, kuvo_agents::session_store::SessionPatch {
        title: Some("I chose this".into()), ..Default::default()
    }).await.unwrap();
    gate.notify_one();
    on.case.with(|s| s.judgment_gate = None);
    let witness = on.case.create("ses_next");
    on.case.send(&witness, "Another task", Delivery::Steer).await;
    on.case.settled(&witness, 1).await;
    wait_for_title(&on.case, &witness, "Generated name").await;
    assert_eq!(on.asked(), 2);
    assert_eq!(header(&on.case, &id).await["title"], "I chose this");
}

#[tokio::test]
async fn session_title_ignores_a_stop_and_automated_turns_then_uses_the_first_answer() {
    let mut on = Suggesting::new("River colours").await;
    let id = on.case.create("ses_stopped");
    on.suggestions.name_sessions();
    on.case.with(|s| s.mode = Mode::Works);
    on.case.send(&id, "Stopped request", Delivery::Steer).await;
    turn_started(&mut on.case.events, &id).await;
    on.case.runs.interrupt(id.clone()).await.unwrap();
    on.case.settled(&id, 1).await;
    on.case.with(|s| s.mode = Mode::Replies);
    on.case.hears(&id, "[Wake-up] Clock", Delivery::Steer).await;
    on.case.settled(&id, 2).await;
    on.case.hears(&id, "[Message from Ada] A note", Delivery::Steer).await;
    on.case.settled(&id, 3).await;
    on.case.send(&id, "Why blue?", Delivery::Steer).await;
    on.case.settled(&id, 4).await;
    wait_for_title(&on.case, &id, "River colours").await;
    assert_eq!(on.asked(), 1);
    let prompt = on.case.with(|s| s.judged[0].0.clone());
    assert!(prompt.contains("on: Why blue?"));
    assert!(!prompt.contains("Clock") && !prompt.contains("Ada") && !prompt.contains("Stopped request"));
}

#[tokio::test]
async fn session_title_keeps_the_provisional_name_after_bad_output_or_a_second_failure() {
    for output in ["Here is a title:\nA second line", "ERROR", "OFFLINE"] {
        let mut on = Suggesting::new(output).await;
        on.suggestions.name_sessions();
        let id = on.case.create("ses_bad");
        on.case.send(&id, "First request", Delivery::Steer).await;
        on.case.settled(&id, 1).await;
        until("the first attempt", || on.asked() == 1).await;
        if output == "OFFLINE" {
            let file = on.case.root.join("agents/sessions").join(&id).join("session.json");
            until("the retry", || serde_json::from_slice::<Value>(&std::fs::read(&file).unwrap()).unwrap()["titleRequest"] == "retry").await;
            on.case.send(&id, "Another turn", Delivery::Steer).await;
            on.case.settled(&id, 2).await;
            until("the second attempt", || on.asked() == 2).await;
        }
        let attempts = on.asked();
        on.case.with(|s| s.judgment = Some("Witness only".into()));
        on.case.send(&id, "Third turn", Delivery::Steer).await;
        on.case.settled(&id, attempts + 1).await;
        let witness = on.case.create("ses_next");
        on.case.send(&witness, "Another task", Delivery::Steer).await;
        on.case.settled(&witness, 1).await;
        wait_for_title(&on.case, &witness, "Witness only").await;
        assert_eq!(on.asked(), attempts + 1);
        assert_eq!(header(&on.case, &id).await["title"], "First request");
    }
}

// The answer to a typed message, in a conversation somebody has open, gets one suggestion: from
// the last words alone, at the model's least effort. The next message takes it away at once.
#[tokio::test]
async fn an_answered_message_gets_one_suggestion_until_the_next_one() {
    let mut on = Suggesting::new("Run the tests again").await;
    let id = on.case.create("ses_suggests");
    let mut shown = on.suggestions.watch(&id);
    let turn = on.case.send(&id, "Fix the login", Delivery::Steer).await;
    let first = suggested(&mut shown).await;
    assert_eq!((first.id.as_str(), first.text.as_str()), (turn.as_str(), "Run the tests again"));
    let (prompt, model) = on.case.with(|script| script.judged[0].clone());
    assert!(prompt.contains("Fix the login") && prompt.contains("on: Fix the login"));
    assert_eq!((model.as_str(), on.case.with(|script| script.judged_at[0].clone())), ("stand-mini", Some("low".into())));
    // Nothing of it is in the conversation.
    assert!(!json!(on.case.rows(&id).await).to_string().contains("Run the tests again"));
    on.case.with(|script| script.mode = Mode::Works);
    on.case.send(&id, "And the logout", Delivery::Steer).await;
    tokio::time::timeout(Duration::from_secs(10), shown.wait_for(Option::is_none)).await.unwrap().unwrap();
    // Stopped, it isn't followed by one.
    until("the second turn", || on.case.runs().len() == 2).await;
    on.case.runs.interrupt(id.clone()).await.unwrap();
    turn_idle(&mut on.case.events, &id).await;
    on.case.with(|script| script.mode = Mode::Replies);
    on.nothing_for(&mut shown).await;
}

// Beside what was said last, it's made from what they wrote before that, whole and in order, and
// from what the conversation is for.
#[tokio::test]
async fn a_suggestion_knows_how_they_write_and_what_the_conversation_is_for() {
    let mut on = Suggesting::new("Run the tests again").await;
    let long = format!("{} end", "word ".repeat(400));
    for (id, about) in [("ses_titled", Some("The login page")), ("ses_ada", Some("Keeps the build green.")), ("ses_new", None)] {
        let id = on.case.create(id);
        let file = on.case.root.join("agents/sessions").join(&id).join("session.json");
        let mut header: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        match id.as_str() {
            "ses_titled" => header["title"] = json!("The login page"),
            "ses_ada" => header["metadata"] = json!({"kuvo": {"bot": "bot_ada"}}),
            // (One with no job yet.)
            _ => header["metadata"] = json!({"kuvo": {"bot": "bot_new"}}),
        }
        std::fs::write(&file, header.to_string()).unwrap();
        for n in 0..20 {
            // (Each turn over before the next message: what's waited for below is the suggestion alone.)
            on.case.send(&id, &if n == 10 { long.clone() } else { format!("Ask {n}.") }, Delivery::Steer).await;
            turn_idle(&mut on.case.events, &id).await;
            on.case.hears(&id, "[Message from Mira] [note] Still building.", Delivery::Steer).await;
            turn_idle(&mut on.case.events, &id).await;
        }
        let asked = on.asked();
        let mut shown = on.suggestions.watch(&id);
        suggested(&mut shown).await;
        let prompt = on.case.with(|script| script.judged[asked].0.clone());
        assert_eq!(prompt.split("<about>").nth(2).map(|rest| rest.split("</about>").next().unwrap()), about);
        let (earlier, last) = prompt.split_once("<earlier>\n").unwrap().1.split_once("</earlier>").unwrap();
        let theirs = |part: &str| part.split("<person>\n").skip(1).map(|text| text.split("\n</person>").next().unwrap().to_owned()).collect::<Vec<_>>();
        let wanted: Vec<String> = (2..17).map(|n| if n == 10 { long.trim().to_owned() } else { format!("Ask {n}.") }).collect();
        assert_eq!((theirs(earlier), theirs(last)), (wanted, vec!["Ask 17.".into(), "Ask 18.".into(), "Ask 19.".into()]));
        assert!(!prompt.contains("Still building"));
    }
}

// Left to Kuvo, it's a small model of the agent the conversation is on, at its least effort.
#[tokio::test]
async fn a_model_kuvo_picks_is_a_small_one_of_the_same_agent() {
    let mut on = Suggesting::new("Run the tests again").await;
    on.pick(Some("auto"));
    let id = on.case.create("ses_picked");
    let mut shown = on.suggestions.watch(&id);
    on.case.send(&id, "Fix the login", Delivery::Steer).await;
    suggested(&mut shown).await;
    assert_eq!(on.case.with(|script| (script.judged[0].1.clone(), script.judged_at[0].clone())), ("stand-mini".into(), Some("low".into())));
}

// Chosen for every computer, and this one doesn't have it: Kuvo picks one here (#6791).
#[tokio::test]
async fn a_picked_model_this_computer_does_not_have_leaves_the_pick_to_kuvo() {
    use kuvo_agents::suggestions::Standing;
    let mut on = Suggesting::new("Run the tests again").await;
    for (n, (picked, missing)) in [("codex-cli/stand-large", "stand-large"), ("claude-code/haiku", "Claude Code")].into_iter().enumerate() {
        let id = on.case.create(&format!("ses_elsewhere_only{n}"));
        let mut shown = on.suggestions.watch(&id);
        on.pick(Some(picked));
        assert_eq!(on.suggestions.standing().await, Standing::Missing { name: missing.into() });
        let asked = on.asked();
        on.case.send(&id, &format!("Fix the login for {picked}"), Delivery::Steer).await;
        suggested(&mut shown).await;
        assert_eq!((on.asked(), on.case.with(|script| script.judged[asked].0.clone().contains(picked))), (asked + 1, true));
        assert_eq!(on.case.with(|script| script.judged[asked].1.clone()), "stand-mini");
    }
}

// A bot that leads others hears from them all evening. What it said to the person last keeps its
// suggestion, whatever began that turn and whatever comes after, until they write or it says
// something new to them (#6791).
#[tokio::test]
async fn what_was_said_last_keeps_its_suggestion_until_its_answered_or_something_new_is_said() {
    let mut on = Suggesting::new("Yes to both").await;
    let id = on.case.create("ses_leads");
    let mut shown = on.suggestions.watch(&id);
    // A report begins the turn that ends with a question.
    let asked = on.case.hears(&id, "[Message from Mira] Both are ready. Merge them?", Delivery::Steer).await;
    let first = suggested(&mut shown).await;
    assert_eq!((first.id.as_str(), first.text.as_str()), (asked.as_str(), "Yes to both"));
    assert!(on.case.with(|script| script.judged[0].0.contains("Merge them?")));
    on.case.settled(&id, 1).await;
    // A second report has it at work, with a third waiting; both end in a quiet note.
    on.case.with(|script| script.mode = Mode::Works);
    on.case.hears(&id, "[Message from Ada] [note] Still building.", Delivery::Steer).await;
    until("the second report's turn", || on.case.runs().len() == 2).await;
    on.case.hears(&id, "[Wake-up] [note] The build is green.", Delivery::Queue).await;
    assert_eq!(shown.borrow().as_ref(), Some(&first));
    on.case.with(|script| script.mode = Mode::Replies);
    on.case.release(Outcome::Succeeded);
    on.case.settled(&id, 3).await;
    on.case.hears(&id, "[Group chat \"Launch\"] Your turn", Delivery::Steer).await;
    on.case.settled(&id, 4).await;
    on.still_only(1, &shown, Some(&first)).await;
    // Something new said to them.
    on.case.hears(&id, "[Message from Ada] Built. Release it?", Delivery::Steer).await;
    tokio::time::timeout(Duration::from_secs(10), shown.wait_for(|now| now.as_ref().is_some_and(|now| now.id != first.id))).await.expect("the new one's").unwrap();
    // They write, while other work is on: it's gone at once, and that work's note brings none back.
    on.case.with(|script| script.mode = Mode::Works);
    let runs = on.case.runs().len();
    on.case.hears(&id, "[Wake-up] [note] Look again.", Delivery::Steer).await;
    until("work of its own", || on.case.runs().len() == runs + 1).await;
    on.case.send(&id, "Yes, release it", Delivery::Queue).await;
    tokio::time::timeout(Duration::from_secs(10), shown.wait_for(Option::is_none)).await.expect("it goes").unwrap();
    let before = on.asked();
    on.case.release(Outcome::Succeeded);
    until("their own turn", || on.case.runs().len() == runs + 2).await;
    on.still_only(before, &shown, None).await;
}

// Turned off on another computer, what's shown here goes too.
#[tokio::test]
async fn a_suggestion_goes_when_another_computer_turns_them_off() {
    let mut on = Suggesting::new("Run the tests again").await;
    let id = on.case.create("ses_elsewhere");
    let mut shown = on.suggestions.watch(&id);
    on.case.send(&id, "Fix the login", Delivery::Steer).await;
    suggested(&mut shown).await;
    on.picked_elsewhere(None);
    tokio::time::timeout(Duration::from_secs(20), shown.wait_for(Option::is_none)).await.expect("it goes").unwrap();
}

// Made only for who has the conversation open: when it's opened later, once, and not again.
#[tokio::test]
async fn a_conversation_nobody_has_open_waits_for_its_suggestion() {
    let mut on = Suggesting::new("Run the tests again").await;
    let id = on.case.create("ses_unopened");
    on.case.send(&id, "Fix the login", Delivery::Steer).await;
    on.case.settled(&id, 1).await;
    assert_eq!(on.asked(), 0);
    let mut shown = on.suggestions.watch(&id);
    suggested(&mut shown).await;
    let mut again = on.suggestions.watch(&id);
    assert_eq!(suggested(&mut again).await.text, "Run the tests again");
    assert_eq!(on.asked(), 1);
}

// Off, nothing is asked of any model; and only what an agent said to the person, whole, is followed
// by one.
#[tokio::test]
async fn nothing_is_suggested_where_it_should_not_be() {
    let mut on = Suggesting::new("Run the tests again").await;
    let off = on.case.create("ses_off");
    let shown = on.suggestions.watch(&off);
    on.pick(None);
    assert_eq!(on.suggestions.standing().await, kuvo_agents::suggestions::Standing::Off);
    on.case.send(&off, "Fix the login", Delivery::Steer).await;
    on.case.settled(&off, 1).await;
    assert_eq!((on.asked(), shown.borrow().clone()), (0, None));
    drop(shown);
    on.pick(Some("codex-cli/stand-mini"));
    let id = on.case.create("ses_quiet");
    let mut shown = on.suggestions.watch(&id);
    for text in ["[Message from Mira] [note] Done.", "[Wake-up] [note] Nothing new.", "[Group chat \"Launch\"] Your turn"] {
        on.case.hears(&id, text, Delivery::Steer).await;
        turn_idle(&mut on.case.events, &id).await;
        on.nothing_for(&mut shown).await;
    }
    // A failed turn.
    on.case.with(|script| script.mode = Mode::Works);
    let runs = on.case.runs().len();
    on.case.send(&id, "Fix the logout", Delivery::Steer).await;
    until("the turn that fails", || on.case.runs().len() == runs + 1).await;
    on.case.release(Outcome::Failed(TurnError { kind: "provider.unknown".into(), message: "No".into(), status: None, limit: None }));
    turn_idle(&mut on.case.events, &id).await;
    on.case.with(|script| script.mode = Mode::Replies);
    on.nothing_for(&mut shown).await;
    // A subagent's conversation.
    let child = on.case.create("ses_child");
    let file = on.case.root.join("agents/sessions").join(&child).join("session.json");
    let mut header: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    header["metadata"] = json!({"kuvoSubagent": true});
    std::fs::write(file, header.to_string()).unwrap();
    let mut childs = on.suggestions.watch(&child);
    on.case.send(&child, "Fix the login", Delivery::Steer).await;
    turn_idle(&mut on.case.events, &child).await;
    on.nothing_for(&mut childs).await;
    // They took its last messages back, and haven't written since.
    let undone = on.case.create("ses_undone");
    on.case.send(&undone, "Fix the login", Delivery::Steer).await;
    on.case.settled(&undone, 1).await;
    let file = on.case.root.join("agents/sessions").join(&undone).join("session.json");
    let mut header: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    header["revert"] = json!({"messageID": "msg_1"});
    std::fs::write(file, header.to_string()).unwrap();
    let mut undones = on.suggestions.watch(&undone);
    on.nothing_for(&mut undones).await;
    // An answer that isn't a message.
    on.case.with(|script| script.judgment = Some("NONE".into()));
    let asked = on.asked();
    on.case.send(&id, "Fix the menu", Delivery::Steer).await;
    until("the model is asked", || on.asked() == asked + 1).await;
    on.case.with(|script| script.judgment = Some("Run the tests again".into()));
    on.nothing_for(&mut shown).await;
}

// A newer message stops the one being made, and what it would have said never shows.
#[tokio::test]
async fn a_newer_message_stops_a_suggestion_being_made() {
    let mut on = Suggesting::new("Too late").await;
    let id = on.case.create("ses_late");
    let mut shown = on.suggestions.watch(&id);
    on.case.with(|script| script.judgment_wait = true);
    on.case.send(&id, "Fix the login", Delivery::Steer).await;
    until("the first is being made", || on.asked() == 1).await;
    on.case.with(|script| {
        script.judgment_wait = false;
        script.judgment = Some("In time".into());
    });
    on.case.send(&id, "And the logout", Delivery::Steer).await;
    assert_eq!(suggested(&mut shown).await.text, "In time");
    // Another model picked: what the one before suggested goes.
    on.pick(Some("codex-cli/other"));
    assert_eq!(shown.borrow().clone(), None);
}

// Its limit used up: nothing is suggested, by any model. Signed out, or not here: it can say so.
#[tokio::test]
async fn a_model_that_cannot_answer_suggests_nothing_and_says_why() {
    use kuvo_agents::suggestions::{Held, Standing};
    let mut on = Suggesting::new("Run the tests again").await;
    let id = on.case.create("ses_held");
    let mut shown = on.suggestions.watch(&id);
    assert_eq!(on.suggestions.standing().await, Standing::Ready);
    let held = Held { window: "Weekly".into(), cap: None, until: Some(1) };
    *on.plans.0.lock().unwrap() = Some(held.clone());
    assert_eq!(on.suggestions.standing().await, Standing::Held { name: "Codex".into(), held });
    on.case.send(&id, "Fix the login", Delivery::Steer).await;
    on.case.settled(&id, 1).await;
    until("its plan is looked at", || on.plans.1.lock().unwrap().contains(&id)).await;
    *on.plans.0.lock().unwrap() = None;
    on.nothing_for(&mut shown).await;
    on.case.with(|script| script.signed_out = true);
    on.agents.roster().find(&kuvo_agents::accounts::Provider::of_model("codex-cli").unwrap()).unwrap().credentials_changed().await;
    assert_eq!(on.suggestions.standing().await, Standing::SignedOut { provider: "codex-cli".into(), name: "Codex".into() });
    on.pick(Some("claude-code/haiku"));
    assert!(matches!(on.suggestions.standing().await, Standing::Missing { .. }));
}
