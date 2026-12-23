//! The one sentence every coding agent is told about the skills the user added in Kuvo: the same
//! for each of the five, only while there's a skill agents here may use. Real: the session store,
//! the resident's runs and Kuvo's own skill folder; a stand-in: the coding agent (each adapter
//! takes `TurnInput::instructions` as its own instructions: tests/bot_memory.rs says where that's
//! covered).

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
        ActiveTurn, EventEnvelope, Outcome, Prompt, SessionContext, Steer, TextKind, Thread,
        TurnEvent, TurnInput, TurnKind, TurnResult, TurnSink,
    },
    session_runs::SessionRuns,
    session_store::{MessageOrder, SessionStore},
};
use serde_json::json;
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

const TOLD: &str = "The user added skills in Kuvo Code for work like this: when one fits the task, use it without being asked, before you call the work done.";

/// What the stand-in agent was given, turn by turn.
#[derive(Default)]
struct Script {
    prompts: Vec<String>,
    instructions: Vec<String>,
    bot: Vec<bool>,
    remember: Option<(PathBuf, String)>,
    summarise: bool,
}

type Shared = Arc<Mutex<Script>>;

struct Stand(Shared);

impl Factory for Stand {
    fn create(&self, _: &Account, _: Option<PathBuf>) -> std::io::Result<Arc<dyn Agent>> {
        Ok(Arc::new(StandAgent(self.0.clone())))
    }
}

struct StandAgent(Shared);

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
    fn probe_account(
        &self,
    ) -> futures_util::future::BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
        Box::pin(async { Err(CheckFailure::TimedOut) })
    }

    fn models(&self, _: bool) -> AdapterCall<'_, Models> {
        Box::pin(async { Ok(Models::default()) })
    }

    fn open_thread(&self, _: SessionContext) -> AdapterCall<'_, Arc<dyn Thread>> {
        let thread: Arc<dyn Thread> = Arc::new(StandThread(self.0.clone()));
        Box::pin(async move { Ok(thread) })
    }

    fn shutdown(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

struct StandThread(Shared);

impl Thread for StandThread {
    fn start(
        &self,
        input: TurnInput,
        sink: Arc<dyn TurnSink>,
    ) -> AdapterCall<'_, Arc<dyn ActiveTurn>> {
        let script = self.0.clone();
        Box::pin(async move {
            let text = match &input.kind {
                TurnKind::Prompt(prompt) => prompt.text.clone(),
                _ => String::new(),
            };
            let (remember, summarise) = {
                let mut script = script.lock().unwrap();
                script.prompts.push(text);
                script.instructions.push(input.instructions.clone());
                script.bot.push(input.bot);
                (script.remember.take(), std::mem::take(&mut script.summarise))
            };
            tokio::spawn(run(sink, remember, summarise));
            let turn: Arc<dyn ActiveTurn> = Arc::new(StandTurn);
            Ok(turn)
        })
    }
}

async fn run(sink: Arc<dyn TurnSink>, remember: Option<(PathBuf, String)>, summarise: bool) {
    let say = |event| EventEnvelope {
        position: None,
        delivery: kuvo_agents::session::Delivery::Live,
        event,
    };
    let _ = sink.event(say(TurnEvent::StepStarted { model: None })).await;
    if let Some((file, line)) = remember {
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, format!("{text}{line}\n")).unwrap();
    }
    let _ = sink
        .event(say(TurnEvent::TextDelta {
            kind: TextKind::Text,
            block: None,
            delta: "done".into(),
        }))
        .await;
    let _ = sink
        .event(say(TurnEvent::StepEnded {
            usage: None,
            finish: None,
            error: None,
        }))
        .await;
    if summarise {
        let _ = sink.event(say(TurnEvent::CompactionStarted)).await;
        let _ = sink
            .event(say(TurnEvent::CompactionEnded { succeeded: true }))
            .await;
    }
    let _ = sink
        .event(say(TurnEvent::Finished(TurnResult {
            outcome: Outcome::Succeeded,
            took_prompt: true,
            missed: Vec::new(),
        })))
        .await;
}

struct StandTurn;

impl ActiveTurn for StandTurn {
    fn steer(&self, _: Prompt) -> AdapterCall<'_, Steer> {
        Box::pin(async { Ok(Steer::Declined) })
    }

    fn interrupt(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

struct Case {
    _scratch: tempfile::TempDir,
    root: PathBuf,
    store: SessionStore,
    script: Shared,
    runs: SessionRuns,
    sent: HashMap<String, usize>,
}

impl Case {
    async fn new() -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::write(
            root.join("bin/bot-words.json"),
            include_str!("../../../resources/shared/bot-words.json"),
        )
        .unwrap();
        std::fs::write(root.join("machine-id"), "mac-one\n").unwrap();
        let store = SessionStore::new(root.join("agents/sessions"));
        let script = Shared::default();
        let home = kuvo_store::home::Home::new(root.clone()).unwrap();
        let factories: HashMap<AgentKind, Arc<dyn Factory>> = AgentKind::ALL
            .into_iter()
            .map(|kind| (kind, Arc::new(Stand(script.clone())) as Arc<dyn Factory>))
            .collect();
        let (agents, _) = ResidentAgents::start(Runtime::for_home(&home), factories)
            .await
            .unwrap();
        let runs = SessionRuns::start(agents, store.clone(), root.clone(), ConfigLocation::Machine);
        Self { _scratch: scratch, root, store, script, runs, sent: HashMap::new() }
    }

    fn create(&self, id: &str, provider: &str) -> String {
        let folder = self.root.join("agents/sessions").join(id);
        std::fs::create_dir_all(&folder).unwrap();
        let header = json!({
            "id": id, "projectID": "stand", "agent": "build",
            "location": {"directory": self.root},
            "model": {"providerID": provider, "id": "one"},
            "time": {"created": 1, "updated": 1},
        });
        std::fs::write(folder.join("session.json"), header.to_string()).unwrap();
        id.to_owned()
    }

    async fn send(&mut self, id: &str, text: &str) -> String {
        let total: usize = self.sent.values().sum();
        let sent = {
            let count = self.sent.entry(id.to_owned()).or_default();
            *count += 1;
            *count
        };
        let message = format!("msg_test{:08}", total + 1);
        let turns = self.script.lock().unwrap().prompts.len();
        self.runs
            .prompt(id.into(), Input::new(message, text.into(), Vec::new(), Delivery::Steer), None)
            .await
            .unwrap();
        let mut tries = 0;
        loop {
            let started = self.script.lock().unwrap().prompts.len() > turns;
            if started && self.idles(id).await >= sent && !self.runs.running().contains(id) {
                return self.script.lock().unwrap().instructions.last().unwrap().clone();
            }
            tries += 1;
            assert!(tries < 500, "{id}'s turn didn't end");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn idles(&self, id: &str) -> usize {
        let page = self.store.message_page(id, None, 500, MessageOrder::OldestFirst).await.unwrap();
        page.map(|page| page.messages)
            .unwrap_or_default()
            .iter()
            .filter(|row| row["type"] == "idle")
            .count()
    }

    /// A skill added in Marketplace, as this computer keeps it.
    fn add_skill(&self, name: &str) {
        let folder = kuvo_store::skills::store(&self.root).join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Words for errors\n---\n\nWrite them plainly.\n"),
        )
        .unwrap();
    }
}

#[tokio::test]
async fn every_agent_is_told_to_use_the_skills_the_user_added_only_while_there_are_any() {
    let mut case = Case::new().await;
    let ids: Vec<(AgentKind, String)> = AgentKind::ALL
        .into_iter()
        .enumerate()
        .map(|(index, kind)| (kind, case.create(&format!("ses_skills{index}"), kind.provider())))
        .collect();
    for (kind, id) in &ids {
        let told = case.send(id, "fix the bug").await;
        assert!(!told.contains(TOLD), "{}: no skills, nothing said: {told}", kind.name());
    }

    case.add_skill("ux-copy");
    for (kind, id) in &ids {
        let told = case.send(id, "words for this error").await;
        assert_eq!(told.matches(TOLD).count(), 1, "{}: {told}", kind.name());
    }

    // Removed in Marketplace, it's no skill for them: nothing is said.
    let removed = case.root.join("box/marketplace/removed-skills.json");
    std::fs::create_dir_all(removed.parent().unwrap()).unwrap();
    std::fs::write(&removed, r#"["ux-copy"]"#).unwrap();
    for (kind, id) in &ids {
        let told = case.send(id, "and this one").await;
        assert!(!told.contains(TOLD), "{}: {told}", kind.name());
    }
}
