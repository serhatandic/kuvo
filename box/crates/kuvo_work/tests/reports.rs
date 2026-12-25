//! What a session's starter hears of its requests, through the real watcher, queue, stored state
//! and stop route in a scratch home, with stand-in coding agents: a report as each request's first
//! turn ends, and one more at the first end with nothing left running, however turns begin and end.

use std::{
    collections::BTreeSet,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use http::{HeaderMap, Method, StatusCode};
use kuvo_engine::{
    AgentCall, AgentEvent, AgentEventHub, AgentEvents, AgentLinePrompt, AgentSessionRead, AgentSessionRow, AgentSessionSource,
    Engine,
};
use kuvo_peers::{
    directory::Roster,
    setup_lists::{ResidentPeers, system_clock},
};
use kuvo_server::{Caller, DispatchRequest, Dispatcher, LineTiming, LocalOrigin, Registry, Transport};
use kuvo_store::now_ms_u64;
use kuvo_work::{
    bots::{Bots, Setting, setup::NoSetup},
    wakes::Wakes,
    work::{Work, WorkSettings},
};
use serde_json::{Map, Value, json};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

const LEAD: &str = "ses_mira";
const WORK: &str = "ses_work";
/// Longer than a session may still go on by itself once what it left running ended, with the
/// moment news is gathered for.
const SETTLED: Duration = Duration::from_secs(20);

struct Agent {
    rows: Mutex<Vec<Value>>,
    count: AtomicU64,
    running: watch::Sender<Arc<BTreeSet<String>>>,
    left: Mutex<Option<Value>>,
    left_changes: watch::Sender<u64>,
    completion: AtomicBool,
    events: AgentEventHub,
    /// What the starter was sent: each message's lines, and their ids.
    told: watch::Sender<Vec<String>>,
    told_ids: Mutex<Vec<String>>,
    /// Its conversations can't be read now.
    unread: AtomicBool,
    /// The box stops as it sends to the starter: before that arrives, or once it has.
    stops_sending: Mutex<Option<Arrives>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Arrives {
    Not,
    First,
}

impl Agent {
    fn new(rows: Vec<Value>, left: Option<Value>) -> Arc<Self> {
        Arc::new(Self {
            rows: Mutex::new(rows),
            count: AtomicU64::new(100),
            running: watch::channel(Arc::default()).0,
            left: Mutex::new(left),
            left_changes: watch::channel(0).0,
            completion: AtomicBool::new(false),
            events: AgentEventHub::new(),
            told: watch::channel(Vec::new()).0,
            told_ids: Mutex::default(),
            unread: AtomicBool::new(false),
            stops_sending: Mutex::default(),
        })
    }

    fn write(&self, mut row: Value) {
        let prefix = if row["type"] == "idle" { "idl" } else { "msg" };
        row["id"] = json!(format!("{prefix}_{}", self.count.fetch_add(1, Ordering::SeqCst)));
        row["time"] = json!({ "created": now_ms_u64() });
        self.rows.lock().unwrap().push(row);
    }

    fn set_running(&self, on: bool) {
        self.running.send_replace(Arc::new(if on { [WORK.to_owned()].into() } else { BTreeSet::new() }));
    }

    /// A turn `begin` begins, in which it says `said`; still under way.
    fn begin(&self, begin: Value, said: &str) {
        self.set_running(true);
        self.write(begin);
        self.write(json!({ "type": "assistant", "content": [{ "type": "text", "text": said }] }));
    }

    fn end(&self, error: Option<Value>) {
        let outcome = if error.is_some() { "failed" } else { "succeeded" };
        let mut row = json!({ "type": "idle", "outcome": outcome });
        if let Some(error) = &error {
            row["error"] = error.clone();
        }
        self.write(row);
        self.set_running(false);
        let kind = if error.is_some() { "session.execution.failed" } else { "session.execution.succeeded" };
        self.events.send(AgentEvent { session: WORK.into(), kind, data: json!({ "sessionID": WORK, "error": error }), sequence: None });
    }

    fn leave(&self, left: Option<Value>) {
        *self.left.lock().unwrap() = left;
        self.left_changes.send_modify(|count| *count += 1);
    }
}

fn header(id: &str) -> Map<String, Value> {
    let kuvo = match id {
        WORK => json!({ "startedBy": LEAD, "wake": ["asks", "finished"] }),
        _ => json!({}),
    };
    let header = json!({
        "id": id, "title": id, "location": { "directory": "/work" },
        "time": { "created": 1, "updated": now_ms_u64() }, "metadata": { "kuvo": kuvo },
    });
    header.as_object().unwrap().clone()
}

impl AgentSessionSource for Agent {
    fn inventory(&self) -> AgentSessionRead<'_> {
        let running = self.running.borrow().clone();
        let rows = [LEAD, WORK].map(|id| AgentSessionRow { running: running.contains(id), header: header(id).into() });
        Box::pin(async move { Ok(rows.into()) })
    }

    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            if self.unread.load(Ordering::SeqCst) {
                return Err(std::io::Error::other("The disk is busy."));
            }
            Ok([LEAD, WORK].contains(&id).then(|| header(id)))
        })
    }

    fn line<'a>(&'a self, _: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async { Ok(Some(Vec::new())) })
    }

    fn recent<'a>(&'a self, id: &'a str, limit: u32) -> AgentCall<'a, Vec<Value>> {
        Box::pin(async move {
            let rows = self.rows.lock().unwrap();
            Ok(if id == WORK { rows.iter().rev().take(limit as usize).cloned().collect() } else { Vec::new() })
        })
    }

    fn before<'a>(&'a self, _: &'a str, message: &'a str, _: u32) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async move {
            let rows = self.rows.lock().unwrap();
            let at = rows.iter().position(|row| row["id"] == message).unwrap_or(0);
            Ok(Some(rows[..at].iter().rev().cloned().collect()))
        })
    }

    fn put_in_line<'a>(&'a self, _: &'a str, prompt: AgentLinePrompt) -> AgentCall<'a, ()> {
        Box::pin(async move {
            let stops = *self.stops_sending.lock().unwrap();
            if stops != Some(Arrives::Not) {
                self.told_ids.lock().unwrap().push(prompt.id);
                self.told.send_modify(|told| told.push(prompt.text));
            }
            if stops.is_some() {
                std::future::pending::<()>().await;
            }
            Ok(())
        })
    }

    fn has_message<'a>(&'a self, _: &'a str, message: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async move { Ok(self.told_ids.lock().unwrap().iter().any(|id| id == message)) })
    }

    fn interrupt<'a>(&'a self, id: &'a str, _: bool) -> AgentCall<'a, bool> {
        Box::pin(async move {
            let was = self.running.borrow().contains(id);
            if was {
                self.write(json!({ "type": "idle", "outcome": "interrupted" }));
                self.set_running(false);
            }
            Ok(was)
        })
    }

    fn stop_background<'a>(&'a self, _: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async {
            self.leave(None);
            Ok(true)
        })
    }

    fn left_running<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Value>> {
        Box::pin(async move { Ok(self.left.lock().unwrap().clone().filter(|_| id == WORK)) })
    }

    fn completion_waits(&self, id: &str) -> bool {
        id == WORK && self.completion.load(Ordering::SeqCst)
    }

    fn left_running_changes(&self) -> Option<watch::Receiver<u64>> {
        Some(self.left_changes.subscribe())
    }

    fn running_changes(&self) -> Option<watch::Receiver<Arc<BTreeSet<String>>>> {
        Some(self.running.subscribe())
    }

    fn events(&self) -> Option<AgentEvents> {
        Some(self.events.subscribe())
    }
}

struct Fixture {
    home: Arc<tempfile::TempDir>,
    _peers: ResidentPeers,
    _watch: Watching,
    agent: Arc<Agent>,
    routes: Dispatcher,
}

struct Watching(tokio::task::JoinHandle<()>);

impl Drop for Watching {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn fixture(agent: Arc<Agent>, home: Arc<tempfile::TempDir>) -> Fixture {
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agent.clone());
    let mut registry = Registry::new();
    let sessions = engine.register(&mut registry);
    let roster = Roster { here: None, name: "Fixture".into(), main: None, members: Vec::new() };
    let peers = ResidentPeers::start(home.path(), roster, None, None, Arc::new(system_clock)).await.unwrap();
    let setting = Setting { home: home.path().to_owned(), account: home.path().to_owned(), name: "Fixture".into(), is_mac: false };
    let wakes = Wakes::new(home.path(), engine.clone());
    let bots = Bots::new(setting, wakes, peers.reader(), sessions.clone(), engine, Arc::new(NoSetup));
    let settings = WorkSettings::new(home.path(), home.path(), false);
    let work = Work::new(settings, home.path(), sessions, peers.reader(), Arc::new(NoSetup), bots);
    work.register(&mut registry);
    let watch = Watching(work.watch());
    // (Once it follows: what happened before a box knew of its sessions isn't news.)
    let told = home.path().join("run/work/told.json");
    while !told.exists() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Fixture { home, _peers: peers, _watch: watch, agent, routes: registry.build(LineTiming::default()) }
}

async fn fresh(agent: Arc<Agent>) -> Fixture {
    fixture(agent, Arc::new(tempfile::tempdir().unwrap())).await
}

/// As a box finds it as it starts: what was told of the session (`its`), as kept.
async fn started_with(agent: Arc<Agent>, its: Value) -> Fixture {
    started_as(agent, json!({ "since": 1, "sessions": { WORK: its } }), None).await
}

/// As `started_with`, with all that was told, and what waits for the starter.
async fn started_as(agent: Arc<Agent>, told: Value, waits: Option<Value>) -> Fixture {
    let home = Arc::new(tempfile::tempdir().unwrap());
    write(home.path(), "run/work/told.json", &told.to_string());
    if let Some(waits) = waits {
        write(home.path(), "run/work/wakes.json", &json!({ LEAD: waits }).to_string());
    }
    fixture(agent, home).await
}

fn write(home: &Path, file: &str, text: &str) {
    let file = home.join(file);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

impl Fixture {
    /// Every line the starter was told, in order.
    fn told(&self) -> Vec<String> {
        let told = self.agent.told.borrow().clone();
        told.iter().flat_map(|text| text.split("\n\n[Session ").enumerate().map(|(at, line)| {
            if at == 0 { line.to_owned() } else { format!("[Session {line}") }
        }).collect::<Vec<_>>()).collect()
    }

    /// Waits for the starter to have been told `count` lines.
    async fn hears(&self, count: usize) {
        let mut told = self.agent.told.subscribe();
        let heard = async {
            while self.told().len() < count {
                told.changed().await.unwrap();
            }
        };
        if tokio::time::timeout(Duration::from_secs(60), heard).await.is_err() {
            panic!("told {} of {count}: {:#?}\n{:#}", self.told().len(), self.told(), self.kept());
        }
    }

    /// Waits for its finish to be kept until something it left running ends.
    async fn holds(&self) {
        let waited = self.home.path().join("run/work/told.json");
        let held = async {
            loop {
                let told: Value = std::fs::read(&waited).ok().and_then(|told| serde_json::from_slice(&told).ok()).unwrap_or_default();
                if told["waiting"][WORK].is_object() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        if tokio::time::timeout(Duration::from_secs(20), held).await.is_err() {
            panic!("not held: {:#?}\n{}", self.told(), std::fs::read_to_string(waited).unwrap_or_default());
        }
    }

    fn kept(&self) -> Value {
        let file = self.home.path().join("run/work/told.json");
        let told: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        told["sessions"][WORK].clone()
    }

    async fn stop(&self) {
        let request = DispatchRequest {
            method: Method::POST,
            path: format!("kuvo/sessions/{WORK}/stop"),
            headers: HeaderMap::new(),
            body: "{}".into(),
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
        };
        let answer = self.routes.dispatch(request, CancellationToken::new()).await;
        assert_eq!(answer.status, StatusCode::OK);
    }
}

fn command() -> Value {
    json!({ "commands": [{ "id": "cmd", "command": "cargo build", "started": now_ms_u64() }] })
}

fn user(text: &str) -> Value {
    json!({ "type": "user", "text": text })
}

fn from_lead(text: &str) -> Value {
    user(&format!("[Message from Mira · {LEAD}] (They get your last message when you finish.)\n\n{text}"))
}

/// Each way a turn that isn't its starter's can begin.
fn beginnings() -> Vec<(&'static str, Value)> {
    vec![
        ("the person", user("How is it going?")),
        ("a message", user("[Message from Ada · ses_ada] Which branch?")),
        ("a wake-up", user("[Wake-up] Look at the build.")),
        ("a background command", json!({ "type": "synthetic", "metadata": { "source": "shell" }, "text": "It ended." })),
        ("a card's answer", json!({ "type": "user", "text": "[The user answered] Yes.",
            "metadata": { "kuvo": { "answer": { "ask": "wak_1", "asked": now_ms_u64() } } } })),
        ("its starter", from_lead("And the docs?")),
    ]
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    Done,
    Interim,
    Failed,
    Limit,
    Stopped,
}

/// The starter's request ends with its build still running, which wakes nobody; then a turn of
/// another kind ends some way, and whatever's needed for nothing to be left running happens. What
/// it was told.
async fn told_of(begin: &str, row: Value, end: End) -> Result<(), String> {
    let fixture = fresh(Agent::new(Vec::new(), None)).await;
    let agent = &fixture.agent;
    agent.begin(from_lead("Build it"), "word-one");
    agent.leave(Some(command()));
    agent.end(None);
    fixture.holds().await;
    agent.begin(row, "word-two");
    let yours = begin == "the person";
    // (Its starter's own message is answered at once: the build isn't that message's.)
    let asked_again = begin == "its starter";
    let mut expected = vec![];
    match end {
        End::Done => {
            agent.leave(None);
            agent.end(None);
            expected.push("final");
        }
        End::Interim => {
            agent.end(None);
            if asked_again {
                expected.push("interim");
                fixture.hears(1).await;
            } else {
                tokio::time::sleep(Duration::from_secs(6)).await;
                if !fixture.told().is_empty() {
                    return Err(format!("told of while its build runs: {:#?}", fixture.told()));
                }
            }
            // Its build ends with no turn after it, as with an agent that isn't told.
            agent.leave(None);
            expected.push("final");
        }
        End::Failed | End::Limit => {
            agent.leave(None);
            agent.end(Some(match end {
                End::Limit => json!({ "type": "limit", "message": "Usage limit reached." }),
                _ => json!({ "type": "provider.unknown", "message": "The tool broke." }),
            }));
            if !yours {
                expected.push("failed");
                fixture.hears(1).await;
            }
            // Someone sets it going again.
            agent.begin(user("Go on."), "word-three");
            agent.end(None);
            expected.push("final");
        }
        End::Stopped => {
            fixture.stop().await;
            expected.push("stopped");
            fixture.hears(1).await;
            // (Nothing was told of it before that, so it still is as it's done.)
            agent.begin(user("Go on."), "word-three");
            agent.end(None);
            expected.push("final");
        }
    }
    fixture.hears(expected.len()).await;
    tokio::time::sleep(SETTLED).await;
    let told = fixture.told();
    let kinds: Vec<&str> = told
        .iter()
        .map(|line| match line {
            line if line.contains("Still running") => "interim",
            line if line.starts_with("[Session finished]") => "final",
            line if line.starts_with("[Session failed]") => "failed",
            line if line.starts_with("[Session stopped]") => "stopped",
            _ => "other",
        })
        .collect();
    if kinds != expected {
        return Err(format!("expected {expected:?}: {told:#?}"));
    }
    let said = ["word-one", "word-two", "word-three"].map(|word| told.join("\n").matches(word).count());
    let wanted = match end {
        End::Done | End::Interim => [1, 1, 0],
        End::Failed | End::Limit => [1, 1, 1],
        End::Stopped => [0, 0, 1],
    };
    if said != wanted {
        return Err(format!("said {said:?}, not {wanted:?}: {told:#?}"));
    }
    if !fixture.kept()["open"].is_null() {
        return Err(format!("still open: {:#}", fixture.kept()));
    }
    Ok(())
}

// #6642: however the next turn begins and ends, its starter hears once as nothing is left running,
// with everything said by then.
#[tokio::test]
async fn every_end_with_nothing_left_running_reaches_the_starter_once() {
    let cases = beginnings().into_iter().flat_map(|(begin, row)| {
        [End::Done, End::Interim, End::Failed, End::Limit, End::Stopped].map(|end| (begin, row.clone(), end))
    });
    let checked = cases.map(|(begin, row, end)| async move {
        told_of(begin, row, end).await.err().map(|why| format!("begun by {begin}, {end:?}: {why}"))
    });
    let wrong: Vec<String> = futures_util::future::join_all(checked).await.into_iter().flatten().collect();
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n\n"));
}

/// A conversation as a box finds it: the request at `ago` minutes, its first turn ended a minute
/// after, then a turn begun by its build's end `later` minutes after that.
fn conversation(ago: u64, later: u64) -> Vec<Value> {
    let asked = now_ms_u64() - ago * 60_000;
    let row = |id: &str, minutes: u64, mut row: Value| {
        row["id"] = json!(id);
        row["time"] = json!({ "created": asked + minutes * 60_000 });
        row
    };
    let said = |text: &str| json!({ "type": "assistant", "content": [{ "type": "text", "text": text }] });
    let ended = || json!({ "type": "idle", "outcome": "succeeded" });
    vec![
        row("msg_1", 0, from_lead("Build it")),
        row("msg_2", 1, said("word-one")),
        row("idl_1", 1, ended()),
        row("msg_3", 1 + later, json!({ "type": "synthetic", "metadata": { "source": "shell" }, "text": "It ended." })),
        row("msg_4", 1 + later, said("word-two")),
        row("idl_2", 1 + later, ended()),
    ]
}

fn told_and_open(rows: &[Value]) -> Value {
    let at = rows[2]["time"]["created"].clone();
    json!({ "reply": "msg_2", "at": at, "failure": "",
        "through": { "id": "idl_1", "at": at },
        "open": { "request": "msg_1", "since": rows[0]["time"]["created"], "at": at, "until": now_ms_u64() + 3_600_000 } })
}

// Kuvo restarts between a report with its build still running and the end, which comes while it's
// down: told once it's back, once; and not again after the next restart.
#[tokio::test]
async fn an_end_while_the_box_was_down_is_told_once() {
    let rows = conversation(20, 5);
    let its = told_and_open(&rows);
    let fixture = started_with(Agent::new(rows.clone(), None), its).await;
    fixture.hears(1).await;
    assert!(fixture.told()[0].ends_with(":\nword-two"), "{:?}", fixture.told());
    let home = fixture.home.clone();
    drop(fixture);
    let again = self::fixture(Agent::new(rows, None), home).await;
    tokio::time::sleep(SETTLED).await;
    assert_eq!(again.told(), Vec::<String>::new());
}

// Kuvo restarts while a finish waits for the session's build: still nothing until that ends, then once.
#[tokio::test]
async fn a_finish_that_waits_outlives_a_restart() {
    let fixture = fresh(Agent::new(Vec::new(), None)).await;
    fixture.agent.begin(from_lead("Build it"), "word-one");
    fixture.agent.leave(Some(command()));
    fixture.agent.end(None);
    fixture.holds().await;
    let (home, agent) = (fixture.home.clone(), fixture.agent.clone());
    drop(fixture);
    let again = self::fixture(agent, home).await;
    tokio::time::sleep(SETTLED).await;
    assert_eq!(again.told(), Vec::<String>::new());
    again.agent.leave(None);
    again.hears(1).await;
    tokio::time::sleep(SETTLED).await;
    assert_eq!(again.told().len(), 1, "{:?}", again.told());
    assert!(again.told()[0].ends_with(":\nword-one"), "{:?}", again.told());
}

// Its build ended while its finish waited, and the turn that had it go on was cut short and never
// went on: what it said is told all the same, once; not while that's only just happened.
#[tokio::test]
async fn a_finish_that_waits_is_told_though_its_next_turn_was_cut_short() {
    for (ago, told) in [(50, 1), (10, 0)] {
        let mut rows = conversation(ago, 5);
        rows[5]["outcome"] = json!("interrupted");
        let asked = &rows[0]["time"]["created"];
        let waiting = json!({ "since": 1, "waiting": { WORK: { "from": "engine", "at": asked, "asked": asked } },
            "sessions": { WORK: { "reply": "msg_2" } } });
        let fixture = started_as(Agent::new(rows, None), waiting, None).await;
        if told == 1 {
            fixture.hears(1).await;
        }
        tokio::time::sleep(SETTLED).await;
        assert_eq!(fixture.told().len(), told, "{:?}", fixture.told());
        for line in fixture.told() {
            assert!(line.contains("word-one") && line.contains("word-two") && line.contains("cut short"), "{line}");
        }
    }
}

// A request an earlier Kuvo marked answered at a report with its build still running isn't told
// again as Kuvo updates, nor by what the session does by itself after.
#[tokio::test]
async fn a_request_an_older_kuvo_answered_isnt_told_again() {
    let rows = conversation(20, 5);
    let at = rows[2]["time"]["created"].clone();
    let its = json!({ "reply": "msg_2", "at": at, "failure": "", "request": "msg_1", "requestAt": rows[0]["time"]["created"], "requestTold": at });
    let fixture = started_with(Agent::new(rows, None), its).await;
    fixture.agent.begin(user("[Wake-up] Look."), "word-three");
    fixture.agent.end(None);
    tokio::time::sleep(SETTLED).await;
    assert_eq!(fixture.told(), Vec::<String>::new());
}

// Quiet for half an hour with its server still up: what it said since is sent, once, and what it
// says after that is still told as nothing is left running.
#[tokio::test]
async fn what_was_said_since_is_sent_after_half_an_hour_of_quiet() {
    let rows = conversation(45, 5);
    let its = told_and_open(&rows);
    let fixture = started_with(Agent::new(rows, Some(command())), its).await;
    fixture.hears(1).await;
    assert!(fixture.told()[0].contains(":\nword-two\n(Still running: `cargo build`"), "{:?}", fixture.told());
    tokio::time::sleep(SETTLED).await;
    assert_eq!(fixture.told().len(), 1);
    assert_eq!(fixture.kept()["through"]["id"], "idl_2");
    fixture.agent.begin(user("[Wake-up] Look."), "word-three");
    fixture.agent.leave(None);
    fixture.agent.end(None);
    fixture.hears(2).await;
    assert!(fixture.told()[1].ends_with(":\nword-three"), "{:?}", fixture.told());
}

// Only a little while since it said something: it waits.
#[tokio::test]
async fn what_was_said_since_waits_while_the_session_isnt_quiet() {
    let rows = conversation(25, 5);
    let its = told_and_open(&rows);
    let fixture = started_with(Agent::new(rows, Some(command())), its).await;
    tokio::time::sleep(SETTLED).await;
    assert_eq!(fixture.told(), Vec::<String>::new());
    assert_eq!(fixture.kept()["through"]["id"], "idl_1");
}

// A server left up past how long background work counts, with nothing said since: the request is
// over with no word more, and the person's next turn there is theirs.
#[tokio::test]
async fn a_server_left_up_past_its_limit_ends_the_request_without_a_word() {
    let rows: Vec<Value> = conversation(7 * 60, 5).into_iter().take(3).collect();
    let its = told_and_open(&rows);
    let mut server = command();
    server["commands"][0]["started"] = rows[1]["time"]["created"].clone();
    let fixture = started_with(Agent::new(rows, Some(server)), its).await;
    tokio::time::sleep(SETTLED).await;
    assert!(fixture.kept()["open"].is_null(), "{:#}", fixture.kept());
    fixture.agent.begin(user("What's this server?"), "word-three");
    fixture.agent.end(None);
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(fixture.told(), Vec::<String>::new());
}

// Its build ends in its first turn's last moment, and its agent goes on with that in a turn of its
// own: one report, with both.
#[tokio::test]
async fn a_build_ending_as_its_turn_does_is_told_with_what_it_says_of_it() {
    let fixture = fresh(Agent::new(Vec::new(), None)).await;
    let agent = &fixture.agent;
    agent.begin(from_lead("Build it"), "word-one");
    agent.completion.store(true, Ordering::SeqCst);
    agent.end(None);
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(fixture.told(), Vec::<String>::new());
    agent.begin(json!({ "type": "synthetic", "metadata": { "source": "shell" }, "text": "It ended." }), "word-two");
    agent.completion.store(false, Ordering::SeqCst);
    agent.end(None);
    fixture.hears(1).await;
    tokio::time::sleep(SETTLED).await;
    assert_eq!(fixture.told().len(), 1);
    assert!(fixture.told()[0].ends_with(":\nword-one\n\nword-two"), "{:?}", fixture.told());
}

/// The request answered, as kept, with all up to the end at `end` of `rows`.
fn answered_through(rows: &[Value], end: usize) -> Value {
    let at = &rows[end]["time"]["created"];
    json!({ "reply": rows[end - 1]["id"], "at": at, "failure": "", "request": "msg_1", "requestAt": rows[0]["time"]["created"],
        "requestTold": at, "through": { "id": rows[end]["id"], "at": at } })
}

// Told of long ago, with hundreds of sessions told of since: the person's own turn there is theirs,
// as is one in a session an earlier Kuvo let go of for as many others.
#[tokio::test]
async fn an_answered_session_stays_answered_however_many_others_there_are() {
    let rows: Vec<Value> = conversation(3 * 60, 5).into_iter().take(3).collect();
    let others = (0..450).map(|n| (format!("ses_{n}"), json!({ "request": "msg_1", "at": 5 })));
    let mut kept = Map::from_iter([(WORK.to_owned(), answered_through(&rows, 2))]);
    kept.extend(others);
    let let_go: Map<String, Value> = kept.iter().skip(50).map(|(id, its)| (id.clone(), its.clone())).collect();
    for sessions in [kept, let_go] {
        let told = json!({ "since": now_ms_u64() - 60_000, "sessions": sessions });
        let fixture = started_as(Agent::new(rows.clone(), None), told, None).await;
        fixture.agent.begin(user("[Wake-up] Look."), "word-two");
        fixture.agent.end(None);
        tokio::time::sleep(Duration::from_secs(3)).await;
        fixture.agent.begin(user("Just between us?"), "word-three");
        fixture.agent.end(None);
        tokio::time::sleep(Duration::from_secs(8)).await;
        assert_eq!(fixture.told(), Vec::<String>::new());
    }
}

// A server that runs on with no word of it: past how long it counts, the request is over by the
// time alone, so the person's turn there is theirs. What it said before that still goes.
#[tokio::test]
async fn a_request_is_over_by_the_time_though_nothing_says_so() {
    let rows = conversation(7 * 60, 5);
    let over = now_ms_u64() - 30 * 60_000;
    let mut server = command();
    server["commands"][0]["started"] = json!(over - 6 * 3_600_000);
    for (said, expected) in [(3, 0), (6, 1)] {
        let rows: Vec<Value> = rows.iter().take(said).cloned().collect();
        let mut its = told_and_open(&rows);
        its["open"]["until"] = json!(over);
        let fixture = started_with(Agent::new(rows, Some(server.clone())), its).await;
        // (Before what's open is looked at after a start.)
        fixture.agent.begin(user("Just between us?"), "word-three");
        fixture.agent.end(None);
        tokio::time::sleep(SETTLED).await;
        let told = fixture.told();
        assert_eq!(told.len(), expected, "{told:?}");
        assert!(told.iter().all(|line| line.ends_with(":\nword-two")), "{told:?}");
        assert!(fixture.kept()["open"].is_null(), "{:#}", fixture.kept());
    }
}

// One request done, then two more, each told of with a build running: what the build's end brings
// is told once, and neither of the two again.
#[tokio::test]
async fn requests_after_a_finished_one_are_each_told_once() {
    let fixture = fresh(Agent::new(Vec::new(), None)).await;
    let agent = &fixture.agent;
    agent.begin(from_lead("Plan it"), "word-one");
    agent.end(None);
    fixture.hears(1).await;
    agent.leave(Some(command()));
    // (Begun before either was asked.)
    tokio::time::sleep(Duration::from_millis(5)).await;
    for (count, word) in [(2, "word-two"), (3, "word-three")] {
        agent.begin(from_lead("Next"), word);
        agent.end(None);
        fixture.hears(count).await;
    }
    agent.begin(json!({ "type": "synthetic", "metadata": { "source": "shell" }, "text": "It ended." }), "word-four");
    agent.leave(None);
    agent.end(None);
    fixture.hears(4).await;
    tokio::time::sleep(SETTLED).await;
    let told = fixture.told();
    assert_eq!(told.len(), 4, "{told:#?}");
    for (line, word) in told.iter().zip(["word-one", "word-two", "word-three", "word-four"]) {
        assert!(line.contains(&format!(":\n{word}")) && line.matches("word-").count() == 1, "{told:#?}");
    }
}

// Several long turns since its last report, more than is read at once, then its starter writes:
// none of what it said is left out.
#[tokio::test]
async fn nothing_said_since_is_left_out_however_long_ago() {
    let mut rows = conversation(20, 5);
    let its = told_and_open(&rows);
    let at = rows[5]["time"]["created"].as_u64().unwrap();
    for step in 0..500u64 {
        rows.insert(5 + step as usize, json!({ "id": format!("msg_step{step}"), "type": "assistant", "content": [], "time": { "created": at } }));
    }
    let fixture = started_with(Agent::new(rows, Some(command())), its).await;
    fixture.agent.begin(from_lead("And the docs?"), "word-three");
    fixture.agent.end(None);
    fixture.hears(1).await;
    assert!(fixture.told()[0].contains(":\nword-two\n\nword-three\n(Still running"), "{:?}", fixture.told());
}

// Its conversation can't be read for a moment, as its build ends or as a turn of it does: that's
// told once it can be.
#[tokio::test]
async fn a_session_that_couldnt_be_read_is_told_of_once_it_can_be() {
    let fixture = fresh(Agent::new(Vec::new(), None)).await;
    let agent = &fixture.agent;
    agent.begin(from_lead("Build it"), "word-one");
    agent.leave(Some(command()));
    agent.end(None);
    fixture.holds().await;
    agent.unread.store(true, Ordering::SeqCst);
    agent.leave(None);
    tokio::time::sleep(Duration::from_secs(3)).await;
    agent.unread.store(false, Ordering::SeqCst);
    fixture.hears(1).await;
    assert!(fixture.told()[0].ends_with(":\nword-one"), "{:?}", fixture.told());
    agent.begin(from_lead("And the docs?"), "word-two");
    agent.unread.store(true, Ordering::SeqCst);
    agent.end(None);
    tokio::time::sleep(Duration::from_secs(2)).await;
    agent.unread.store(false, Ordering::SeqCst);
    fixture.hears(2).await;
    tokio::time::sleep(SETTLED).await;
    assert_eq!(fixture.told().len(), 2);
    assert!(fixture.told()[1].ends_with(":\nword-two"), "{:?}", fixture.told());
}

// The box stops as it sends a report, before that's there or just after: told once, either way.
#[tokio::test]
async fn a_report_being_sent_as_the_box_stops_is_told_once() {
    for stops in [Arrives::Not, Arrives::First] {
        let fixture = fresh(Agent::new(Vec::new(), None)).await;
        *fixture.agent.stops_sending.lock().unwrap() = Some(stops);
        fixture.agent.begin(from_lead("Build it"), "word-one");
        fixture.agent.end(None);
        tokio::time::sleep(Duration::from_secs(8)).await;
        let (home, agent) = (fixture.home.clone(), fixture.agent.clone());
        drop(fixture);
        *agent.stops_sending.lock().unwrap() = None;
        let again = self::fixture(agent, home).await;
        again.hears(1).await;
        tokio::time::sleep(SETTLED).await;
        assert_eq!(again.told().len(), 1, "{:?}", again.told());
        let waits = std::fs::read_to_string(again.home.path().join("run/work/wakes.json")).unwrap();
        assert_eq!(waits, "{}");
    }
}

// The box stopped with a report queued and not yet noted as told: what it tells is noted as it starts.
#[tokio::test]
async fn a_report_queued_as_the_box_stopped_is_told_once() {
    let rows = conversation(20, 5);
    let line = format!("[Session finished] \"{WORK}\" in work (address {WORK}), after 5 min:\nword-two");
    let waits = json!({ "lines": [line], "asks": false, "since": now_ms_u64(), "reports": { &line: {
        "session": WORK, "note": answered_through(&rows, 5) } } });
    // (Its finish waited until then, too.)
    let told = json!({ "since": 1, "sessions": { WORK: told_and_open(&rows) },
        "waiting": { WORK: { "from": "engine", "at": rows[0]["time"]["created"], "asked": rows[0]["time"]["created"] } } });
    let fixture = started_as(Agent::new(rows, None), told, Some(waits)).await;
    fixture.hears(1).await;
    tokio::time::sleep(SETTLED).await;
    assert_eq!(fixture.told().len(), 1, "{:?}", fixture.told());
}

// Paused at a usage limit until long after what it left running counts: as it goes on, that's the
// request's, and told.
#[tokio::test]
async fn a_request_paused_at_a_limit_goes_on_after_its_time() {
    let rows: Vec<Value> = conversation(9 * 60, 5).into_iter().take(3).collect();
    let mut its = told_and_open(&rows);
    its["open"]["until"] = json!(now_ms_u64() - 60 * 60_000);
    its["failure"] = json!("[usage limit paused]");
    let fixture = started_with(Agent::new(rows, None), its).await;
    fixture.agent.begin(user("[Wake-up] Your usage limit has reset: go on."), "word-three");
    fixture.agent.end(None);
    fixture.hears(1).await;
    tokio::time::sleep(SETTLED).await;
    assert_eq!(fixture.told().len(), 1, "{:?}", fixture.told());
    assert!(fixture.told()[0].ends_with(":\nword-three"), "{:?}", fixture.told());
}
