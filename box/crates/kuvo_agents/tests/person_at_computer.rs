//! What an agent is told of whether the person is at a computer: a line on what comes to it without
//! them, the same for each of the six, at the start of a turn and while one runs, never on their own
//! words and never in the chat. Real: the session store and the resident's runs; a stand-in: the
//! coding agent (each adapter hands on `Prompt::text` as it is).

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
    session::{ActiveTurn, EventEnvelope, Outcome, Prompt, SessionContext, Steer, Thread, TurnEvent, TurnInput, TurnKind, TurnResult, TurnSink},
    session_runs::SessionRuns,
    session_store::{MessageOrder, SessionStore},
};
use kuvo_store::at_computer::Presence;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::watch;

/// What it was handed, and what ends the turn that waits.
#[derive(Default)]
struct Script {
    handed: Vec<String>,
    waits: Option<Arc<tokio::sync::Notify>>,
}

#[derive(Clone, Default)]
struct Stand(Arc<Mutex<Script>>);

impl Factory for Stand {
    fn create(&self, _: &Account, _: Option<PathBuf>) -> std::io::Result<Arc<dyn Agent>> {
        Ok(Arc::new(self.clone()))
    }
}

impl Adoption for Stand {
    fn accepts(&self, _: &Record, _: &BTreeMap<String, TurnNote>) -> bool {
        false
    }
    fn attach<'a>(&'a self, _: &'a Account, _: Record, _: BTreeMap<String, TurnNote>, _: Controller) -> AdapterCall<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

impl Agent for Stand {
    fn probe_account(&self) -> futures_util::future::BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
        Box::pin(async { Err(CheckFailure::TimedOut) })
    }
    fn models(&self, _: bool) -> AdapterCall<'_, Models> {
        Box::pin(async { Ok(Models::default()) })
    }
    fn open_thread(&self, _: SessionContext) -> AdapterCall<'_, Arc<dyn Thread>> {
        let thread: Arc<dyn Thread> = Arc::new(self.clone());
        Box::pin(async move { Ok(thread) })
    }
    fn shutdown(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

impl Thread for Stand {
    fn start(&self, input: TurnInput, sink: Arc<dyn TurnSink>) -> AdapterCall<'_, Arc<dyn ActiveTurn>> {
        let turn = self.clone();
        Box::pin(async move {
            let TurnKind::Prompt(prompt) = &input.kind else { panic!("only prompts are sent here") };
            let waits = {
                let mut script = turn.0.lock().unwrap();
                script.handed.push(prompt.text.clone());
                script.waits.clone()
            };
            tokio::spawn(async move {
                let say = |event| EventEnvelope { position: None, delivery: kuvo_agents::session::Delivery::Live, event };
                let _ = sink.event(say(TurnEvent::StepStarted { model: None })).await;
                if let Some(waits) = waits {
                    waits.notified().await;
                }
                let _ = sink.event(say(TurnEvent::StepEnded { usage: None, finish: None, error: None })).await;
                let _ = sink.event(say(TurnEvent::Finished(TurnResult { outcome: Outcome::Succeeded, took_prompt: true, missed: Vec::new() }))).await;
            });
            Ok(Arc::new(turn) as Arc<dyn ActiveTurn>)
        })
    }
}

impl ActiveTurn for Stand {
    fn steer(&self, prompt: Prompt) -> AdapterCall<'_, Steer> {
        self.0.lock().unwrap().handed.push(prompt.text);
        Box::pin(async { Ok(Steer::Accepted) })
    }
    fn interrupt(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

async fn until(what: &str, mut check: impl AsyncFnMut() -> bool) {
    for _ in 0..1_000 {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never: {what}");
}

fn wake_up(id: &str, occurrence: &str) -> Input {
    let mut input = Input::new(id.into(), "[Wake-up] Check the deploy".into(), Vec::new(), Delivery::Steer);
    input.metadata = json!({"kuvo": {"wake": {"occurrence": occurrence, "summary": "Check the deploy"}}}).as_object().cloned();
    input
}

#[tokio::test]
async fn each_agent_is_told_on_what_comes_without_the_person_and_the_chat_never_shows_it() {
    let scratch = tempfile::tempdir().unwrap();
    let root = scratch.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("bin")).unwrap();
    std::fs::write(root.join("bin/bot-words.json"), include_str!("../../../resources/shared/bot-words.json")).unwrap();
    std::fs::write(root.join("machine-id"), "mac-one\n").unwrap();
    let store = SessionStore::new(root.join("agents/sessions"));
    let stand = Stand::default();
    let home = kuvo_store::home::Home::new(root.clone()).unwrap();
    let factories: HashMap<AgentKind, Arc<dyn Factory>> = AgentKind::ALL.into_iter().map(|kind| (kind, Arc::new(stand.clone()) as Arc<dyn Factory>)).collect();
    let (agents, _) = ResidentAgents::start(Runtime::for_home(&home), factories).await.unwrap();
    let runs = SessionRuns::start(agents, store.clone(), root.clone(), ConfigLocation::Machine);
    let (person, known) = watch::channel(Presence::Unknown);
    runs.use_person(known);

    let since = kuvo_store::now_ms() - 2 * 24 * 3_600_000;
    let away = Presence::Away { since, offset: 3 * 3_600 };
    let mut told_alike: Option<Vec<String>> = None;
    for (index, kind) in AgentKind::ALL.into_iter().enumerate() {
        let id = format!("ses_kind{index}");
        let folder = root.join("agents/sessions").join(&id);
        std::fs::create_dir_all(&folder).unwrap();
        let header = json!({"id": id, "projectID": "stand", "agent": "build", "location": {"directory": root}, "model": {"providerID": kind.provider(), "id": "one"}, "time": {"created": 1, "updated": 1}});
        std::fs::write(folder.join("session.json"), header.to_string()).unwrap();
        let name = |n: usize| format!("msg_kind{index}{n:04}");
        let from = stand.0.lock().unwrap().handed.len();
        let handed = || stand.0.lock().unwrap().handed[from..].to_vec();
        let send = async |input: Input, count: usize, ends: bool| {
            runs.prompt(id.clone(), input, None).await.unwrap();
            until("it's handed over", async || handed().len() == count && (!ends || !runs.running().contains(&id))).await;
        };
        let says = |presence: Presence| person.send_replace(presence);

        says(away);
        send(wake_up(&name(1), "1800000000-Abc"), 1, true).await;
        says(Presence::Here);
        send(wake_up(&name(2), "1800000000-Abd-back"), 2, true).await;
        says(Presence::Unknown);
        // While a turn of the person's own runs, a wake-up joins it.
        let ends = Arc::new(tokio::sync::Notify::new());
        stand.0.lock().unwrap().waits = Some(ends.clone());
        let mut theirs = Input::new(name(3), "Ship it".into(), Vec::new(), Delivery::Steer);
        theirs.metadata = json!({"kuvo": {"person": true}}).as_object().cloned();
        send(theirs, 3, false).await;
        until("its turn runs", async || runs.running().contains(&id)).await;
        send(wake_up(&name(4), "1800000000-Abe"), 4, false).await;
        stand.0.lock().unwrap().waits = None;
        ends.notify_one();
        until("the turn ends", async || !runs.running().contains(&id)).await;
        // (One handed to a turn that ends as it's taken stands in the line until it's in the chat.)
        until("nothing is in line", async || store.line(&id).await.unwrap().is_none_or(|line| line.is_empty())).await;

        let handed = handed();
        let wake = "[Wake-up] Check the deploy";
        assert_eq!(handed[0], format!("{wake}\n\n{}", away.line(kuvo_store::now_ms())), "{}", kind.name());
        assert_eq!(handed[1], format!("{wake}\n\n{}", Presence::Here.back_line(0)), "{}", kind.name());
        assert_eq!(handed[2], "Ship it", "{}: nothing is added to the person's own words", kind.name());
        assert_eq!(handed[3], format!("{wake}\n\n{}", Presence::Unknown.line(0)), "{}", kind.name());
        assert_eq!(told_alike.get_or_insert_with(|| handed.clone()), &handed, "{}: told as the others are", kind.name());

        let page = store.message_page(&id, None, 100, MessageOrder::OldestFirst).await.unwrap().unwrap();
        let shown: Vec<&str> = page.messages.iter().filter(|row| row["type"] == "user").filter_map(|row| row["text"].as_str()).collect();
        assert_eq!(shown, [wake, wake, "Ship it", wake], "{}", kind.name());
        assert!(!Value::from(page.messages.clone()).to_string().contains("the user is"), "{}: it stays out of the chat", kind.name());
    }
}
