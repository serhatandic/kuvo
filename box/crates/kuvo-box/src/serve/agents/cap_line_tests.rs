//! A usage cap turned on while a turn runs, with messages already in the agent's own line: the real
//! runs, conversation store, engine queue and limit watcher. Only the agent and the plan's reading
//! are scripted, and every turn ends when the test says so. The same parts take letters from other
//! computers, for an agent that says nothing yet.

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
    CapInForce, CatalogRead, Engine, LetterPrompt, LetterText, LetterTiming, LineGate, PlanCap, PlanLimitContext, PlanMeter, PlanReading,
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
                // (The word dropped, not said: it ends without a sign of having read anything.)
                if ended.await.is_err() {
                    let silent = TurnResult { outcome: Outcome::Interrupted, took_prompt: false, missed: Vec::new() };
                    let _ = sink.event(say(TurnEvent::Finished(silent))).await;
                    return;
                }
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

/// No cap set; one set and reached; one set with room under it (as after the reset); one set, and
/// no current reading of how much is used.
const OFF: u8 = 0;
const REACHED: u8 = 1;
const ROOM: u8 = 2;
const UNREAD: u8 = 3;

const ACCOUNT: &str = "codex#max";
/// The bot on another computer that started `SESSION`, where the cap is that bot's.
const LEAD: &str = "bot_far";

struct Plan {
    cap: AtomicU8,
    changes: watch::Sender<u64>,
    /// The cap is `LEAD`'s: it holds only a conversation known to be started by it.
    leads: bool,
}

impl Plan {
    fn set(&self, cap: u8) {
        self.cap.store(cap, Ordering::SeqCst);
        self.changes.send_modify(|revision| *revision += 1);
    }

    fn cap(&self) -> u8 {
        self.cap.load(Ordering::SeqCst)
    }

    fn holds(&self, conversations: &[String]) -> bool {
        !self.leads || conversations.iter().any(|id| id == LEAD)
    }

    fn in_force(&self) -> CapInForce {
        CapInForce {
            percent: 80,
            from: if self.leads { "lead" } else { "own" },
            whose: Some(if self.leads { LEAD } else { SESSION }.into()),
            name: None,
        }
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

    fn plan_identity(&self, _: &str) -> Option<String> {
        Some(ACCOUNT.into())
    }

    fn plan_cap(&self, _: &str, _: &str, conversations: &[String]) -> Option<PlanCap> {
        let cap = self.in_force();
        (self.cap() == REACHED && self.holds(conversations)).then(|| PlanCap {
            account: "Max".into(),
            window: "Weekly".into(),
            percent: cap.percent,
            resets_at: None,
            window_key: "weekly".into(),
            account_key: "max".into(),
            minutes: 10_080,
            read_at: 1,
            from: Some(cap.from.into()),
            whose: cap.whose,
            name: None,
        })
    }

    fn plan_meters(&self, _: &str, _: &str, conversations: &[String]) -> Option<Vec<PlanMeter>> {
        Some(vec![PlanMeter {
            account: "Max".into(),
            minutes: 10_080,
            reading: match self.cap() {
                REACHED => PlanReading::Used(0.84),
                UNREAD => PlanReading::Unread,
                _ => PlanReading::Used(0.02),
            },
            cap: (self.cap() != OFF && self.holds(conversations)).then(|| self.in_force()),
        }])
    }

    fn plan_cap_cleared(&self, _: &str, _: &str, _: &[String], _: &PlanCap) -> bool {
        !matches!(self.cap(), REACHED | UNREAD)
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

/// The next that a followed queue says.
async fn said(queue: &mut kuvo_server::Body) -> String {
    use http_body_util::BodyExt;
    let frame = soon("the queue to say something", queue.frame()).await.expect("it goes on").unwrap();
    String::from_utf8_lossy(&frame.into_data().expect("a line")).into_owned()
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
    fn put_in_line<'a>(&'a self, id: &'a str, prompt: kuvo_engine::AgentLinePrompt) -> AgentCall<'a, ()> {
        self.inner.put_in_line(id, prompt)
    }
    fn set_delivery<'a>(&'a self, id: &'a str, item: &'a str, queue: bool) -> AgentCall<'a, ()> {
        self.inner.set_delivery(id, item, queue)
    }
    fn advance_line<'a>(&'a self, id: &'a str, item: &'a str, now: bool, retry: bool) -> AgentCall<'a, bool> {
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
        Self::with(false).await
    }

    /// `leads`: `LEAD` started the conversation from another computer, on the same account, and the
    /// cap is its own.
    async fn with(leads: bool) -> Self {
        let mut case = Self::on(AgentKind::Codex, "codex-cli", leads).await;
        case.send(SESSION, "msg_test00000001", "first", Delivery::Steer).await;
        case.first = Some(case.starts("first").await);
        case.send(SESSION, SECOND, "second", Delivery::Queue).await;
        case.send(SESSION, THIRD, "third", Delivery::Queue).await;
        case
    }

    /// Nothing sent yet, its conversations on `provider`'s agent.
    async fn on(kind: AgentKind, provider: &str, leads: bool) -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path();
        let store = SessionStore::new(home.join("agents/sessions"));
        for id in [SESSION, OTHER] {
            let started = if leads && id == SESSION {
                json!({"capLead": {"account": ACCOUNT, "conversations": ["ses_far", LEAD]}})
            } else {
                json!({})
            };
            files::write_atomic(
                &home.join("agents/sessions").join(id).join("session.json"),
                &serde_json::to_vec(&json!({
                    "id": id, "title": "Capped", "projectID": "stand", "agent": "build",
                    "location": {"directory": home},
                    "model": {"providerID": provider, "id": "one"},
                    "time": {"created": 1, "updated": 1},
                    "metadata": {"kuvo": started},
                }))
                .unwrap(),
            )
            .unwrap();
        }
        let (starts, started) = mpsc::unbounded_channel();
        let (agents, failures) = ResidentAgents::start(
            Runtime::for_home(&Home::new(home.to_owned()).unwrap()),
            HashMap::from([(kind, Arc::new(Scripted(starts)) as Arc<dyn Factory>)]),
        )
        .await
        .unwrap();
        assert!(failures.is_empty());
        let runs = SessionRuns::start(agents.clone(), store.clone(), home.to_owned(), ConfigLocation::Machine);
        let plan = Arc::new(Plan { cap: AtomicU8::new(OFF), changes: watch::channel(0).0, leads });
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
        Self {
            runs, store, plan, engine, started, late,
            routes: routes.build(LineTiming::default()),
            first: None,
            came: reads,
            _list: list,
            home: scratch,
        }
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
        self.post(&format!("queue/{button}"), json!({})).await;
    }

    /// The queue as a client that shows it follows it, from what it lists now.
    async fn followed(&self) -> kuvo_server::Body {
        let request = DispatchRequest {
            method: Method::GET,
            path: format!("kuvo/sessions/{SESSION}/queue/events"),
            headers: HeaderMap::new(),
            body: Default::default(),
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
        };
        let answer = soon("the queue", self.routes.dispatch(request, CancellationToken::new())).await;
        assert_eq!(answer.status, StatusCode::OK);
        answer.body
    }

    async fn post(&self, what: &str, body: Value) {
        let path = format!("kuvo/sessions/{SESSION}/{what}");
        let request = DispatchRequest {
            method: Method::POST,
            path: path.clone(),
            headers: HeaderMap::new(),
            body: body.to_string().into(),
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
        };
        let answer = soon(what, self.routes.dispatch(request, CancellationToken::new())).await;
        let status = answer.status;
        let bytes = answer.checked_body("POST", &path).await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    }

    /// What the conversation's open Activity card says: how much is used, and the cap in force.
    async fn card(&self) -> (PlanReading, Option<CapInForce>) {
        let meters = soon("its meters", self.engine.plan_meters(SESSION)).await.expect("its plan's meters");
        (meters[0].reading, meters[0].cap.clone())
    }

    /// Held at the cap, the card's own: both messages still in the agent's line, in order.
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
        let cap = &held["limitStop"]["cap"];
        let card = self.card().await.1.expect("the card's cap");
        assert_eq!((cap["percent"].as_u64(), cap["from"].as_str(), cap["whose"].as_str()),
            (Some(card.percent.into()), Some(card.from), card.whose.as_deref()), "one cap, on the queue and on the card");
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

// The cap of the bot that started this conversation, on another computer, is the strictest: what
// waits here is held at it, as the open card says. With no current reading both keep to it, and
// both go on from the first reading with room.
#[tokio::test]
async fn another_computers_stricter_cap_holds_the_line_and_is_the_cards_until_a_reading_shows_room() {
    let mut case = Case::with(true).await;
    let cap = Some(case.plan.in_force());
    case.plan.set(REACHED);
    assert_eq!(case.card().await, (PlanReading::Used(0.84), cap.clone()));
    case.first.take().unwrap().send(()).unwrap();
    case.is_held().await;

    case.plan.set(UNREAD);
    assert_eq!(case.card().await, (PlanReading::Unread, cap.clone()));
    case.nothing_starts("no reading shows room").await;
    case.is_held().await;

    case.plan.set(ROOM);
    assert_eq!(case.card().await, (PlanReading::Used(0.02), cap));
    case.goes_on().await;
}

// With no current reading there's nothing to hold a turn at: the card says the cap, and the line
// goes on as before.
#[tokio::test]
async fn without_a_current_reading_a_line_not_held_yet_goes_on() {
    let mut case = Case::with(true).await;
    case.plan.set(UNREAD);
    assert_eq!(case.card().await, (PlanReading::Unread, Some(case.plan.in_force())));
    case.first.take().unwrap().send(()).unwrap();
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
            assert!(soon("Stop", case.engine.stop_work(SESSION, kuvo_engine::StoppedBy::User, Vec::new(), turn)).await.is_ok());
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

// A cap that isn't reached changes nothing about a held queue. A message sent while a stopped turn
// is still ending starts the conversation again, and what waited follows it.
#[tokio::test]
async fn a_message_sent_while_a_stop_ends_opens_the_queue_with_a_cap_set_too() {
    for cap in [OFF, ROOM] {
        let mut case = Case::new().await;
        case.plan.set(cap);
        let turn = case.runs.current_turn(SESSION.into()).await.unwrap();
        assert!(soon("Stop", case.engine.stop_work(SESSION, kuvo_engine::StoppedBy::User, Vec::new(), turn)).await.is_ok());
        case.post("send", json!({"id": "msg_test00000004", "words": "again", "delivery": "steer"})).await;
        case.first.take().unwrap().send(()).unwrap();
        for text in ["again", "second", "third"] {
            case.starts(text).await.send(()).unwrap();
        }
    }
}

// Steer on one message of a queue the person holds, with an agent that takes none into its turn: that
// one goes as the turn ends, and the rest stays held until they resume it.
#[tokio::test]
async fn a_message_steered_out_of_a_held_queue_goes_with_a_cap_set_too() {
    for cap in [OFF, ROOM] {
        let mut case = Case::new().await;
        case.plan.set(cap);
        assert!(soon("Pause", case.engine.pause_for_user(SESSION, false)).await.is_ok());
        case.press(&format!("{THIRD}/steer")).await;
        case.first.take().unwrap().send(()).unwrap();
        case.starts("third").await.send(()).unwrap();
        case.nothing_starts("the rest is held").await;
        case.press("resume").await;
        case.starts("second").await.send(()).unwrap();
    }
}

// Letters sent right after each other to a sleeping conversation, whose agent takes a while to say
// anything, whichever it is. The next one waits for the turn before and begins its own: none is
// refused or said to be unconfirmed meanwhile, and each reaches the agent once, in order.
#[tokio::test]
async fn letters_are_taken_while_the_agent_they_start_says_nothing_yet() {
    let providers = [
        (AgentKind::Claude, "claude-code"), (AgentKind::Codex, "codex-cli"), (AgentKind::Cursor, "cursor"),
        (AgentKind::Antigravity, "antigravity"), (AgentKind::OpenCode, "opencode-go"),
    ];
    let runs = providers.into_iter().flat_map(|agent| {
        [LetterTiming::Now, LetterTiming::Step, LetterTiming::Turn].map(|timing| (agent, timing))
    });
    futures_util::future::join_all(runs.map(|((kind, provider), timing)| async move {
        let mut case = Case::on(kind, provider, false).await;
        let mut before: Option<oneshot::Sender<()>> = None;
        for (id, text) in [("msg_test00000001", "first"), (SECOND, "second"), (THIRD, "third")] {
            let taken = async {
                case.engine.deliver_letter_checked(SESSION, LetterPrompt {
                    id: id.into(),
                    immediate: LetterText { text: text.into(), metadata: None },
                    when_queued: None,
                    from: "Lead".into(),
                    words: text.into(),
                    timing,
                }).await
            };
            let ends = async {
                if let Some(end) = before.take() {
                    soon("the letter in line", async {
                        while !case.runs.inbox(SESSION).await.unwrap().unwrap().iter().any(|input| input.id == id && (timing != LetterTiming::Now || input.send_now)) {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                    }).await;
                    end.send(()).unwrap();
                }
            };
            let (taken, ()) = tokio::join!(taken, ends);
            let shown = said(&mut case.followed().await).await;
            assert!(!shown.contains("not confirmed"), "{provider}, {timing:?}: {shown}");
            assert!(taken.is_ok(), "{provider}, {timing:?}: {text} was refused");
            before = Some(case.starts(text).await);
        }
        before.unwrap().send(()).unwrap();
        case.is_done().await;
    })).await;
}

// Steer on a message whose own turn is starting changes nothing. Its turn over with no sign that the
// agent read it, nobody can say whether it did, and its row says so.
#[tokio::test]
async fn a_message_whose_agent_never_answered_is_unconfirmed_only_once_its_turn_is_over() {
    let mut case = Case::new().await;
    case.press(&format!("{SECOND}/now")).await;
    case.first.take().unwrap().send(()).unwrap();
    let second = case.starts("second").await;
    case.press(&format!("{SECOND}/steer")).await;
    let mut queue = case.followed().await;
    let shown = said(&mut queue).await;
    assert!(shown.contains(SECOND) && !shown.contains("not confirmed"), "{shown}");
    drop(second);
    while !said(&mut queue).await.contains("not confirmed") {}
}
