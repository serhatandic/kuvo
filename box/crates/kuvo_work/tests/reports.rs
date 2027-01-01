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
    directory::{Member, Roster},
    session::ComputerKind,
    setup_lists::{ResidentPeers, system_clock},
};
use kuvo_server::{Caller, DispatchRequest, Dispatcher, LineTiming, LocalOrigin, Registry, Transport};
use kuvo_store::now_ms_u64;
use kuvo_work::{
    bots::{Bots, Setting, setup::NoSetup},
    wakes::{Taken, Wakes},
    work::{Work, WorkSettings},
};
use serde_json::{Map, Value, json};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

const LEAD: &str = "ses_mira";
const WORK: &str = "ses_work";
/// A starter on another of your computers, and that computer.
const FAR: &str = "ses_far";
const STUDIO: [u8; 32] = [7; 32];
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
    archived: AtomicBool,
    /// What waits for the session's own turn.
    line: Mutex<Vec<Value>>,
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
            archived: AtomicBool::new(false),
            line: Mutex::default(),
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

    fn header(&self, id: &str) -> Map<String, Value> {
        let mut header = header(id);
        if id == WORK && self.archived.load(Ordering::SeqCst) {
            header["time"]["archived"] = json!(now_ms_u64());
        }
        header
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
        let rows = [LEAD, WORK].map(|id| AgentSessionRow { running: running.contains(id), header: self.header(id).into() });
        Box::pin(async move { Ok(rows.into()) })
    }

    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move {
            if self.unread.load(Ordering::SeqCst) {
                return Err(std::io::Error::other("The disk is busy."));
            }
            Ok([LEAD, WORK].contains(&id).then(|| self.header(id)))
        })
    }

    fn line<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async move { Ok(Some(if id == WORK { self.line.lock().unwrap().clone() } else { Vec::new() })) })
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

    fn put_in_line<'a>(&'a self, id: &'a str, prompt: AgentLinePrompt) -> AgentCall<'a, ()> {
        Box::pin(async move {
            if id == WORK {
                self.line.lock().unwrap().push(json!({ "id": prompt.id, "text": prompt.text, "delivery": "queue", "payload": { "metadata": prompt.metadata } }));
                return Ok(());
            }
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
    let studio = Member { id: None, key: STUDIO, address: None, name: "Studio".into(), kind: ComputerKind::Mac };
    let roster = Roster { here: None, name: "Fixture".into(), main: None, members: vec![studio] };
    let peers = ResidentPeers::start(home.path(), roster, None, None, Arc::new(system_clock)).await.unwrap();
    let setting = Setting { home: home.path().to_owned(), account: home.path().to_owned(), name: "Fixture".into(), is_mac: false };
    let wakes = Wakes::new(home.path(), engine.clone(), Taken::at_start(home.path()).await.unwrap());
    let bots = Bots::new(setting, wakes, peers.reader(), sessions.clone(), engine, Arc::new(NoSetup));
    let settings = WorkSettings::new(home.path(), home.path(), false);
    let work = Work::new(settings, home.path(), sessions, peers.reader(), Arc::new(NoSetup), bots);
    work.register(&mut registry);
    work.recover_background_commands().await;
    let watch = Watching(work.watch());
    // (Once it follows: what happened before a box knew of its sessions isn't news.)
    while told_in(home.path())["since"].is_null() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Fixture { home, _peers: peers, _watch: watch, agent, routes: registry.build(LineTiming::default()) }
}

/// What was told of every session, as it's kept.
fn told_in(home: &Path) -> Value {
    kuvo_store::work::TOLD.read(&home.join("run")).unwrap().unwrap_or_default()
}

async fn fresh(agent: Arc<Agent>) -> Fixture {
    fixture(agent, Arc::new(tempfile::tempdir().unwrap())).await
}

/// Goes on as if `time` had passed.
async fn later(time: Duration) {
    tokio::time::pause();
    tokio::time::advance(time).await;
    tokio::time::resume();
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

    /// Advance the watcher's timers while waiting for a real commit or delivery.
    /// A permanently paused runtime can skip straight to a timeout while SQLite
    /// is still working on another thread. Bound that work by real elapsed time.
    async fn recorded(&self, what: &str, count: usize, done: impl Fn(&Value) -> bool) {
        let mut commits = kuvo_store::work::TOLD.changes(&self.home.path().join("run"));
        let mut sent = self.agent.told.subscribe();
        let saved = async {
            while !done(&self.kept()) {
                commits.changed().await.unwrap();
            }
            while self.told().len() < count {
                sent.changed().await.unwrap();
            }
        };
        tokio::pin!(saved);
        let began = std::time::Instant::now();
        while tokio::time::timeout(Duration::from_millis(25), &mut saved).await.is_err() {
            assert!(began.elapsed() < Duration::from_secs(60), "never recorded {what}: {:#?}\n{}", self.told(), self.kept());
            later(Duration::from_secs(2)).await;
        }
    }

    /// After the exact turn and its deliveries, keep the full duplicate
    /// observation window on the watcher's clock.
    async fn finished_turn(&self, count: usize) {
        let end = self.agent.rows.lock().unwrap().last().unwrap()["id"].clone();
        self.recorded("end of turn", count, |kept| kept["through"]["id"] == end && kept["open"].is_null()).await;
        let mut sent = self.agent.told.subscribe();
        tokio::time::pause();
        let duplicate = tokio::time::timeout(SETTLED, sent.changed()).await;
        tokio::time::resume();
        assert!(duplicate.is_err(), "another delivery: {:?}", self.told());
        assert_eq!(self.told().len(), count, "{:?}", self.told());
    }

    /// Waits for its finish to be kept until something it left running ends.
    async fn holds(&self) {
        let held = async {
            loop {
                if told_in(self.home.path())["waiting"][WORK].is_object() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        if tokio::time::timeout(Duration::from_secs(20), held).await.is_err() {
            panic!("not held: {:#?}\n{}", self.told(), told_in(self.home.path()));
        }
    }

    fn kept(&self) -> Value {
        told_in(self.home.path())["sessions"][WORK].clone()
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
            // (What it had said went with that, and answered the request: what the person has it do
            // since is theirs.)
            agent.begin(user("Go on."), "word-three");
            agent.end(None);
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
    let shared = usize::from(!yours);
    let wanted = match end {
        End::Done | End::Interim => [1, shared, 0],
        End::Failed | End::Limit => [1, shared, 1],
        End::Stopped => [1, shared, 0],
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
// again as Kuvo updates; what the session says by itself after that is, once.
#[tokio::test]
async fn a_request_an_older_kuvo_answered_isnt_told_again() {
    let rows = conversation(20, 5);
    let at = rows[2]["time"]["created"].clone();
    let its = json!({ "reply": "msg_4", "at": at, "failure": "", "request": "msg_1", "requestAt": rows[0]["time"]["created"], "requestTold": at });
    let fixture = started_with(Agent::new(rows, None), its).await;
    tokio::time::sleep(SETTLED).await;
    assert_eq!(fixture.told(), Vec::<String>::new());
    fixture.agent.begin(user("[Wake-up] Look."), "word-three");
    fixture.agent.end(None);
    fixture.hears(1).await;
    tokio::time::sleep(SETTLED).await;
    assert_eq!(fixture.told().len(), 1, "{:?}", fixture.told());
    assert!(fixture.told()[0].ends_with(":\nword-three"), "{:?}", fixture.told());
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
    fixture.recorded("answer to msg_1", 0, |kept| kept["request"] == "msg_1" && kept["open"].is_null()).await;
    assert!(fixture.kept()["open"].is_null(), "{:#}", fixture.kept());
    fixture.agent.begin(user("What's this server?"), "word-three");
    fixture.agent.end(None);
    fixture.finished_turn(0).await;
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

// Told of long ago, with hundreds of sessions told of since: what it says by itself is told, and no
// more than that; the person's own turn there is theirs, as is one in a session an earlier Kuvo let
// go of for as many others.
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
        fixture.hears(1).await;
        fixture.agent.begin(user("Just between us?"), "word-three");
        fixture.agent.end(None);
        tokio::time::sleep(Duration::from_secs(8)).await;
        assert_eq!(fixture.told().len(), 1, "{:?}", fixture.told());
        assert!(fixture.told()[0].ends_with(":\nword-two"), "{:?}", fixture.told());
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
        fixture.finished_turn(expected).await;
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
    let mut running = command();
    running["commands"][0]["started"] = json!(at);
    let fixture = started_with(Agent::new(rows, Some(running)), its).await;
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

// #6642: a command of its own ends, and what tells it of that reaches it only a while later (Kuvo
// gathers those for 45 s). What it says then is its final report, whether or not it said more
// after the first.
#[tokio::test]
async fn what_it_says_once_its_ended_command_woke_it_is_told() {
    let mut wrong = Vec::new();
    for more in [false, true] {
        let fixture = fresh(Agent::new(Vec::new(), None)).await;
        let agent = &fixture.agent;
        agent.begin(from_lead("Build it"), "word-one");
        agent.leave(Some(command()));
        agent.end(None);
        tokio::time::sleep(Duration::from_secs(4)).await;
        if more {
            agent.begin(user("[Wake-up] Look."), "word-more");
            agent.end(None);
            tokio::time::sleep(Duration::from_secs(4)).await;
        }
        agent.leave(None);
        tokio::time::sleep(Duration::from_secs(45)).await;
        agent.begin(json!({ "type": "synthetic", "metadata": { "source": "shell" }, "text": "It ended." }), "word-final");
        agent.end(None);
        tokio::time::sleep(SETTLED).await;
        if fixture.told().iter().filter(|line| line.contains("word-final")).count() != 1 {
            wrong.push(format!("more said before: {more}: {:#?}", fixture.told()));
        }
    }
    assert!(wrong.is_empty(), "never told its final report:\n{}", wrong.join("\n"));
}

// A finished request doesn't end what its starter hears: each later turn that began by itself is
// told once; the person's own is theirs.
#[tokio::test]
async fn a_turn_after_a_finished_request_is_told_unless_the_person_began_it() {
    let mut wrong = Vec::new();
    for (begin, row) in beginnings() {
        let fixture = fresh(Agent::new(Vec::new(), None)).await;
        fixture.agent.begin(from_lead("Build it"), "word-one");
        fixture.agent.end(None);
        fixture.finished_turn(1).await;
        fixture.agent.begin(row, "word-two");
        fixture.agent.end(None);
        fixture.finished_turn(1 + usize::from(begin != "the person")).await;
        assert_eq!(fixture.told().iter().filter(|line| line.contains("word-one")).count(), 1);
        let count = fixture.told().iter().filter(|line| line.contains("word-two")).count();
        if count != usize::from(begin != "the person") {
            wrong.push(format!("begun by {begin}: told {count} times"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

// #6660: beta.102 kept a report for a starter on another computer, which it couldn't send, for a
// month. Kuvo now can: one from weeks ago isn't sent any more, a later one is.
#[tokio::test]
async fn a_report_kept_for_weeks_for_another_computer_isnt_sent() {
    let mut wrong = Vec::new();
    for (days, goes) in [(21, false), (2, true), (0, true)] {
        let home = Arc::new(tempfile::tempdir().unwrap());
        let ended = now_ms_u64() - days * 86_400_000 - 60_000;
        let line = format!("[Session finished] \"Old\" in work (address {WORK}), after 5 min:\nDone.");
        write(home.path(), "run/work/told.json", &json!({ "since": now_ms_u64(), "sessions": { WORK: { "at": ended } } }).to_string());
        // (Another line waits since long before.)
        let since = now_ms_u64() - 25 * 86_400_000;
        write(home.path(), "run/work/wakes.json", &json!({ FAR: { "lines": [line], "asks": false, "since": since } }).to_string());
        write(home.path(), "run/work/homes.json", &json!({ FAR: { "key": kuvo_wire::keys::encode(&STUDIO), "at": 1 } }).to_string());
        let _fixture = fixture(Agent::new(Vec::new(), None), home.clone()).await;
        tokio::time::sleep(SETTLED).await;
        let sent = std::fs::read_dir(home.path().join("run/outbox/sending")).into_iter().flatten().flatten()
            .filter_map(|file| serde_json::from_slice::<Value>(&std::fs::read(file.path()).ok()?).ok())
            .filter(|letter| letter["news"][0]["ended"] == ended && letter["text"] == line.as_str()).count();
        let waits = std::fs::read_to_string(home.path().join("run/work/wakes.json")).unwrap();
        if sent != usize::from(goes) || waits != "{}" {
            wrong.push(format!("{days} days old: sent {sent} times, {waits} waits"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

// #6660: a session beta.102 no longer had a record of, as it kept 400, and that changed as Kuvo
// updated: however it ended back then, it isn't told again.
#[tokio::test]
async fn an_old_session_without_a_record_isnt_told_again_however_it_ended() {
    let mut wrong = Vec::new();
    for outcome in ["succeeded", "failed", "interrupted"] {
        let mut rows: Vec<Value> = conversation(21 * 24 * 60, 5);
        rows[5]["outcome"] = json!(outcome);
        if outcome == "failed" {
            rows[5]["error"] = json!({ "type": "provider.unknown", "message": "The tool broke." });
        }
        let others: Map<String, Value> = (0..400).map(|n| (format!("ses_{n}"), json!({ "request": "msg_1", "at": now_ms_u64() - 5_000_000 + n }))).collect();
        let told = json!({ "since": now_ms_u64() - 60_000, "sessions": others });
        let fixture = started_as(Agent::new(rows, None), told, None).await;
        tokio::time::sleep(SETTLED).await;
        if !fixture.told().is_empty() {
            wrong.push(format!("{outcome}: {:?}", fixture.told()));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// As a box finds it as it starts: the session's command ended as its finish waited for that, and
/// its wake-up was still to be sent, or `sent` and waiting for its turn.
async fn stopped_before_its_wake(sent: bool) -> Fixture {
    let rows: Vec<Value> = conversation(5, 0).into_iter().take(3).collect();
    let asked = rows[0]["time"]["created"].as_u64().unwrap();
    let start = |woken: bool| {
        let home = Arc::new(tempfile::tempdir().unwrap());
        write(home.path(), "run/work/told.json", &json!({ "since": now_ms_u64(), "sessions": { WORK: { "reply": "msg_2" } },
            "waiting": { WORK: { "from": "engine", "at": asked, "asked": asked } } }).to_string());
        write(home.path(), "run/background-commands/bg_1.json", &json!({ "id": "bg_1", "session": WORK, "command": "make",
            "note": "Build", "folder": "/work", "log": "/nowhere", "started": asked, "state": "done", "exit": 0,
            "durationMs": now_ms_u64() - asked - 1_000, "woken": woken }).to_string());
        home
    };
    let agent = Agent::new(rows.clone(), None);
    if sent {
        // (As another box sent it.)
        let other = fixture(Agent::new(rows, None), start(false)).await;
        agent.line.lock().unwrap().append(&mut other.agent.line.lock().unwrap());
    }
    let fixture = fixture(agent, start(sent)).await;
    assert_eq!(fixture.agent.line.lock().unwrap().len(), 1, "its wake-up waits, once");
    fixture
}

// Kuvo restarts between the end of a session's command and the turn that wakes: told once, with
// what that turn says, and nothing before it.
#[tokio::test]
async fn a_restart_before_an_ended_command_wakes_it_is_told_once() {
    for sent in [false, true] {
        let fixture = stopped_before_its_wake(sent).await;
        tokio::time::sleep(Duration::from_secs(40)).await;
        assert_eq!(fixture.told(), Vec::<String>::new(), "sent: {sent}");
        let wake = fixture.agent.line.lock().unwrap().pop().unwrap();
        fixture.agent.begin(user(wake["text"].as_str().unwrap()), "word-final");
        fixture.agent.end(None);
        fixture.hears(1).await;
        tokio::time::sleep(SETTLED).await;
        assert_eq!(fixture.told().len(), 1, "sent: {sent}: {:?}", fixture.told());
        assert!(fixture.told()[0].ends_with(":\nword-one\n\nword-final"), "{:?}", fixture.told());
    }
}

// The end of its command never gives a session a turn, as it was stopped or archived meanwhile, or
// its agent can't start: its starter hears what it last said, once.
#[tokio::test]
async fn a_wake_up_that_comes_to_nothing_leaves_nobody_waiting() {
    for how in ["stopped", "archived", "can't start"] {
        let fixture = stopped_before_its_wake(true).await;
        match how {
            "stopped" => fixture.stop().await,
            "archived" => fixture.agent.archived.store(true, Ordering::SeqCst),
            _ => {
                fixture.agent.set_running(true);
                let wake = fixture.agent.line.lock().unwrap().pop().unwrap();
                fixture.agent.write(user(wake["text"].as_str().unwrap()));
                fixture.agent.end(Some(json!({ "type": "signin", "message": "Sign in again." })));
            }
        }
        fixture.hears(1).await;
        tokio::time::sleep(SETTLED).await;
        assert_eq!(fixture.told().len(), 1, "{how}: {:?}", fixture.told());
        assert_eq!(fixture.told()[0].matches("word-one").count(), 1, "{how}: {:?}", fixture.told());
    }
}

// What's told of late says when it was.
#[tokio::test]
async fn a_report_that_comes_late_says_when_it_was() {
    let rows: Vec<Value> = conversation(3 * 60 + 2, 5).into_iter().take(3).collect();
    let told = json!({ "since": rows[0]["time"]["created"], "sessions": {} });
    let fixture = started_as(Agent::new(rows, None), told, None).await;
    fixture.hears(1).await;
    assert!(fixture.told()[0].ends_with(":\n(This was 3 hours ago. It couldn't reach you until now.)\nword-one"), "{:?}", fixture.told());
}

/// A session answered at the end of its first turn, as told by an older box where not `now`.
fn answered(rows: &[Value], now: bool) -> Value {
    let at = &rows[2]["time"]["created"];
    let mut its = json!({ "reply": "msg_2", "at": at, "failure": "", "request": "msg_1", "requestAt": rows[0]["time"]["created"], "requestTold": at });
    if now {
        its["through"] = json!({ "id": "idl_1", "at": at });
    }
    its
}

// What a session did by itself since its request was answered is told with its server still up, or
// as its command ends. The person's turn with it after that is still theirs.
#[tokio::test]
async fn the_persons_turn_after_what_it_did_by_itself_isnt_told() {
    let mut server = command();
    server["commands"][0]["ports"] = json!([3000]);
    for (left, now) in [(server.clone(), true), (server, false), (command(), true), (command(), false)] {
        let rows: Vec<Value> = conversation(20, 5).into_iter().take(3).collect();
        let its = answered(&rows, now);
        let fixture = started_with(Agent::new(rows, Some(left.clone())), its).await;
        fixture.agent.begin(user("[Wake-up] Look."), "word-two");
        fixture.agent.end(None);
        if left["commands"][0]["ports"].is_array() {
            fixture.hears(1).await;
        } else {
            fixture.holds().await;
        }
        fixture.agent.begin(user("Just between us?"), "word-three");
        fixture.agent.end(None);
        tokio::time::sleep(Duration::from_secs(3)).await;
        fixture.agent.leave(None);
        fixture.hears(1).await;
        tokio::time::sleep(SETTLED).await;
        assert_eq!(fixture.told().len(), 1, "{left} {now}: {:?} {:?}", fixture.told(), fixture.agent.told_ids);
        assert!(fixture.told()[0].ends_with(":\nword-two"), "{left} {now}: {:?}", fixture.told());
    }
}

// Stopped just after its turn ended, its report noted and not sent yet: what it said is told, once.
#[tokio::test]
async fn a_stop_right_after_its_report_loses_nothing() {
    for after in [0, 1_500, 3_000] {
        let fixture = fresh(Agent::new(Vec::new(), None)).await;
        fixture.agent.begin(from_lead("Build it"), "word-one");
        fixture.agent.end(None);
        tokio::time::sleep(Duration::from_millis(after)).await;
        fixture.stop().await;
        fixture.hears(1).await;
        tokio::time::sleep(SETTLED).await;
        assert_eq!(fixture.told().join("\n").matches("word-one").count(), 1, "after {after} ms: {:?}", fixture.told());
    }
}

// The person's own turn fails while its finish waits for its command's end, whose wake-up gets no
// turn after that: its starter hears what it said all the same.
#[tokio::test]
async fn a_failed_turn_of_the_persons_doesnt_hold_its_report() {
    let fixture = stopped_before_its_wake(true).await;
    fixture.agent.line.lock().unwrap().clear();
    fixture.agent.begin(user("Just between us?"), "word-two");
    fixture.agent.end(Some(json!({ "type": "signin", "message": "Sign in again." })));
    fixture.hears(1).await;
    tokio::time::sleep(SETTLED).await;
    assert_eq!(fixture.told().len(), 1, "{:?}", fixture.told());
    assert!(fixture.told()[0].contains("word-one"), "{:?}", fixture.told());
}

// Its starter's request fails, and so does the person's own try after that: it's still to be done,
// so nothing is told as finished until a turn of it ends well, whoever set that going.
#[tokio::test]
async fn a_request_that_failed_twice_is_told_as_finished_only_once_its_done() {
    let fixture = stopped_before_its_wake(true).await;
    let refused = || Some(json!({ "type": "signin", "message": "Sign in again." }));
    let wake = fixture.agent.line.lock().unwrap().pop().unwrap();
    fixture.agent.set_running(true);
    fixture.agent.write(user(wake["text"].as_str().unwrap()));
    fixture.agent.end(refused());
    fixture.hears(1).await;
    fixture.agent.set_running(true);
    fixture.agent.write(user("Go on."));
    fixture.agent.end(refused());
    tokio::time::sleep(Duration::from_secs(40)).await;
    assert!(!fixture.told().join("\n").contains("[Session finished]"), "{:?}", fixture.told());
    fixture.agent.begin(user("Now go on."), "word-done");
    fixture.agent.end(None);
    let before = fixture.told().len();
    fixture.hears(before + 1).await;
    tokio::time::sleep(SETTLED).await;
    assert_eq!(fixture.told().join("\n").matches("word-done").count(), 1, "{:?}", fixture.told());
}

// A session whose own wake-ups can't be read may have one that goes on with its work: its starter
// waits for that, but not for good.
#[cfg(unix)]
#[tokio::test]
async fn a_session_whose_wake_ups_cant_be_read_is_told_of_after_a_while() {
    let home = Arc::new(tempfile::tempdir().unwrap());
    write(home.path(), &format!("wakes/{WORK}/session"), WORK);
    std::os::unix::fs::symlink("wakes", home.path().join("wakes").join(WORK).join("wakes")).unwrap();
    let fixture = fixture(Agent::new(Vec::new(), None), home).await;
    fixture.agent.begin(from_lead("Build it"), "word-one");
    fixture.agent.end(None);
    fixture.holds().await;
    assert_eq!(fixture.told(), Vec::<String>::new());
    later(Duration::from_secs(31 * 60)).await;
    // (Kept as waiting a moment before its next look is set: one set only after that jump is a minute
    // further on. Within an hour in all.)
    for _ in 0..29 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if !fixture.told().is_empty() {
            break;
        }
        later(Duration::from_secs(60)).await;
    }
    fixture.hears(1).await;
    assert!(fixture.told()[0].contains("word-one"), "{:?}", fixture.told());
}

#[tokio::test]
async fn a_service_neither_holds_a_report_nor_tells_the_starter_of_its_exit() {
    let fixture = fresh(Agent::new(Vec::new(), None)).await;
    let agent = &fixture.agent;
    agent.begin(from_lead("Start the preview"), "Preview ready");
    let mut server = command();
    server["commands"][0]["command"] = json!("cd web && npm run dev");
    server["commands"][0]["ports"] = json!([5173]);
    agent.leave(Some(server));
    agent.end(None);
    fixture.finished_turn(1).await;
    assert!(!fixture.told()[0].contains("Still running"));
    agent.leave(None);
    agent.begin(json!({ "type": "user", "metadata": { "kuvo": { "serviceResult": true } },
        "text": "[Wake-up] Background command ended." }), "Preview ended");
    agent.end(None);
    fixture.finished_turn(1).await;
}

#[tokio::test]
async fn a_build_beside_a_service_waits_through_delivery_and_the_follow_up() {
    let fixture = fresh(Agent::new(Vec::new(), None)).await;
    let agent = &fixture.agent;
    agent.begin(from_lead("Build it"), "Started");
    let mut server = command();
    server["commands"][0]["ports"] = json!([5173]);
    let mut both = server.clone();
    both["commands"].as_array_mut().unwrap().push(json!({ "id": "render", "started": now_ms_u64(), "command": "render" }));
    agent.leave(Some(both));
    agent.end(None);
    fixture.holds().await;
    agent.completion.store(true, Ordering::SeqCst);
    agent.leave(Some(server));
    later(SETTLED).await;
    assert!(fixture.told().is_empty());
    agent.begin(user("[Wake-up] Background command ended."), "Rendered");
    agent.completion.store(false, Ordering::SeqCst);
    agent.end(None);
    fixture.finished_turn(1).await;
    assert!(fixture.told()[0].contains("Rendered"));
}

#[tokio::test]
async fn a_finite_start_script_reports_the_exit_even_with_a_service_name() {
    let fixture = fresh(Agent::new(Vec::new(), None)).await;
    let agent = &fixture.agent;
    agent.begin(from_lead("Run the validation"), "Started");
    let mut job = command();
    job["commands"][0]["command"] = json!("npm start");
    agent.leave(Some(job));
    agent.end(None);
    fixture.holds().await;
    agent.begin(user("[Wake-up] Background command ended."), "Checks passed");
    agent.leave(None);
    agent.end(None);
    fixture.finished_turn(1).await;
    assert!(fixture.told()[0].contains("Checks passed"));
}

#[tokio::test]
async fn a_steer_after_launch_still_waits_for_the_job_once() {
    let fixture = fresh(Agent::new(Vec::new(), None)).await;
    let agent = &fixture.agent;
    agent.begin(from_lead("Build"), "Started");
    let mut job = command();
    let at = now_ms_u64();
    agent.rows.lock().unwrap()[0]["time"]["created"] = json!(at - 2);
    job["commands"][0]["started"] = json!(at - 1);
    agent.leave(Some(job));
    agent.write(from_lead("Include the checks"));
    agent.end(None);
    fixture.holds().await;
    assert!(fixture.told().is_empty());
    agent.begin(user("[Wake-up] Background command ended."), "All green");
    agent.leave(None);
    agent.end(None);
    fixture.finished_turn(1).await;
    assert!(fixture.told()[0].contains("All green"));
}

#[tokio::test]
async fn a_personal_turn_while_a_build_runs_stays_out_of_its_report() {
    let fixture = fresh(Agent::new(Vec::new(), None)).await;
    let agent = &fixture.agent;
    agent.begin(from_lead("Build"), "Started");
    agent.leave(Some(command()));
    agent.end(None);
    fixture.holds().await;
    agent.begin(user("What is my next appointment?"), "Lunch");
    agent.end(None);
    fixture.holds().await;
    agent.begin(user("[Wake-up] Background command ended."), "All green");
    agent.leave(None);
    agent.end(None);
    fixture.finished_turn(1).await;
    let report = &fixture.told()[0];
    assert!(report.contains("Started") && report.contains("All green") && !report.contains("Lunch"), "{report}");
}
