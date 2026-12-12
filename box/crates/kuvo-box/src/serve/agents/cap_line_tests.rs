//! A usage cap turned on while a turn runs, with messages already in the agent's own line: the real
//! runs, conversation store, engine queue and limit watcher. Only the agent and the plan's reading
//! are scripted, and every turn ends when the test says so.

use super::sessions::Inventory;
use futures_util::future::BoxFuture;
use http::{HeaderMap, Method, StatusCode};
use kuvo_agents::{
    account_check::{AccountStatus, CheckFailure},
    accounts::{Account, AgentKind},
    catalog::Models,
    hold::{Controller, Record, TurnNote},
    inbox::{Delivery, Input},
    permissions::ConfigLocation,
    resident::ResidentAgents,
    roster::{Agent, Factory},
    runtime::{AdapterCall, Adoption, Runtime},
    session::{
        ActiveTurn, EventEnvelope, Outcome, SessionContext, TextKind, Thread, TurnEvent, TurnInput,
        TurnKind, TurnResult, TurnSink,
    },
    session_runs::SessionRuns,
    session_store::{MessageOrder, SessionStore},
};
use kuvo_engine::{
    AgentCall, AgentCatalog, AgentEvents, AgentModelSource, AgentSessionRead, AgentSessionSource,
    CatalogRead, Engine, LineGate, PlanCap, PlanLimitContext,
};
use kuvo_server::{Caller, DispatchRequest, Dispatcher, LineTiming, LocalOrigin, Registry, Transport};
use kuvo_store::{files, home::Home};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

const SESSION: &str = "ses_capLine";
const OTHER: &str = "ses_capOther";
const SECOND: &str = "msg_test00000002";
const THIRD: &str = "msg_test00000003";

/// What each started turn was given, and the word that lets it end.
type Started = (String, oneshot::Sender<()>);

#[derive(Clone)]
struct Scripted(mpsc::UnboundedSender<Started>);

impl Factory for Scripted {
    fn create(&self, _: &Account, _: Option<PathBuf>) -> io::Result<Arc<dyn Agent>> {
        Ok(Arc::new(self.clone()))
    }
}

impl Adoption for Scripted {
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

impl Agent for Scripted {
    fn probe_account(&self) -> BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
        Box::pin(async { Err(CheckFailure::TimedOut) })
    }

    fn models(&self, _: bool) -> AdapterCall<'_, Models> {
        Box::pin(async { Ok(Models::default()) })
    }

    fn open_thread(&self, _: SessionContext) -> AdapterCall<'_, Arc<dyn Thread>> {
        let thread: Arc<dyn Thread> = Arc::new(self.clone());
        Box::pin(async move { Ok(thread) })
    }

    fn close_thread(&self, _: &str) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }

    fn shutdown(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

impl Thread for Scripted {
    fn start(&self, input: TurnInput, sink: Arc<dyn TurnSink>) -> AdapterCall<'_, Arc<dyn ActiveTurn>> {
        Box::pin(async move {
            let text = match &input.kind {
                TurnKind::Prompt(prompt) => prompt.text.clone(),
                _ => String::new(),
            };
            let (end, ended) = oneshot::channel();
            let started = self.0.clone();
            tokio::spawn(async move {
                let say = |event| EventEnvelope {
                    position: None,
                    delivery: kuvo_agents::session::Delivery::Live,
                    event,
                };
                let _ = sink.event(say(TurnEvent::StepStarted { model: None })).await;
                let _ = started.send((text, end));
                let _ = ended.await;
                let _ = sink
                    .event(say(TurnEvent::TextDelta {
                        kind: TextKind::Text,
                        block: None,
                        delta: "Done.".into(),
                    }))
                    .await;
                let _ = sink
                    .event(say(TurnEvent::StepEnded { usage: None, finish: None, error: None }))
                    .await;
                let _ = sink
                    .event(say(TurnEvent::Finished(TurnResult {
                        outcome: Outcome::Succeeded,
                        took_prompt: true,
                        missed: Vec::new(),
                    })))
                    .await;
            });
            let turn: Arc<dyn ActiveTurn> = Arc::new(ScriptedTurn);
            Ok(turn)
        })
    }

    fn takes_steers(&self) -> bool {
        false
    }
}

struct ScriptedTurn;

impl ActiveTurn for ScriptedTurn {
    fn interrupt(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

/// No cap set; one set and reached; one set with room under it (as after the reset).
const OFF: u8 = 0;
const REACHED: u8 = 1;
const ROOM: u8 = 2;

struct Plan {
    cap: AtomicU8,
    changes: watch::Sender<u64>,
}

impl Plan {
    fn set(&self, cap: u8) {
        self.cap.store(cap, Ordering::SeqCst);
        self.changes.send_modify(|revision| *revision += 1);
    }

    fn cap(&self) -> u8 {
        self.cap.load(Ordering::SeqCst)
    }
}

impl AgentModelSource for Plan {
    fn catalog(&self, _: bool) -> CatalogRead<'_, AgentCatalog> {
        Box::pin(async {
            Ok(AgentCatalog {
                accounts: Vec::new(),
                models: Vec::new(),
                unavailable: Vec::new(),
                generations: BTreeMap::new(),
            })
        })
    }

    fn session_folder<'a>(&'a self, _: &'a str) -> CatalogRead<'a, Option<String>> {
        Box::pin(async { Ok(None) })
    }

    fn has_plan_caps(&self) -> bool {
        self.cap() != OFF
    }

    fn plan_cap(&self, _: &str, _: &str, _: &[String]) -> Option<PlanCap> {
        (self.cap() == REACHED).then(|| PlanCap {
            account: "Max".into(),
            window: "Weekly".into(),
            percent: 80,
            resets_at: None,
            window_key: "weekly".into(),
            account_key: "max".into(),
            minutes: 10_080,
            read_at: 1,
        })
    }

    fn plan_cap_cleared(&self, _: &str, _: &str, _: &[String], _: &PlanCap) -> bool {
        self.cap() != REACHED
    }

    fn plan_limit_changes(&self) -> Option<watch::Receiver<u64>> {
        Some(self.changes.subscribe())
    }
}

async fn soon<T>(what: &str, done: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(15), done)
        .await
        .unwrap_or_else(|_| panic!("timed out: {what}"))
}

/// The conversation's saved queue, once it's `ready`.
async fn queue(home: &Path, ready: impl Fn(&Value) -> bool) -> Value {
    loop {
        if let Ok(bytes) = std::fs::read(home.join("run/queues.json"))
            && let Ok(index) = serde_json::from_slice::<Value>(&bytes)
            && ready(&index[SESSION])
        {
            return index[SESSION].clone();
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// The box's own source, whose saved account and model answer only once the test says so.
struct Slow {
    inner: Inventory,
    late: watch::Receiver<bool>,
    /// How many reads came while they were late.
    came: watch::Sender<usize>,
}

impl AgentSessionSource for Slow {
    fn plan_limit_context<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<PlanLimitContext>> {
        Box::pin(async move {
            let mut late = self.late.clone();
            if *late.borrow() {
                self.came.send_modify(|came| *came += 1);
            }
            let _ = late.wait_for(|late| !late).await;
            self.inner.plan_limit_context(id).await
        })
    }

    fn inventory(&self) -> AgentSessionRead<'_> {
        self.inner.inventory()
    }
    fn running_changes(&self) -> Option<watch::Receiver<Arc<BTreeSet<String>>>> {
        self.inner.running_changes()
    }
    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        self.inner.session(id)
    }
    fn line<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
        self.inner.line(id)
    }
    fn set_delivery<'a>(&'a self, id: &'a str, item: &'a str, queue: bool) -> AgentCall<'a, ()> {
        self.inner.set_delivery(id, item, queue)
    }
    fn advance_line<'a>(&'a self, id: &'a str, item: &'a str, now: bool, retry: bool) -> AgentCall<'a, ()> {
        self.inner.advance_line(id, item, now, retry)
    }
    fn hold_line<'a>(&'a self, id: &'a str, held: Vec<String>, in_turn: bool) -> AgentCall<'a, bool> {
        self.inner.hold_line(id, held, in_turn)
    }
    fn use_line_gate(&self, gate: LineGate) {
        self.inner.use_line_gate(gate);
    }
    fn go_on<'a>(&'a self, id: &'a str, goes: bool) -> AgentCall<'a, bool> {
        self.inner.go_on(id, goes)
    }
    fn interrupt<'a>(&'a self, id: &'a str, resume: bool) -> AgentCall<'a, bool> {
        self.inner.interrupt(id, resume)
    }
    fn interrupt_turns<'a>(&'a self, id: &'a str, turns: Vec<String>) -> AgentCall<'a, bool> {
        self.inner.interrupt_turns(id, turns)
    }
    fn current_turn<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<String>> {
        self.inner.current_turn(id)
    }
    fn has_message<'a>(&'a self, id: &'a str, message: &'a str) -> AgentCall<'a, bool> {
        self.inner.has_message(id, message)
    }
    fn recent<'a>(&'a self, id: &'a str, limit: u32) -> AgentCall<'a, Vec<Value>> {
        self.inner.recent(id, limit)
    }
    fn events(&self) -> Option<AgentEvents> {
        self.inner.events()
    }
    fn line_changes(&self) -> Option<watch::Receiver<u64>> {
        self.inner.line_changes()
    }
}

/// One turn of `SESSION` runs, and "second" and "third" wait in the agent's own line, sent before
/// any cap.
struct Case {
    runs: SessionRuns,
    store: SessionStore,
    plan: Arc<Plan>,
    engine: Engine,
    routes: Dispatcher,
    started: mpsc::UnboundedReceiver<Started>,
    first: Option<oneshot::Sender<()>>,
    late: watch::Sender<bool>,
    came: watch::Receiver<usize>,
    _list: kuvo_engine::LocalSessions,
    home: tempfile::TempDir,
}

impl Case {
    async fn new() -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path();
        let store = SessionStore::new(home.join("agents/sessions"));
        for id in [SESSION, OTHER] {
            files::write_atomic(
                &home.join("agents/sessions").join(id).join("session.json"),
                &serde_json::to_vec(&json!({
                    "id": id, "title": "Capped", "projectID": "stand", "agent": "build",
                    "location": {"directory": home},
                    "model": {"providerID": "codex-cli", "id": "one"},
                    "time": {"created": 1, "updated": 1},
                }))
                .unwrap(),
            )
            .unwrap();
        }
        let (starts, started) = mpsc::unbounded_channel();
        let (agents, failures) = ResidentAgents::start(
            Runtime::for_home(&Home::new(home.to_owned()).unwrap()),
            HashMap::from([(AgentKind::Codex, Arc::new(Scripted(starts)) as Arc<dyn Factory>)]),
        )
        .await
        .unwrap();
        assert!(failures.is_empty());
        let runs = SessionRuns::start(agents.clone(), store.clone(), home.to_owned(), ConfigLocation::Machine);
        let plan = Arc::new(Plan { cap: AtomicU8::new(OFF), changes: watch::channel(0).0 });
        let (late, is_late) = watch::channel(false);
        let (came, reads) = watch::channel(0);
        let engine = Engine::new(home.to_owned(), Default::default())
            .unwrap()
            .with_agent_model_source(plan.clone())
            .with_agent_sessions(Arc::new(Slow {
                inner: Inventory {
                    store: store.clone(),
                    running: Some(runs.clone()),
                    home: home.to_owned(),
                    agents: Some(agents),
                    opencode: None,
                    events: Default::default(),
                },
                late: is_late,
                came,
            }));
        // (The list also starts the watcher that lets a capped queue go on.)
        let mut routes = Registry::new();
        let list = engine.register(&mut routes);
        let mut case = Self {
            runs, store, plan, engine, started, late,
            routes: routes.build(LineTiming::default()),
            first: None,
            came: reads,
            _list: list,
            home: scratch,
        };
        case.send(SESSION, "msg_test00000001", "first", Delivery::Steer).await;
        case.first = Some(case.starts("first").await);
        case.send(SESSION, SECOND, "second", Delivery::Queue).await;
        case.send(SESSION, THIRD, "third", Delivery::Queue).await;
        case
    }

    async fn send(&self, session: &str, id: &str, text: &str, delivery: Delivery) {
        let input = Input::new(id.into(), text.into(), Vec::new(), delivery);
        self.runs.prompt(session.into(), input, None).await.unwrap();
    }

    async fn starts(&mut self, expected: &str) -> oneshot::Sender<()> {
        let (text, end) = soon(expected, self.started.recv()).await.unwrap();
        assert_eq!(text, expected);
        end
    }

    /// Longer than any wait there is for a late read, and than what follows a turn's end.
    async fn nothing_starts(&mut self, why: &str) {
        let next = tokio::time::timeout(Duration::from_secs(4), self.started.recv()).await;
        assert!(next.is_err(), "{why}: {:?} started", next.ok().flatten().map(|(text, _)| text));
    }

    /// `cap` is set and the turn ends, and the look at the cap that follows is late.
    async fn ends_with_a_late_look(&mut self, cap: u8) {
        self.late.send_replace(true);
        self.plan.set(cap);
        self.first.take().unwrap().send(()).unwrap();
        soon("the look at the cap", self.came.wait_for(|came| *came > 0)).await.unwrap();
    }

    async fn press(&self, button: &str) {
        let path = format!("kuvo/sessions/{SESSION}/queue/{button}");
        let request = DispatchRequest {
            method: Method::POST,
            path: path.clone(),
            headers: HeaderMap::new(),
            body: "{}".into(),
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
        };
        let answer = soon(button, self.routes.dispatch(request, CancellationToken::new())).await;
        let status = answer.status;
        let bytes = answer.checked_body("POST", &path).await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    }

    /// Held at the cap: both messages still in the agent's line, in order.
    async fn is_held(&mut self) {
        let home = self.home.path().to_owned();
        let held = soon("the cap to hold what waits", async {
            tokio::select! {
                biased;
                next = self.started.recv() => panic!("{:?} went past the cap", next.map(|(text, _)| text)),
                held = queue(&home, |queue| queue["limitStop"]["cap"]["percent"] == 80) => held,
            }
        })
        .await;
        assert_eq!(held["paused"], true);
        assert_eq!(held["held"], json!([SECOND, THIRD]));
        let line = self.runs.inbox(SESSION).await.unwrap().unwrap();
        assert_eq!(line.iter().map(|input| input.text.as_str()).collect::<Vec<_>>(), ["second", "third"]);
        assert!(self.started.try_recv().is_err(), "nothing starts while it's held");
    }

    /// What waits goes, in order, each once.
    async fn goes_on(&mut self) {
        for text in ["second", "third"] {
            self.starts(text).await.send(()).unwrap();
        }
        self.is_done().await;
    }

    async fn is_done(&mut self) {
        soon("the line to empty", async {
            while !self.runs.inbox(SESSION).await.unwrap().unwrap().is_empty() || self.runs.running().contains(SESSION) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        assert!(self.started.try_recv().is_err(), "each message went once");
        let rows = self.store.message_page(SESSION, None, 100, MessageOrder::OldestFirst).await.unwrap().unwrap().messages;
        let said: Vec<_> = rows.iter().filter(|row| row["type"] == "user").map(|row| row["text"].as_str().unwrap()).collect();
        assert_eq!(said, ["first", "second", "third"]);
    }
}

// The line went on by itself at the turn's end, before the box's queue looked at the new cap.
#[tokio::test]
async fn a_cap_set_during_a_turn_holds_what_already_waited_in_the_agents_line() {
    let mut case = Case::new().await;
    case.plan.set(REACHED);
    case.first.take().unwrap().send(()).unwrap();
    case.is_held().await;
    case.plan.set(ROOM);
    case.goes_on().await;
}

#[tokio::test]
async fn without_a_reached_cap_the_agents_line_goes_on_by_itself() {
    for cap in [OFF, ROOM] {
        let mut case = Case::new().await;
        case.plan.set(cap);
        case.first.take().unwrap().send(()).unwrap();
        case.goes_on().await;
    }
}

// A look at the cap that's late says nothing of it: nothing goes on without it, however long it
// takes, and no other conversation waits for it. What counts is the cap once it's done.
#[tokio::test]
async fn a_late_look_at_the_cap_lets_nothing_past_and_decides_by_the_cap_as_it_ends() {
    for (before, after) in [(REACHED, REACHED), (ROOM, REACHED), (REACHED, OFF)] {
        let mut case = Case::new().await;
        case.ends_with_a_late_look(before).await;
        case.send(OTHER, "msg_test00000009", "elsewhere", Delivery::Steer).await;
        let elsewhere = case.starts("elsewhere").await;
        case.nothing_starts("the look at the cap is still under way").await;
        case.plan.set(after);
        case.late.send_replace(false);
        if after == REACHED {
            case.is_held().await;
            case.plan.set(ROOM);
        }
        case.goes_on().await;
        elsewhere.send(()).unwrap();
    }
}

// Stop and Pause don't wait for a late look, and win over it: it ends with room, and nothing goes
// until you resume, then each message once. Resumed while it's still late, it waits for the look.
#[tokio::test]
async fn a_stop_or_pause_during_a_late_look_holds_until_resumed() {
    for (stops, resumed_meanwhile) in [(true, false), (false, false), (true, true), (false, true)] {
        let mut case = Case::new().await;
        let turn = case.runs.current_turn(SESSION.into()).await.unwrap();
        assert!(turn.is_some());
        case.ends_with_a_late_look(ROOM).await;
        if stops {
            assert!(soon("Stop", case.engine.stop_work(SESSION, true, Vec::new(), turn)).await.is_ok());
        } else {
            assert!(soon("Pause", case.engine.pause_for_user(SESSION, false)).await.is_ok());
        }
        if resumed_meanwhile {
            case.press("resume").await;
            case.nothing_starts("resumed, and the look is still under way").await;
            case.late.send_replace(false);
        } else {
            case.late.send_replace(false);
            case.nothing_starts("it's stopped").await;
            case.press("resume").await;
        }
        case.goes_on().await;
    }
}

#[tokio::test]
async fn send_now_goes_during_a_late_look_at_the_cap() {
    let mut case = Case::new().await;
    case.ends_with_a_late_look(REACHED).await;
    case.press(&format!("{SECOND}/now")).await;
    let second = case.starts("second").await;
    case.plan.set(ROOM);
    case.late.send_replace(false);
    second.send(()).unwrap();
    case.starts("third").await.send(()).unwrap();
    case.is_done().await;
}
