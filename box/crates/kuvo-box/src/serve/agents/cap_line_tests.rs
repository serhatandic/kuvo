//! A usage cap turned on while a turn runs, with messages already in the agent's own line: the real
//! runs, conversation store, engine queue and limit watcher. Only the agent and the plan's reading
//! are scripted, and every turn ends when the test says so.

use super::sessions::Inventory;
use futures_util::future::BoxFuture;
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
use kuvo_engine::{AgentCatalog, AgentModelSource, CatalogRead, Engine, PlanCap};
use kuvo_server::Registry;
use kuvo_store::{files, home::Home};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};
use tokio::sync::{mpsc, oneshot, watch};

const SESSION: &str = "ses_capLine";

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

/// One turn runs and two messages wait in the agent's own line, sent before any cap. `cap` is then
/// set, and the turn ends.
async fn a_turn_ends_with_two_waiting(cap: u8) {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    let store = SessionStore::new(home.join("agents/sessions"));
    files::write_atomic(
        &home.join("agents/sessions").join(SESSION).join("session.json"),
        &serde_json::to_vec(&json!({
            "id": SESSION, "title": "Capped", "projectID": "stand", "agent": "build",
            "location": {"directory": home},
            "model": {"providerID": "codex-cli", "id": "one"},
            "time": {"created": 1, "updated": 1},
        }))
        .unwrap(),
    )
    .unwrap();
    let (starts, mut started) = mpsc::unbounded_channel();
    let (agents, failures) = ResidentAgents::start(
        Runtime::for_home(&Home::new(home.to_owned()).unwrap()),
        HashMap::from([(AgentKind::Codex, Arc::new(Scripted(starts)) as Arc<dyn Factory>)]),
    )
    .await
    .unwrap();
    assert!(failures.is_empty());
    let runs = SessionRuns::start(agents.clone(), store.clone(), home.to_owned(), ConfigLocation::Machine);
    let plan = Arc::new(Plan { cap: AtomicU8::new(OFF), changes: watch::channel(0).0 });
    let engine = Engine::new(home.to_owned(), Default::default())
        .unwrap()
        .with_agent_model_source(plan.clone())
        .with_agent_sessions(Arc::new(Inventory {
            store: store.clone(),
            running: Some(runs.clone()),
            home: home.to_owned(),
            agents: Some(agents),
            opencode: None,
            events: Default::default(),
        }));
    // (The list also starts the watcher that lets a capped queue go on.)
    let _list = engine.register(&mut Registry::new());

    let send = |id: &str, text: &str, delivery| {
        let input = Input::new(id.into(), text.into(), Vec::new(), delivery);
        runs.prompt(SESSION.into(), input, None)
    };
    send("msg_test00000001", "first", Delivery::Steer).await.unwrap();
    let (text, first) = soon("the first turn", started.recv()).await.unwrap();
    assert_eq!(text, "first");
    send("msg_test00000002", "second", Delivery::Queue).await.unwrap();
    send("msg_test00000003", "third", Delivery::Queue).await.unwrap();
    plan.set(cap);
    first.send(()).unwrap();

    if cap == REACHED {
        let held = soon("the cap to hold what waits", async {
            tokio::select! {
                biased;
                next = started.recv() => panic!("{:?} went past the cap", next.map(|(text, _)| text)),
                held = queue(home, |queue| queue["limitStop"]["cap"]["percent"] == 80) => held,
            }
        })
        .await;
        assert_eq!(held["paused"], true);
        assert_eq!(held["held"], json!(["msg_test00000002", "msg_test00000003"]));
        // Still in the agent's line, once each: held there, not moved or sent.
        let line = runs.inbox(SESSION).await.unwrap().unwrap();
        assert_eq!(line.iter().map(|input| input.text.as_str()).collect::<Vec<_>>(), ["second", "third"]);
        assert!(started.try_recv().is_err(), "nothing starts while it's held");
        plan.set(ROOM);
    }

    for expected in ["second", "third"] {
        let (text, end) = soon(expected, started.recv()).await.unwrap();
        assert_eq!(text, expected);
        end.send(()).unwrap();
    }
    soon("the line to empty", async {
        while !runs.inbox(SESSION).await.unwrap().unwrap().is_empty() || runs.running().contains(SESSION) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(started.try_recv().is_err(), "each message went once");
    let rows = store.message_page(SESSION, None, 100, MessageOrder::OldestFirst).await.unwrap().unwrap().messages;
    let said: Vec<_> = rows.iter().filter(|row| row["type"] == "user").map(|row| row["text"].as_str().unwrap()).collect();
    assert_eq!(said, ["first", "second", "third"]);
}

// The line went on by itself at the turn's end, before the box's queue looked at the new cap.
#[tokio::test]
async fn a_cap_set_during_a_turn_holds_what_already_waited_in_the_agents_line() {
    a_turn_ends_with_two_waiting(REACHED).await;
}

#[tokio::test]
async fn without_a_reached_cap_the_agents_line_goes_on_by_itself() {
    a_turn_ends_with_two_waiting(OFF).await;
    a_turn_ends_with_two_waiting(ROOM).await;
}
