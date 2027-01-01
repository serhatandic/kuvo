//! Stopping the work a bot runs, moving it to another model and resuming it, through the real engine, queue, limit watcher, stop routes and
//! agents' tools in a scratch home, with stand-in coding agents. Usage reports the reset only
//! after Stop has answered. An unstopped session shows that the watcher acted on it.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use http::{HeaderMap, Method, StatusCode};
use kuvo_engine::{
    AgentCall, AgentCatalog, AgentLinePrompt, AgentModel, AgentModelSource, AgentSessionRead, AgentSessionRow, AgentSessionSource,
    CatalogRead, Engine, ModelAccount, SwitchWaits,
};
use kuvo_peers::{
    directory::Roster,
    setup_lists::{ResidentPeers, system_clock},
};
use kuvo_server::{Caller, DispatchRequest, Dispatcher, LineTiming, LocalOrigin, Registry, Transport};
use kuvo_store::{now_ms_u64, wakes::{Contents, Place, Wake, Watch}};
use kuvo_work::{
    bots::{Bots, Setting, setup::NoSetup},
    wakes::{Taken, Wakes},
    work::{Work, WorkSettings},
};
use serde_json::{Map, Value, json};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

const BOT: &str = "bot_mira";
const LEAD: &str = "ses_mira";
/// Waits at the same limit, and nobody stops it.
const LEFT: &str = "ses_left";

struct Agent {
    sessions: Mutex<HashMap<String, Map<String, Value>>>,
    running: watch::Sender<Arc<BTreeSet<String>>>,
    reset: watch::Sender<u64>,
    sent: watch::Sender<Vec<(String, String)>>,
    /// The ids of the messages it has.
    has: Mutex<BTreeSet<String>>,
    /// What each conversation shows of who switched its model.
    switched: Mutex<Vec<(String, String)>>,
    /// What a turn does before it goes on on another model.
    waits: Mutex<SwitchWaits>,
    /// Those that ask to run something.
    asking: Mutex<BTreeSet<String>>,
    /// How often anything was read of one conversation.
    left: Mutex<BTreeMap<String, Value>>,
    reads: AtomicUsize,
}

impl Agent {
    fn new(sessions: &[(&str, Option<&str>)]) -> Arc<Self> {
        let sessions = sessions.iter().map(|(id, lead)| {
            let kuvo = match lead {
                Some(lead) => json!({ "startedBy": lead, "by": { "bot": BOT, "name": "Mira" } }),
                None => json!({}),
            };
            let header = json!({
                "id": id, "title": id, "location": { "directory": "/work" },
                "model": { "providerID": "claude-code", "id": "opus", "variant": "high" },
                "time": { "created": 1, "updated": 1 }, "metadata": { "kuvo": kuvo },
            });
            ((*id).to_owned(), header.as_object().unwrap().clone())
        });
        Arc::new(Self {
            sessions: Mutex::new(sessions.collect()),
            running: watch::channel(Arc::default()).0,
            reset: watch::channel(0).0,
            sent: watch::channel(Vec::new()).0,
            has: Mutex::default(),
            switched: Mutex::default(),
            waits: Mutex::new(SwitchWaits::Step),
            asking: Mutex::default(),
            left: Mutex::default(),
            reads: AtomicUsize::new(0),
        })
    }

    fn sent_to(&self, session: &str) -> Vec<String> {
        self.sent.borrow().iter().filter(|(to, _)| to == session).map(|(_, text)| text.clone()).collect()
    }
}

impl AgentSessionSource for Agent {
    fn asks<'a>(&'a self, id: &'a str) -> AgentCall<'a, (Vec<Value>, Vec<Value>)> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let asks = self.asking.lock().unwrap().contains(id).then(|| json!({ "id": "per_one", "action": "bash", "resources": ["make"] }));
        Box::pin(async move { Ok((asks.into_iter().collect(), Vec::new())) })
    }

    fn asking(&self) -> AgentCall<'_, Option<BTreeSet<String>>> {
        Box::pin(async { Ok(Some(self.asking.lock().unwrap().clone())) })
    }

    fn left_running<'a>(&'a self, _: &'a str) -> AgentCall<'a, Option<Value>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(None) })
    }

    fn all_left_running(&self) -> AgentCall<'_, BTreeMap<String, Value>> {
        Box::pin(async { Ok(self.left.lock().unwrap().clone()) })
    }

    fn inventory(&self) -> AgentSessionRead<'_> {
        let running = self.running.borrow().clone();
        let rows = self.sessions.lock().unwrap().iter().map(|(id, header)| AgentSessionRow { running: running.contains(id), header: header.clone() }).collect();
        Box::pin(async move { Ok(rows) })
    }

    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { Ok(self.sessions.lock().unwrap().get(id).cloned()) })
    }

    fn line<'a>(&'a self, _: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async { Ok(Some(Vec::new())) })
    }

    fn recent<'a>(&'a self, _: &'a str, _: u32) -> AgentCall<'a, Vec<Value>> {
        Box::pin(async {
            Ok(vec![
                json!({ "type": "idle", "outcome": "failed", "time": { "created": 2 } }),
                json!({ "type": "assistant", "time": { "created": 1 }, "tokens": { "input": 1_500, "output": 500, "cache": { "read": 120_000, "write": 6_000 } } }),
            ])
        })
    }

    fn switch_model<'a>(&'a self, id: &'a str, model: Value, said: Option<String>) -> AgentCall<'a, Option<Option<SwitchWaits>>> {
        Box::pin(async move {
            let mut sessions = self.sessions.lock().unwrap();
            let Some(header) = sessions.get_mut(id) else { return Ok(None) };
            header.insert("model".into(), model);
            self.switched.lock().unwrap().extend(said.map(|said| (id.to_owned(), said)));
            Ok(Some(self.running.borrow().contains(id).then(|| *self.waits.lock().unwrap())))
        })
    }

    fn put_in_line<'a>(&'a self, id: &'a str, prompt: AgentLinePrompt) -> AgentCall<'a, ()> {
        Box::pin(async move {
            self.has.lock().unwrap().insert(prompt.id);
            self.sent.send_modify(|sent| sent.push((id.to_owned(), prompt.text)));
            Ok(())
        })
    }

    fn has_message<'a>(&'a self, _: &'a str, message: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async move { Ok(self.has.lock().unwrap().contains(message)) })
    }

    fn interrupt<'a>(&'a self, id: &'a str, _: bool) -> AgentCall<'a, bool> {
        Box::pin(async move {
            let mut running = (**self.running.borrow()).clone();
            let was = running.remove(id);
            self.running.send_replace(Arc::new(running));
            Ok(was)
        })
    }

    fn running_changes(&self) -> Option<watch::Receiver<Arc<BTreeSet<String>>>> {
        Some(self.running.subscribe())
    }
}

impl AgentModelSource for Agent {
    fn plan_limit_changes(&self) -> Option<watch::Receiver<u64>> {
        Some(self.reset.subscribe())
    }

    fn plan_limit_reset(&self, _: &str, _: &str, _: u64, _: bool) -> Option<u64> {
        let at = *self.reset.borrow();
        (at != 0).then_some(at)
    }

    fn catalog(&self, _: bool) -> CatalogRead<'_, AgentCatalog> {
        let account = |provider: &str, kind: &str, signed_in| ModelAccount {
            provider: provider.into(), kind: kind.into(), id: provider.into(), name: provider.into(), short_name: provider.into(),
            label: None, signed_in_as: None, plan: None, installed: true, signed_in, complete: true, removed: false, state: None,
        };
        let model = |provider: &str, id: &str, name: &str, efforts: &[&str]| AgentModel {
            provider: provider.into(), id: id.into(), name: name.into(), aliases: Vec::new(),
            efforts: efforts.iter().map(|effort| (*effort).to_owned()).collect(), default_effort: None, speeds: Vec::new(),
            hidden: false, retiring: false, provisional: false,
        };
        Box::pin(async move {
            Ok(AgentCatalog {
                accounts: vec![account("claude-code", "claude", true), account("claude-code@work", "claude", false), account("codex-cli", "codex", true)],
                models: vec![
                    model("claude-code", "opus", "Opus", &["low", "high"]),
                    model("claude-code", "sonnet", "Sonnet", &["low", "high"]),
                    model("claude-code@work", "opus", "Opus", &["low", "high"]),
                    model("codex-cli", "gpt", "GPT", &[]),
                ],
                unavailable: Vec::new(),
                generations: Default::default(),
            })
        })
    }

    fn session_folder<'a>(&'a self, _: &'a str) -> CatalogRead<'a, Option<String>> {
        Box::pin(async { Ok(None) })
    }
}

struct Fixture {
    home: tempfile::TempDir,
    _peers: ResidentPeers,
    engine: Engine,
    work: Work,
    agent: Arc<Agent>,
    routes: Dispatcher,
}

/// `queues`: each conversation's queue as it was saved.
async fn fixture(agent: Arc<Agent>, mut queues: Value) -> Fixture {
    let home = tempfile::tempdir().unwrap();
    for (session, queue) in queues.as_object_mut().unwrap() {
        for item in queue["waiting"].as_array_mut().unwrap() {
            let id = format!("{}{}", item["id"].as_str().unwrap(), session.trim_start_matches("ses_"));
            item["id"] = json!(id);
        }
        kuvo_store::test_queue::save(home.path(), session, queue.clone());
    }
    write(home.path(), &format!("bots/{BOT}/bot.json"), &json!({ "kuvo": 1, "id": BOT, "name": "Mira" }).to_string());
    write(home.path(), &format!("bots/{BOT}/session"), LEAD);
    write(home.path(), &format!("bots/{BOT}/via"), "bridge");
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_model_source(agent.clone()).with_agent_sessions(agent.clone());
    let mut registry = Registry::new();
    let sessions = engine.register(&mut registry);
    let roster = Roster { here: None, name: "Fixture".into(), main: None, members: Vec::new() };
    let peers = ResidentPeers::start(home.path(), roster, None, None, Arc::new(system_clock)).await.unwrap();
    let setting = Setting { home: home.path().to_owned(), account: home.path().to_owned(), name: "Fixture".into(), is_mac: false };
    let wakes = Wakes::new(home.path(), engine.clone(), Taken::at_start(home.path()).await.unwrap());
    let bots = Bots::new(setting, wakes, peers.reader(), sessions.clone(), engine.clone(), Arc::new(NoSetup));
    let settings = WorkSettings::new(home.path(), home.path(), false);
    let work = Work::new(settings, home.path(), sessions, peers.reader(), Arc::new(NoSetup), bots);
    work.register(&mut registry);
    Fixture { home, _peers: peers, engine, work, agent, routes: registry.build(LineTiming::default()) }
}

fn write(home: &Path, file: &str, text: &str) {
    let file = home.join(file);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

impl Fixture {
    async fn post(&self, path: &str) {
        let request = DispatchRequest {
            method: Method::POST,
            path: path.into(),
            headers: HeaderMap::new(),
            body: "{}".into(),
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
        };
        let answer = self.routes.dispatch(request, CancellationToken::new()).await;
        assert_eq!(answer.status, StatusCode::OK, "{path}");
    }

    /// What the lead's tool `name` says back, called as its conversation calls it.
    async fn tool(&self, name: &str, args: Value) -> (bool, String) {
        let said = self.work.agent_tool(name, args.as_object().unwrap(), Some(LEAD), None, None, &CancellationToken::new()).await.unwrap();
        (said.refused, said.text)
    }

    fn queue(&self, session: &str) -> Value {
        kuvo_store::test_queue::saved(self.home.path(), session)
    }

    /// How list_sessions says the lead's sessions stand.
    async fn states(&self) -> HashMap<String, String> {
        let engine = self.engine.bot_engine().unwrap();
        let rows = self.work.live_rows(&engine, LEAD, 40, |_| true).await.unwrap();
        rows.iter().map(|row| (row["session"].as_str().unwrap().to_owned(), row["state"].as_str().unwrap().to_owned())).collect()
    }

    async fn reset_limit(&self) {
        let mut sent = self.agent.sent.subscribe();
        assert!(self.agent.sent_to(LEFT).is_empty());
        self.agent.reset.send_replace(now_ms_u64());
        let went = sent.wait_for(|sent| sent.iter().any(|(to, _)| to == LEFT));
        tokio::time::timeout(Duration::from_secs(60), went).await.expect("the reset never came").unwrap();
    }
}

fn at_limit(waits: bool) -> Value {
    // Old enough to trust a new Usage reading, with its advertised reset still ahead.
    let now = now_ms_u64();
    let waiting = if waits {
        json!([{ "id": "msg_waits", "text": "Next", "words": "Next", "delivery": "queue", "at": now_ms_u64() }])
    } else {
        json!([])
    };
    json!({ "paused": true, "held": [], "waiting": waiting,
        "limitStop": { "message": "Usage limit reached.", "provider": "claude-code", "model": "opus", "resetsAt": now + 3_600_000, "stoppedAt": now - 3_600_000 } })
}

// Sessions a bot runs wait at a usage limit, one with a message waiting and one with none. Whoever
// stops them (Stop All here or from the bot's own computer, the bot's stop_session, Stop on the
// session), they're said to be stopped and stay so once the limit resets.
#[tokio::test]
async fn sessions_stopped_at_a_usage_limit_stay_stopped_past_its_reset() {
    let mut went_on = Vec::new();
    for by in ["Stop All", "Stop All elsewhere", "stop_session", "Stop"] {
        let agent = Agent::new(&[(LEAD, None), ("ses_quiet", Some(LEAD)), ("ses_waits", Some(LEAD)), (LEFT, None)]);
        let queues = json!({ "ses_quiet": at_limit(false), "ses_waits": at_limit(true), LEFT: at_limit(false) });
        let fixture = fixture(agent, queues).await;
        let engine = fixture.engine.bot_engine().unwrap();
        assert_eq!(fixture.states().await["ses_quiet"], "limit");
        match by {
            "Stop All" => fixture.post(&format!("kuvo/bots/{BOT}/stop-all")).await,
            "Stop All elsewhere" => {
                let stopped = fixture.work.stop_line_work(&engine, LEAD, f64::MAX).await;
                if stopped != 2 {
                    went_on.push(format!("{by}: stopped {stopped} of 2"));
                }
            }
            by => for session in ["ses_quiet", "ses_waits"] {
                if by == "Stop" {
                    fixture.post(&format!("kuvo/sessions/{session}/stop")).await;
                } else {
                    let args = json!({ "session": session });
                    let said = fixture.work.stop_session_tool(&engine, LEAD, args.as_object().unwrap()).await;
                    assert!(!said.refused, "{}", said.text);
                }
            },
        }
        let states = fixture.states().await;
        assert!(fixture.agent.sent_to("ses_waits").is_empty(), "{by}: sent before the reset");
        fixture.reset_limit().await;
        for session in ["ses_quiet", "ses_waits"] {
            if states[session] != "stopped" || !fixture.agent.sent_to(session).is_empty() {
                went_on.push(format!("{by}: {session} said to be {}, then sent {:?}", states[session], fixture.agent.sent_to(session)));
            }
        }
        let queue = fixture.queue("ses_waits");
        assert_eq!(queue["paused"], true, "{by}");
        assert_eq!(queue["waiting"][0]["text"], "Next", "{by}");
        fixture.post("kuvo/sessions/ses_waits/queue/resume").await;
        assert_eq!(fixture.agent.sent_to("ses_waits"), ["Next"], "{by}");
    }
    assert!(went_on.is_empty(), "{}", went_on.join("\n"));
}

// Stop on a bot, and Stop All, end the work at hand and not the bot's schedule: its wake-ups and
// watches stay, and it doesn't go on by itself at its own limit's reset either.
#[tokio::test]
async fn a_stopped_bot_keeps_its_wake_ups_and_watches() {
    for by in ["Stop", "Stop All"] {
        let agent = Agent::new(&[(LEAD, None), ("ses_build", Some(LEAD)), (LEFT, None)]);
        agent.running.send_replace(Arc::new(["ses_build".to_owned()].into()));
        let fixture = fixture(agent, json!({ LEAD: at_limit(false), LEFT: at_limit(false) })).await;
        let database = kuvo_store::wakes::Database::of(fixture.home.path());
        let kept = Contents {
            place: Place { id: BOT.into(), ..Place::default() },
            wakes: vec![Wake {
                letters: "Daily1".into(), name: "99999999999-Daily1".into(), due: Some(99_999_999_999), repeat: None,
                note: "Look at the inbox".into(), summary: None, made: 1, sending: None,
            }],
            watches: vec![Watch {
                letters: "Inbox1".into(), every: "1d".into(), check: "ls".into(), note: "Look at the inbox".into(), summary: None,
                next: 99_999_999_999, reading: Default::default(),
            }],
            ..Contents::default()
        };
        database.write(|tables| tables.put_all(&kept)).unwrap();
        if by == "Stop" {
            fixture.post(&format!("kuvo/sessions/{LEAD}/stop")).await;
        } else {
            fixture.post(&format!("kuvo/bots/{BOT}/stop-all")).await;
        }
        fixture.reset_limit().await;
        assert_eq!(database.read(|tables| tables.all(BOT)).unwrap(), Some(kept), "{by}");
        let resumed = fixture.agent.sent_to(LEAD).into_iter().filter(|text| text.contains("reset")).count();
        assert_eq!(resumed, 0, "{by}: the bot went on by itself");
    }
}

fn paused(by_user: bool, texts: &[&str]) -> Value {
    let waiting: Vec<Value> = texts.iter().enumerate().map(|(n, text)| json!({ "id": format!("msg_{n}"), "text": text, "words": text, "delivery": "queue", "at": now_ms_u64() })).collect();
    let mut queue = json!({ "paused": true, "held": [], "waiting": waiting });
    queue["heldBy"] = json!(if by_user { "person" } else { "lead" });
    queue
}

// A bot moves sessions it started to another model: one at rest isn't started, one at work goes on
// there after its step, one waiting at a limit goes on. Each keeps its folder and queue, and shows who
// switched it.
#[tokio::test]
async fn a_bot_switches_the_model_of_a_session_it_started() {
    let agent = Agent::new(&[(LEAD, None), ("ses_rest", Some(LEAD)), ("ses_busy", Some(LEAD)), ("ses_limit", Some(LEAD)), ("ses_held", Some(LEAD))]);
    agent.running.send_replace(Arc::new(["ses_busy".to_owned()].into()));
    let fixture = fixture(agent, json!({ "ses_limit": at_limit(true), "ses_held": paused(false, &["Later"]) })).await;

    let (refused, said) = fixture.tool("switch_model", json!({ "session": "ses_rest", "model": "claude-code/sonnet", "effort": "low" })).await;
    assert!(!refused, "{said}");
    for part in ["from Opus (claude-code/opus, high effort) to Sonnet (claude-code/sonnet, low effort)", "isn't started", "reads the whole conversation again (about 128,000 tokens)"] {
        assert!(said.contains(part), "{part}: {said}");
    }
    let header = fixture.agent.sessions.lock().unwrap()["ses_rest"].clone();
    assert_eq!(header["model"], json!({ "providerID": "claude-code", "id": "sonnet", "variant": "low" }));
    assert_eq!(header["location"]["directory"], "/work");
    assert_eq!(*fixture.agent.switched.lock().unwrap(), [("ses_rest".to_owned(), "Mira switched to Sonnet · Low".to_owned())]);

    // Only its effort, then what it's on already.
    let (refused, said) = fixture.tool("switch_model", json!({ "session": "ses_rest", "effort": "high" })).await;
    assert!(!refused && said.contains("to Sonnet (claude-code/sonnet, high effort)"), "{said}");
    let (refused, said) = fixture.tool("switch_model", json!({ "session": "ses_rest", "model": "claude-code/sonnet" })).await;
    assert!(!refused && said.contains("already on Sonnet"), "{said}");

    // At work, and to another coding agent.
    let (refused, said) = fixture.tool("switch_model", json!({ "session": "ses_busy", "model": "codex-cli/gpt" })).await;
    assert!(!refused && said.contains("goes on with the same work on the new model by itself") && said.contains("Another coding agent takes over"), "{said}");
    assert!(fixture.agent.running.borrow().contains("ses_busy"));

    // What it waits for first is said, and an agent that can't be moved in a turn says so.
    for (waits, model, words) in [
        (SwitchWaits::Subagents(2), "claude-code/opus", "waits for its 2 subagents first"),
        (SwitchWaits::Turn, "claude-code/sonnet", "this turn ends on the old model"),
    ] {
        *fixture.agent.waits.lock().unwrap() = waits;
        let (refused, said) = fixture.tool("switch_model", json!({ "session": "ses_busy", "model": model })).await;
        assert!(!refused && said.contains(words), "{said}");
    }

    // Its queue is paused: it stays so.
    let (refused, said) = fixture.tool("switch_model", json!({ "session": "ses_held", "model": "claude-code/sonnet" })).await;
    assert!(!refused && said.contains("resume_session"), "{said}");
    assert_eq!(fixture.queue("ses_held")["waiting"][0]["text"], "Later");
    assert!(fixture.agent.sent.borrow().is_empty());

    // Another effort leaves it at its limit; another model lets what waits there go.
    let (refused, said) = fixture.tool("switch_model", json!({ "session": "ses_limit", "effort": "low" })).await;
    assert!(!refused && said.contains("still waits"), "{said}");
    assert!(fixture.agent.sent.borrow().is_empty());
    let (refused, said) = fixture.tool("switch_model", json!({ "session": "ses_limit", "model": "claude-code/sonnet" })).await;
    assert!(!refused && said.contains("went on right away"), "{said}");
    assert_eq!(fixture.agent.sent_to("ses_limit"), ["Next"]);
}

#[tokio::test]
async fn a_switch_that_cannot_be_made_says_why_and_changes_nothing() {
    let agent = Agent::new(&[(LEAD, None), ("ses_mine", Some(LEAD)), ("ses_yours", None)]);
    let fixture = fixture(agent, json!({})).await;
    for (args, why) in [
        (json!({ "session": "ses_mine", "model": "claude-code/haiku" }), "There's no haiku"),
        (json!({ "session": "ses_mine", "model": "claude-code/opus", "effort": "huge" }), "efforts are low, high"),
        (json!({ "session": "ses_mine", "model": "claude-code@work/opus" }), "signed out"),
        (json!({ "session": "ses_mine", "model": "nobody/opus" }), "no account"),
        (json!({ "session": "ses_mine" }), "Say which model"),
        (json!({ "session": "ses_yours", "model": "claude-code/sonnet" }), "isn't yours to switch"),
        (json!({ "session": "ses_gone", "model": "claude-code/sonnet" }), "no session ses_gone"),
    ] {
        let (refused, said) = fixture.tool("switch_model", args).await;
        assert!(refused && said.contains(why), "{why}: {said}");
    }
    assert!(fixture.agent.switched.lock().unwrap().is_empty());
    for header in fixture.agent.sessions.lock().unwrap().values() {
        assert_eq!(header["model"]["id"], "opus");
    }
}

// What waits in a session its bot stopped goes on in order once the bot resumes it. What the person
// paused, or a usage limit holds, stays.
#[tokio::test]
async fn a_bot_resumes_a_session_it_stopped() {
    let agent = Agent::new(&[(LEAD, None), ("ses_held", Some(LEAD)), ("ses_user", Some(LEAD)), ("ses_limit", Some(LEAD)), ("ses_open", Some(LEAD)), ("ses_unsaid", Some(LEAD)), ("ses_yours", None)]);
    let queues = json!({
        "ses_held": paused(false, &["First", "Second"]), "ses_user": paused(true, &["Mine"]),
        "ses_limit": at_limit(true), "ses_yours": paused(false, &["Yours"]),
    });
    // (As an older version left it, not saying who paused it.)
    let mut queues = queues;
    queues["ses_unsaid"] = paused(false, &["Unsaid"]);
    queues["ses_unsaid"].as_object_mut().unwrap().remove("heldBy");
    let fixture = fixture(agent, queues).await;
    for (session, refuses, why) in [
        ("ses_user", true, "only they can resume it"), ("ses_limit", true, "usage limit"),
        ("ses_unsaid", true, "only they can resume it"), ("ses_open", false, "isn't paused"), ("ses_yours", true, "isn't yours to resume"),
    ] {
        let (refused, said) = fixture.tool("resume_session", json!({ "session": session })).await;
        assert!(refused == refuses && said.contains(why), "{session}: {said}");
    }
    assert!(fixture.agent.sent.borrow().is_empty());
    assert_eq!(fixture.queue("ses_user")["heldBy"], "person");

    // A message to one that's paused says so, and how it goes on.
    let (_, said) = fixture.tool("send_message", json!({ "to": "ses_held", "text": "Third" })).await;
    assert!(said.contains("paused") && said.contains("resume_session"), "{said}");
    let (refused, said) = fixture.tool("resume_session", json!({ "session": "ses_held" })).await;
    assert!(!refused && said.contains("3 messages"), "{said}");
    let sent = fixture.agent.sent_to("ses_held");
    assert_eq!(sent.first().map(String::as_str), Some("First"), "{sent:?}");
    assert_eq!(fixture.queue("ses_held")["paused"].as_bool().unwrap_or_default(), false);
}

/// list_sessions read each session its bot ever started before it left out all but a few: minutes
/// for one with thousands.
#[tokio::test]
async fn a_list_of_sessions_reads_no_more_for_old_ones() {
    let old = 400;
    let names: Vec<_> = (0..old).map(|n| format!("ses_old{n}")).collect();
    let mut sessions = vec![(LEAD, None), ("ses_now", Some(LEAD))];
    sessions.extend(names.iter().map(|name| (name.as_str(), Some(LEAD))));
    let agent = Agent::new(&sessions);
    agent.sessions.lock().unwrap().get_mut("ses_now").unwrap().insert("time".into(), json!({ "created": 1, "updated": now_ms_u64() }));
    agent.asking.lock().unwrap().insert("ses_old3".into());
    let fixture = fixture(agent, json!({ "ses_old5": at_limit(true) })).await;
    let before = fixture.agent.reads.load(Ordering::SeqCst);
    let (refused, said) = fixture.tool("list_sessions", json!({})).await;
    let reads = fixture.agent.reads.load(Ordering::SeqCst) - before;
    assert!(!refused, "{said}");
    // (An old one that asks, or waits at a limit, still matters.)
    for listed in ["address ses_now)", "address ses_old3)", "asks to", "address ses_old5)"] {
        assert!(said.contains(listed), "{listed}: {said}");
    }
    assert!(said.contains(&format!("{} older sessions are not listed", old - 2)), "{said}");
    // (Those listed are read, and what else runs here reads one now and then.)
    assert!(reads < 40, "{reads} reads of single conversations");
}

#[tokio::test]
async fn a_finished_turn_with_its_render_running_is_still_waiting() {
    let agent = Agent::new(&[(LEAD, None), (LEFT, Some(LEAD))]);
    let now = now_ms_u64();
    agent.sessions.lock().unwrap().get_mut(LEFT).unwrap().insert("time".into(), json!({ "created": 1, "updated": now, "idle": now }));
    let left = |command: &str| json!({ "commands": [{ "id": "cmd", "started": now - 180_000, "command": command }] });
    agent.left.lock().unwrap().insert(LEFT.into(), left("render movie"));
    let fixture = fixture(agent.clone(), json!({})).await;
    assert_eq!(fixture.states().await[LEFT], "waiting");
    let (_, said) = fixture.tool("list_sessions", json!({})).await;
    assert!(said.contains("waiting for a command") && !said.contains("finished"), "{said}");
    let mut preview = left("npm run dev");
    agent.left.lock().unwrap().insert(LEFT.into(), preview.clone());
    assert_eq!(fixture.states().await[LEFT], "waiting");
    preview["commands"][0]["ports"] = json!([5173]);
    agent.left.lock().unwrap().insert(LEFT.into(), preview);
    assert_eq!(fixture.states().await[LEFT], "finished");
    agent.left.lock().unwrap().clear();
    assert_eq!(fixture.states().await[LEFT], "finished");
}
