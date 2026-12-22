//! Stopping the work a bot runs, through the real engine, queue, limit watcher, stop routes and
//! agents' tools in a scratch home, with stand-in coding agents. The clock crosses the limit's
//! reset for real; one more session at a later reset, which nobody stopped, says when it has.

use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use http::{HeaderMap, Method, StatusCode};
use kuvo_engine::{AgentCall, AgentLinePrompt, AgentSessionRead, AgentSessionRow, AgentSessionSource, Engine};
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

const BOT: &str = "bot_mira";
const LEAD: &str = "ses_mira";
/// Waits at a later reset, and nobody stops it.
const LEFT: &str = "ses_left";

struct Agent {
    sessions: Mutex<HashMap<String, Map<String, Value>>>,
    running: watch::Sender<Arc<BTreeSet<String>>>,
    sent: watch::Sender<Vec<(String, String)>>,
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
                "model": { "providerID": "test-provider", "id": "test" },
                "time": { "created": 1, "updated": 1 }, "metadata": { "kuvo": kuvo },
            });
            ((*id).to_owned(), header.as_object().unwrap().clone())
        });
        Arc::new(Self {
            sessions: Mutex::new(sessions.collect()),
            running: watch::channel(Arc::default()).0,
            sent: watch::channel(Vec::new()).0,
        })
    }

    fn sent_to(&self, session: &str) -> Vec<String> {
        self.sent.borrow().iter().filter(|(to, _)| to == session).map(|(_, text)| text.clone()).collect()
    }
}

impl AgentSessionSource for Agent {
    fn inventory(&self) -> AgentSessionRead<'_> {
        let running = self.running.borrow().clone();
        let rows = self.sessions.lock().unwrap().iter().map(|(id, header)| AgentSessionRow { running: running.contains(id), header: header.clone() }).collect();
        Box::pin(async move { Ok(rows) })
    }

    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move { Ok(self.sessions.lock().unwrap().get(id).cloned()) })
    }

    fn line<'a>(&'a self, _: &'a str) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async { Ok(Some(Vec::new())) })
    }

    fn recent<'a>(&'a self, _: &'a str, _: u32) -> AgentCall<'a, Vec<Value>> {
        Box::pin(async { Ok(vec![json!({ "type": "idle", "outcome": "failed", "time": { "created": 1 } })]) })
    }

    fn put_in_line<'a>(&'a self, id: &'a str, prompt: AgentLinePrompt) -> AgentCall<'a, ()> {
        Box::pin(async move {
            self.sent.send_modify(|sent| sent.push((id.to_owned(), prompt.text)));
            Ok(())
        })
    }

    fn has_message<'a>(&'a self, _: &'a str, _: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async { Ok(false) })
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
            let prompt = json!({ "id": id, "text": item["text"], "delivery": "queue", "formatVersion": 1 });
            write(home.path(), &format!("run/waiting/{id}.json"), &prompt.to_string());
        }
    }
    write(home.path(), "run/queues.json", &queues.to_string());
    write(home.path(), &format!("bots/{BOT}/bot.json"), &json!({ "kuvo": 1, "id": BOT, "name": "Mira" }).to_string());
    write(home.path(), &format!("bots/{BOT}/session"), LEAD);
    write(home.path(), &format!("bots/{BOT}/via"), "bridge");
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(agent.clone());
    let mut registry = Registry::new();
    let sessions = engine.register(&mut registry);
    let roster = Roster { here: None, name: "Fixture".into(), main: None, members: Vec::new() };
    let peers = ResidentPeers::start(home.path(), roster, None, None, Arc::new(system_clock)).await.unwrap();
    let setting = Setting { home: home.path().to_owned(), account: home.path().to_owned(), name: "Fixture".into(), is_mac: false };
    let wakes = Wakes::new(home.path(), engine.clone());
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

    /// How list_sessions says the lead's sessions stand.
    async fn states(&self) -> HashMap<String, String> {
        let engine = self.engine.bot_engine().unwrap();
        let rows = self.work.live_rows(&engine, LEAD, 40, |_| true).await.unwrap();
        rows.iter().map(|row| (row["session"].as_str().unwrap().to_owned(), row["state"].as_str().unwrap().to_owned())).collect()
    }

    /// Waits until the later reset has set `LEFT` going: everything due before it has gone by then.
    async fn past_the_reset(&self) {
        let mut sent = self.agent.sent.subscribe();
        let went = sent.wait_for(|sent| sent.iter().any(|(to, _)| to == LEFT));
        tokio::time::timeout(Duration::from_secs(60), went).await.expect("the reset never came").unwrap();
    }
}

fn at_limit(reset: u64, waits: bool) -> Value {
    let waiting = if waits {
        json!([{ "id": "msg_waits", "text": "Next", "words": "Next", "delivery": "queue", "at": now_ms_u64() }])
    } else {
        json!([])
    };
    json!({ "paused": true, "held": [], "waiting": waiting, "formatVersion": 1,
        "limitStop": { "message": "Usage limit reached.", "resetsAt": reset, "stoppedAt": reset - 60_000 } })
}

// Sessions a bot runs wait at a usage limit, one with a message waiting and one with none. Whoever
// stops them (Stop All here or from the bot's own computer, the bot's stop_session, Stop on the
// session), they're said to be stopped and stay so once the limit resets.
#[tokio::test]
async fn sessions_stopped_at_a_usage_limit_stay_stopped_past_its_reset() {
    let mut went_on = Vec::new();
    for by in ["Stop All", "Stop All elsewhere", "stop_session", "Stop"] {
        let agent = Agent::new(&[(LEAD, None), ("ses_quiet", Some(LEAD)), ("ses_waits", Some(LEAD)), (LEFT, None)]);
        let reset = now_ms_u64() + 4_000;
        let queues = json!({ "ses_quiet": at_limit(reset, false), "ses_waits": at_limit(reset, true), LEFT: at_limit(reset + 1_000, false) });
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
        fixture.past_the_reset().await;
        for session in ["ses_quiet", "ses_waits"] {
            if states[session] != "stopped" || !fixture.agent.sent_to(session).is_empty() {
                went_on.push(format!("{by}: {session} said to be {}, then sent {:?}", states[session], fixture.agent.sent_to(session)));
            }
        }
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
        let reset = now_ms_u64() + 4_000;
        let fixture = fixture(agent, json!({ LEAD: at_limit(reset, false), LEFT: at_limit(reset + 1_000, false) })).await;
        let schedule = [format!("bots/{BOT}/wakes/99999999999999-daily"), format!("bots/{BOT}/watches/inbox/command")];
        for file in &schedule {
            write(fixture.home.path(), file, "Look at the inbox");
        }
        if by == "Stop" {
            fixture.post(&format!("kuvo/sessions/{LEAD}/stop")).await;
        } else {
            fixture.post(&format!("kuvo/bots/{BOT}/stop-all")).await;
        }
        fixture.past_the_reset().await;
        for file in &schedule {
            assert_eq!(std::fs::read_to_string(fixture.home.path().join(file)).unwrap_or_default(), "Look at the inbox", "{by} took {file}");
        }
        let resumed = fixture.agent.sent_to(LEAD).into_iter().filter(|text| text.contains("reset")).count();
        assert_eq!(resumed, 0, "{by}: the bot went on by itself");
    }
}
