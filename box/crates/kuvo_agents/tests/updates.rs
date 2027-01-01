//! Through a resident update: the turns an earlier resident's agents went on
//! with, taken up by the next with what they were asking and what you
//! approved; the rest closed, and what waited behind them kept. Real
//! sessions, store and asks; a scripted agent.

#[path = "inbox/queue.rs"]
mod queue;

use kuvo_agents::{
    account_check::{AccountStatus, CheckFailure},
    accounts::{Account, AgentKind, Provider},
    catalog::Models,
    hold::{Controller, Record, TurnNote},
    inbox::{Delivery, InboxEvent, Input},
    live_asks::AskKey,
    permissions::{Allowance, ConfigLocation},
    resident::ResidentAgents,
    roster::{Agent, Factory},
    runtime::{AdapterCall, AdoptedTurn, Adoption, Runtime},
    session::{
        ActiveTurn, Decision, EventEnvelope, Outcome, PermissionAsk, SessionContext, TextKind,
        Thread, TurnEvent, TurnInput, TurnKind, TurnResult, TurnSink,
    },
    session_runs::{HandedTurn, Handover, SessionRuns, Update},
    session_store::{MessageOrder, SessionStore},
};
use kuvo_store::folders::{Folders, Keeper};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};

const TURN: &str = "msg_heldresume00000001";

#[derive(Clone, Copy, PartialEq)]
enum Recover {
    /// Its agent can't take the turn up.
    Fails,
    /// The agent's lines come again, saying something new.
    Replays,
    /// The agent asks again what it asked before, then asks something you
    /// approved for the rest of the turn.
    Asks,
}

struct Script {
    recover: Recover,
    let_go: Vec<String>,
    prompts: Vec<String>,
    prepared: bool,
    /// The IDs of the messages its own conversation has.
    has: Vec<String>,
    /// Whether its agent can say which messages it has.
    says: bool,
    /// How long it takes to, and how often it was asked.
    slow: Duration,
    asked: usize,
    catalog_ready: bool,
    include_opencode: bool,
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

    fn let_go<'a>(&'a self, turn: &'a TurnNote) -> AdapterCall<'a, ()> {
        self.0.lock().unwrap().let_go.push(turn.session.clone());
        Box::pin(async { Ok(()) })
    }
}

impl Agent for StandAgent {
    fn probe_account(
        &self,
    ) -> futures_util::future::BoxFuture<'_, Result<AccountStatus, CheckFailure>> {
        let ready = self.0.lock().unwrap().catalog_ready;
        Box::pin(async move {
            if !ready {
                return Err(CheckFailure::TimedOut);
            }
            Ok(AccountStatus {
                installed: true,
                signed_in: true,
                label: None,
                identity: None,
                sign_in_ends_at: None,
                label_describes_method: false,
                message: None,
                ended: false,
                unchecked: false,
            })
        })
    }

    fn models(&self, _: bool) -> AdapterCall<'_, Models> {
        let ready = self.0.lock().unwrap().catalog_ready;
        Box::pin(async move {
            Ok(if ready {
                Models {
                    complete: true,
                    generation: None,
                    models: vec![kuvo_agents::catalog::Model {
                        id: "default-model".into(),
                        name: "Default Model".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                }
            } else {
                Models::default()
            })
        })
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
struct Quiet;

impl ActiveTurn for Quiet {
    fn interrupt(&self) -> AdapterCall<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

impl Thread for StandThread {
    fn has_message<'a>(&'a self, id: &'a str) -> AdapterCall<'a, Option<bool>> {
        let mut script = self.0.lock().unwrap();
        script.asked += 1;
        let (has, slow) = (script.says.then(|| script.has.iter().any(|each| each == id)), script.slow);
        Box::pin(async move {
            tokio::time::sleep(slow).await;
            Ok(has)
        })
    }

    fn start(
        &self,
        input: TurnInput,
        sink: Arc<dyn TurnSink>,
    ) -> AdapterCall<'_, Arc<dyn ActiveTurn>> {
        let script = self.0.clone();
        Box::pin(async move {
            let recover = match &input.kind {
                TurnKind::Recover { .. } => script.lock().unwrap().recover,
                TurnKind::Prompt(prompt) => {
                    sink.handover(&prompt.id, false).await?;
                    if prompt.text == "stop before sending" {
                        script.lock().unwrap().prepared = true;
                        input.start_cancel.cancelled().await;
                    }
                    sink.sending().await?;
                    script.lock().unwrap().prompts.push(prompt.text.clone());
                    // ("exits" ends its process once it's asked, and says nothing the next time.)
                    if prompt.text == "exits" {
                        tokio::spawn(async move {
                            let _ = sink.event(EventEnvelope {
                                position: None,
                                delivery: kuvo_agents::session::Delivery::Live,
                                event: TurnEvent::Finished(TurnResult {
                                    outcome: Outcome::AgentExited(None),
                                    took_prompt: false,
                                    missed: Vec::new(),
                                }),
                            }).await;
                        });
                        return Ok(Arc::new(Quiet) as Arc<dyn ActiveTurn>);
                    }
                    if prompt.text.contains("exits") {
                        script.lock().unwrap().has.push(prompt.id.clone());
                    }
                    // ("silent, then fails" says nothing the first time.)
                    let then_fails = prompt.text == "silent, then fails" && script.lock().unwrap().prompts.len() > 1;
                    // ("silent" says nothing at all, until the resident goes.)
                    if prompt.text.contains("exits") || prompt.text.starts_with("silent") && !then_fails {
                        tokio::spawn(async move {
                            let _asked = sink;
                            std::future::pending::<()>().await;
                        });
                        return Ok(Arc::new(Quiet) as Arc<dyn ActiveTurn>);
                    }
                    // ("fails" ends without its agent having taken it.)
                    if prompt.text == "fails" || then_fails {
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(if then_fails { 1_000 } else { 0 })).await;
                            let _ = sink.event(EventEnvelope {
                                position: None,
                                delivery: kuvo_agents::session::Delivery::Live,
                                event: TurnEvent::Finished(TurnResult {
                                    outcome: Outcome::Failed(kuvo_agents::session::TurnError {
                                        kind: "agent".into(), message: "Signed out.".into(), status: None, limit: None,
                                    }),
                                    took_prompt: false,
                                    missed: Vec::new(),
                                }),
                            }).await;
                        });
                        return Ok(Arc::new(Quiet) as Arc<dyn ActiveTurn>);
                    }
                    // ("wait" works until the resident goes.)
                    if prompt.text == "wait" {
                        sink.event(EventEnvelope {
                            position: None,
                            delivery: kuvo_agents::session::Delivery::Live,
                            event: TurnEvent::PromptStarted,
                        }).await?;
                        tokio::spawn(async move {
                            let _working = sink;
                            std::future::pending::<()>().await;
                        });
                    } else {
                        tokio::spawn(say_and_end(sink, vec!["done".into()]));
                    }
                    return Ok(Arc::new(Quiet) as Arc<dyn ActiveTurn>);
                }
                _ => return Err(std::io::ErrorKind::Unsupported.into()),
            };
            match recover {
                Recover::Fails => Err(std::io::Error::other(
                    "Claude Code isn't installed any more.",
                )),
                Recover::Replays => {
                    tokio::spawn(say_and_end(sink, vec!["After the crash.".into()]));
                    Ok(Arc::new(Quiet) as Arc<dyn ActiveTurn>)
                }
                Recover::Asks => {
                    tokio::spawn(async move {
                        let first = sink.permission(edit("900", "a.txt")).await;
                        let second = sink.permission(edit("901", "b.txt")).await;
                        say_and_end(sink, vec![format!("{first:?} {second:?}")]).await;
                    });
                    Ok(Arc::new(Quiet) as Arc<dyn ActiveTurn>)
                }
            }
        })
    }
}

fn edit(id: &str, file: &str) -> PermissionAsk {
    PermissionAsk {
        id: id.into(),
        tool_call_id: None,
        action: "edit".into(),
        resources: vec![file.into()],
        save: Vec::new(),
        message: None,
        metadata: Default::default(),
        already_weighed: false,
        unclassified: false,
    }
}

async fn say_and_end(sink: Arc<dyn TurnSink>, words: Vec<String>) {
    let say = |event| EventEnvelope {
        position: None,
        delivery: kuvo_agents::session::Delivery::Live,
        event,
    };
    let _ = sink
        .event(say(TurnEvent::StepStarted { model: None }))
        .await;
    for delta in words {
        let _ = sink
            .event(say(TurnEvent::TextDelta {
                kind: TextKind::Text,
                block: None,
                delta,
            }))
            .await;
    }
    let _ = sink
        .event(say(TurnEvent::StepEnded {
            usage: None,
            finish: None,
            error: None,
        }))
        .await;
    let _ = sink
        .event(say(TurnEvent::Finished(TurnResult {
            outcome: Outcome::Succeeded,
            took_prompt: true,
            missed: Vec::new(),
        })))
        .await;
}

struct Case {
    _scratch: tempfile::TempDir,
    root: PathBuf,
    store: SessionStore,
    script: Shared,
}

impl Case {
    /// A conversation whose turn an earlier resident left under way: it said
    /// something, ran a tool, and was cut off.
    async fn left_under_way(recover: Recover) -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().to_owned();
        let store = SessionStore::new(root.join("agents/sessions"));
        let case = Self {
            _scratch: scratch,
            root,
            store,
            script: Arc::new(Mutex::new(Script {
                recover,
                let_go: Vec::new(),
                prompts: Vec::new(),
                has: Vec::new(),
                says: true,
                slow: Duration::ZERO,
                asked: 0,
                prepared: false,
                catalog_ready: false,
                include_opencode: false,
            })),
        };
        let folder = case.root.join("agents/sessions/ses_held");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("session.json"),
            json!({
                "id": "ses_held", "projectID": "stand", "agent": "build",
                "location": {"directory": case.root},
                "model": {"providerID": "codex-cli", "id": "one"},
                "time": {"created": 1, "updated": 1},
                "permissions": [{"action": "edit", "resource": "*", "effect": "ask"}],
            })
            .to_string(),
        )
        .unwrap();
        let step = format!("msg_{TURN}_1");
        assert!(
            case.store
                .write_messages(
                    "ses_held",
                    vec![
                        json!({"type":"user","id":TURN,"text":"build it","time":{"created":10}}),
                        json!({"type":"assistant","id":step,"agent":"build",
                            "model":{"providerID":"codex-cli","id":"one"},"time":{"created":11},
                            "content":[
                                {"type":"text","text":"Before the crash.","time":{"created":11,"streamed":12}},
                                {"type":"tool","id":"call_1","name":"shell",
                                    "state":{"status":"running","input":{"command":"make"}},
                                    "time":{"created":12,"ran":12}},
                            ]}),
                    ],
                )
                .await
                .unwrap()
        );
        case
    }

    fn adopted(&self) -> AdoptedTurn {
        AdoptedTurn {
            provider: Provider::parse("codex-cli").unwrap(),
            note: TurnNote {
                session: "ses_held".into(),
                from: 0,
                replay_gap: false,
                turn: Some(TURN.into()),
                request: None,
                earlier: Vec::new(),
                sent_at: None,
                state: None,
            },
        }
    }

    /// The next resident, taking up `adopted` with `handover`.
    async fn next(&self, adopted: Vec<AdoptedTurn>, handover: Option<Handover>) -> SessionRuns {
        let home = kuvo_store::home::Home::new(self.root.clone()).unwrap();
        let mut factories = HashMap::from([(
            AgentKind::Codex,
            Arc::new(Stand(self.script.clone())) as Arc<dyn Factory>,
        )]);
        if self.script.lock().unwrap().include_opencode {
            factories.insert(AgentKind::OpenCode, Arc::new(Stand(self.script.clone())));
        }
        let (agents, _) = ResidentAgents::start(Runtime::for_home(&home), factories)
            .await
            .unwrap();
        SessionRuns::start_after(
            agents,
            self.store.clone(),
            self.root.clone(),
            ConfigLocation::Machine,
            Update { adopted, handover },
        )
    }

    async fn rows(&self) -> Vec<Value> {
        self.store
            .message_page("ses_held", None, 500, MessageOrder::OldestFirst)
            .await
            .unwrap()
            .unwrap()
            .messages
    }

    /// The conversation once its last turn has ended.
    async fn ended(&self) -> Vec<Value> {
        for _ in 0..500 {
            let rows = self.rows().await;
            if rows.last().is_some_and(|row| row["type"] == "idle") {
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the turn didn't end: {:#?}", self.rows().await);
    }
}

fn texts(rows: &[Value]) -> Vec<String> {
    rows.iter()
        .filter(|row| row["type"] == "assistant")
        .flat_map(|row| row["content"].as_array().cloned().unwrap_or_default())
        .filter(|part| part["type"] == "text")
        .map(|part| part["text"].as_str().unwrap().to_owned())
        .collect()
}

fn outcomes(rows: &[Value]) -> Vec<Value> {
    rows.iter()
        .filter(|row| row["type"] == "idle")
        .map(|row| row["outcome"].clone())
        .collect()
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

// "a take-up that fails keeps what was shown of the
// turn, its tool closed, and stops the agent"
#[tokio::test]
async fn a_take_up_that_fails_keeps_what_was_shown_closes_its_tool_and_lets_the_agent_go() {
    let case = Case::left_under_way(Recover::Fails).await;
    let _runs = case.next(vec![case.adopted()], None).await;
    let rows = case.ended().await;
    assert_eq!(texts(&rows), ["Before the crash."]);
    let tool = &rows[1]["content"][1];
    assert_eq!(tool["state"]["status"], "error");
    assert_eq!(tool["state"]["error"]["message"], "Stopped.");
    assert!(rows[1]["time"]["completed"].is_u64());
    assert_eq!(rows.last().unwrap()["outcome"], "failed");
    assert_eq!(
        rows.last().unwrap()["error"]["message"],
        "Claude Code isn't installed any more."
    );
    // (The header follows the end's row.)
    let mut outcome = None;
    for _ in 0..500 {
        let header = case.store.read("ses_held").await.unwrap().unwrap();
        outcome = header.outcome().map(str::to_owned);
        if outcome.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(outcome.as_deref(), Some("failed"));
    until("the agent let go", || {
        case.script.lock().unwrap().let_go == ["ses_held"]
    })
    .await;
}

// "a take-up that goes through makes the turn again
// from the agent's lines, once"
#[tokio::test]
async fn a_take_up_that_goes_through_makes_the_turn_again_from_the_agents_lines_once() {
    let case = Case::left_under_way(Recover::Replays).await;
    let _runs = case.next(vec![case.adopted()], None).await;
    let rows = case.ended().await;
    assert_eq!(texts(&rows), ["After the crash."]);
    assert_eq!(outcomes(&rows), [json!("succeeded")]);
    assert_eq!(rows.len(), 3, "{rows:#?}");
    assert_eq!(rows[0]["time"]["created"], 10);
    assert_eq!(
        rows[1]["time"]["created"], 11,
        "the replayed reply retains its original creation time"
    );
    assert!(case.script.lock().unwrap().let_go.is_empty());
}

// "a checkpoint without its holder cannot block
// approvals for the session"
#[tokio::test]
async fn a_handover_without_its_held_agent_cannot_hold_up_the_conversations_approvals() {
    let case = Case::left_under_way(Recover::Asks).await;
    let handover = Handover {
        sessions: BTreeMap::from([(
            "ses_held".into(),
            HandedTurn {
                turn: TURN.into(),
                asks: vec!["missing".into()],
                always: Vec::new(),
                replay_from: 0,
                legacy_checkpoint: false,
            },
        )]),
        ..Default::default()
    };
    let runs = case.next(Vec::new(), Some(handover)).await;
    tokio::time::timeout(Duration::from_millis(200), runs.asks_restored("ses_held"))
        .await
        .expect("approvals ready at once");
    assert!(runs.asks().pending().borrow().is_empty());
    // (Its turn, no agent going on with it, is closed as a restart's.)
    let rows = case.ended().await;
    assert_eq!(rows.last().unwrap()["outcome"], "interrupted");
    assert_eq!(rows.last().unwrap()["reason"], "restart");
    assert_eq!(rows[1]["content"][1]["state"]["status"], "error");
}

#[tokio::test]
async fn a_turn_taken_up_shows_its_ask_again_once_and_keeps_what_you_approved() {
    let case = Case::left_under_way(Recover::Asks).await;
    let key = AskKey {
        session: "ses_held".into(),
        turn: TURN.into(),
        id: "900".into(),
    };
    // The previous resident saw the ask at this fixed time.
    std::fs::write(
        case.root.join("agents/sessions/ses_held/ask-times.json"),
        json!({ (key.client_id(false)): 12 }).to_string(),
    )
    .unwrap();
    let handover = Handover {
        sessions: BTreeMap::from([(
            "ses_held".into(),
            HandedTurn {
                turn: TURN.into(),
                asks: vec!["900".into()],
                always: vec![Allowance {
                    action: "edit".into(),
                    patterns: vec!["b.txt".into()],
                }],
                replay_from: 0,
                legacy_checkpoint: false,
            },
        )]),
        ..Default::default()
    };
    let runs = case.next(vec![case.adopted()], Some(handover)).await;
    // A client's read waits for the ask to come again, and finds it once,
    // under the ID it had before the update.
    tokio::time::timeout(Duration::from_secs(5), runs.asks_restored("ses_held"))
        .await
        .expect("the ask came again");
    assert_eq!(
        runs.asks().pending().borrow()[&key].at, 12,
        "the replayed ask still shows when it first arrived"
    );
    let shown = runs
        .asks()
        .pending()
        .borrow()
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(shown, std::slice::from_ref(&key));
    // An answer for an ask that isn't waiting is refused.
    let stale = AskKey {
        id: "899".into(),
        ..key.clone()
    };
    let refused = runs
        .reply_permission(stale, Decision::Once, || false)
        .await
        .unwrap_err();
    assert_eq!(refused.kind(), std::io::ErrorKind::NotFound);
    runs.reply_permission(key.clone(), Decision::Once, || false)
        .await
        .unwrap();
    // The second ask is covered by what you approved before the update.
    let rows = case.ended().await;
    assert_eq!(texts(&rows), ["Ok(Once) Ok(Once)"]);
    assert_eq!(outcomes(&rows), [json!("succeeded")]);
    let again = runs
        .reply_permission(key, Decision::Once, || false)
        .await
        .unwrap_err();
    assert_eq!(again.kind(), std::io::ErrorKind::NotFound);
}

// "the bridge stopping keeps what waits for the next,
// which sends it once, in order"
#[tokio::test]
async fn what_waits_behind_a_turn_that_wont_go_on_goes_once_in_order_after_the_update() {
    let case = Case::left_under_way(Recover::Replays).await;
    let runs = case.next(Vec::new(), None).await;
    // (This resident closed the turn it found unfinished.)
    case.ended().await;
    let script = case.script.clone();
    let send = |id: &str, text: &str, delivery| {
        let runs = runs.clone();
        let input = Input::new(id.into(), text.into(), Vec::new(), delivery);
        async move { runs.prompt("ses_held".into(), input, None).await.unwrap() }
    };
    // A turn under way, whose agent won't go on with it, and one behind it.
    send("msg_held00000002", "wait", Delivery::Steer).await;
    until("the turn under way", || {
        script.lock().unwrap().prompts.len() == 1
    })
    .await;
    send("msg_held00000003", "second", Delivery::Queue).await;
    let handover = runs.hand_over(Default::default()).await.unwrap();
    assert!(handover.sessions.is_empty());
    // One sent as the resident makes way is kept too, not started.
    send("msg_held00000004", "third", Delivery::Queue).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(script.lock().unwrap().prompts, ["wait"]);
    let line = case.store.line("ses_held").await.unwrap().unwrap();
    assert_eq!(line.len(), 2);
    assert!(
        line.iter()
            .all(|input| input.held && input.delivery == Delivery::Steer)
    );
    drop(runs);
    // The next resident closes the turn and sends them, once each, in order.
    let runs = case.next(Vec::new(), None).await;
    until("both went", || script.lock().unwrap().prompts.len() == 3).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(script.lock().unwrap().prompts, ["wait", "second", "third"]);
    assert!(runs.inbox("ses_held").await.unwrap().unwrap().is_empty());
    let rows = case.ended().await;
    let ends = rows
        .iter()
        .filter(|row| row["type"] == "idle")
        .map(|row| (row["outcome"].clone(), row["reason"].clone()))
        .collect::<Vec<_>>();
    assert_eq!(
        ends,
        [
            (json!("interrupted"), json!("restart")),
            (json!("interrupted"), json!("restart")),
            (json!("succeeded"), Value::Null),
            (json!("succeeded"), Value::Null),
        ]
    );
}

// The resident queue owns the chosen order. The agent must leave those messages
// queued until the new resident advances each one, even a late arrival during shutdown.
#[tokio::test]
async fn a_queue_reordered_before_an_update_waits_for_the_residents_selection() {
    let case = Case::left_under_way(Recover::Replays).await;
    let session = "ses_held";
    let runs = case.next(Vec::new(), None).await;
    case.ended().await;
    let send = |id: &str, words: &str, delivery| {
        let input = Input::new(id.into(), words.into(), Vec::new(), delivery);
        runs.prompt(session.into(), input, None)
    };
    send("msg_busy", "wait", Delivery::Steer).await.unwrap();
    until("the turn under way", || case.script.lock().unwrap().prompts.len() == 1).await;
    send("msg_a", "a", Delivery::Queue).await.unwrap();
    send("msg_b", "b", Delivery::Queue).await.unwrap();
    let order = ["msg_b", "msg_a"];
    queue::save(&case.root, session, json!({"order": order})).await;
    let handover = runs.hand_over(Default::default()).await.unwrap();
    assert!(handover.sessions.is_empty());
    send("msg_c", "c", Delivery::Queue).await.unwrap();
    drop(runs);

    let next = case.next(Vec::new(), Some(handover)).await;
    let waiting = next.inbox(session).await.unwrap().unwrap();
    assert_eq!(waiting.len(), 3);
    assert!(waiting.iter().all(|input| input.delivery == Delivery::Queue));
    for id in order.into_iter().chain(["msg_c"]) {
        let mut events = next.events();
        next.advance_line(session.into(), id.into(), true).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !matches!(events.recv().await.unwrap(), InboxEvent::Ended { outcome: Some(Outcome::Succeeded), .. }) {}
        }).await.unwrap();
    }
    assert_eq!(case.script.lock().unwrap().prompts, ["wait", "b", "a", "c"]);
    assert!(next.inbox(session).await.unwrap().unwrap().is_empty());
}

async fn legacy_multi_maker_turn() -> Case {
    let case = Case::left_under_way(Recover::Replays).await;
    let folder = case.root.join("agents/sessions/ses_held");
    let mut header: Value =
        serde_json::from_slice(&std::fs::read(folder.join("session.json")).unwrap()).unwrap();
    header["model"] = json!({"providerID":"auto","id":"gone"});
    std::fs::write(folder.join("session.json"), header.to_string()).unwrap();
    // The previous maker's completed work and the switch notice belong to an
    // earlier native attempt, and must not be overwritten by Codex's replay.
    let prefix = format!("msg_{TURN}_");
    case.store.write_messages("ses_held", vec![
        json!({"type":"assistant","id":format!("{prefix}1"),"agent":"build",
            "model":{"providerID":"claude-code","id":"older"},"time":{"created":11,"completed":12},
            "content":[{"type":"text","text":"Earlier maker.","time":{"created":11}}]}),
        json!({"type":"synthetic","id":format!("{prefix}2"),"text":"Claude stopped: limit. Going on with Codex.",
            "time":{"created":13},"metadata":{"kuvo":{"notice":true}}}),
        json!({"type":"assistant","id":format!("{prefix}3"),"agent":"build",
            "model":{"providerID":"codex-cli","id":"one"},"time":{"created":14},
            "content":[{"type":"text","text":"Before the crash.","time":{"created":14}}]}),
    ]).await.unwrap();
    case
}

#[tokio::test]
async fn a_removed_automatic_model_falls_back_and_the_next_prompt_finishes() {
    let case = legacy_multi_maker_turn().await;
    case.script.lock().unwrap().catalog_ready = true;
    let prefix = format!("msg_{TURN}_");
    let handover: Handover = serde_json::from_value(json!({
        "sessions": {"ses_held": {"turn": TURN, "auto": {"obsolete": true}}}
    }))
    .unwrap();
    let runs = case.next(vec![case.adopted()], Some(handover)).await;
    let rows = case.ended().await;
    assert_eq!(outcomes(&rows), [json!("succeeded")]);
    assert_eq!(texts(&rows), ["Earlier maker.", "After the crash."]);
    assert!(rows.iter().any(|row| row["id"] == format!("{prefix}2")));
    let input = Input::new(
        "msg_held00000002".into(),
        "next".into(),
        Vec::new(),
        Delivery::Steer,
    );
    runs.prompt("ses_held".into(), input, None).await.unwrap();
    until("prompt delivered", || {
        case.script.lock().unwrap().prompts == ["next"]
    })
    .await;
    let rows = case.ended().await;
    assert_eq!(outcomes(&rows), [json!("succeeded"), json!("succeeded")]);
    let header = case
        .store
        .read("ses_held")
        .await
        .unwrap()
        .unwrap()
        .into_fields();
    assert_eq!(
        header["model"],
        json!({"providerID":"codex-cli","id":"default-model"})
    );
    assert!(runs.inbox("ses_held").await.unwrap().unwrap().is_empty());
}

#[tokio::test]
async fn removed_automatic_model_settings_do_not_affect_an_ordinary_turn() {
    let case = Case::left_under_way(Recover::Replays).await;
    let folder = case.root.join("agents/sessions/ses_held");
    // Neither obsolete list storage nor per-conversation holds should be parsed.
    std::fs::write(case.root.join("agents/auto.json"), "unreadable").unwrap();
    std::fs::write(folder.join("agent.json"), r#"{"autoHeld":false}"#).unwrap();
    let runs = case.next(Vec::new(), None).await;
    case.ended().await;
    let input = Input::new(
        "msg_held00000002".into(),
        "next".into(),
        Vec::new(),
        Delivery::Steer,
    );
    runs.prompt("ses_held".into(), input, None).await.unwrap();
    until("prompt delivered", || {
        case.script.lock().unwrap().prompts == ["next"]
    })
    .await;
    let rows = case.ended().await;
    assert_eq!(outcomes(&rows).last(), Some(&json!("succeeded")));
    let header = case
        .store
        .read("ses_held")
        .await
        .unwrap()
        .unwrap()
        .into_fields();
    assert_eq!(
        header["model"],
        json!({"providerID":"codex-cli","id":"one"})
    );
    assert!(runs.inbox("ses_held").await.unwrap().unwrap().is_empty());
}

#[tokio::test]
async fn removed_automatic_model_notice_is_not_special_without_a_legacy_checkpoint() {
    let case = Case::left_under_way(Recover::Replays).await;
    let prefix = format!("msg_{TURN}_");
    case.store.write_messages("ses_held", vec![
        json!({"type":"synthetic","id":format!("{prefix}1"),"text":"An agent stopped. Going on with another task.",
            "time":{"created":11},"metadata":{"kuvo":{"notice":true}}}),
        json!({"type":"assistant","id":format!("{prefix}2"),"agent":"build",
            "model":{"providerID":"codex-cli","id":"one"},"time":{"created":12},
            "content":[{"type":"text","text":"Before the crash.","time":{"created":12}}]}),
    ]).await.unwrap();
    let _runs = case.next(vec![case.adopted()], None).await;
    let rows = case.ended().await;
    assert_eq!(outcomes(&rows), [json!("succeeded")]);
    assert_eq!(texts(&rows), ["After the crash."]);
    assert!(!rows.iter().any(|row| row["type"] == "synthetic"));
}

#[tokio::test]
async fn removed_automatic_model_recovers_without_a_saved_handover() {
    let case = legacy_multi_maker_turn().await;
    let _runs = case.next(vec![case.adopted()], None).await;
    let rows = case.ended().await;
    assert_eq!(outcomes(&rows), [json!("succeeded")]);
    assert_eq!(texts(&rows), ["Earlier maker.", "After the crash."]);
}

#[tokio::test]
async fn removed_automatic_model_prefers_the_previous_connected_engine() {
    let case = Case::left_under_way(Recover::Replays).await;
    let folder = case.root.join("agents/sessions/ses_held");
    let mut header: Value = serde_json::from_slice(&std::fs::read(folder.join("session.json")).unwrap()).unwrap();
    header["model"] = json!({"providerID":"auto","id":"gone"});
    std::fs::write(folder.join("session.json"), header.to_string()).unwrap();
    let actual = json!({"providerID":"opencode-go","id":"ordinary"});
    case.store.write_messages("ses_held", vec![
        json!({"type":"assistant","id":format!("msg_{TURN}_1"),"agent":"build",
               "model":actual,"time":{"created":11,"completed":12},
               "content":[{"type":"text","text":"Earlier answer.","time":{"created":11}}]}),
    ]).await.unwrap();
    {
        let mut script = case.script.lock().unwrap();
        script.catalog_ready = true;
        script.include_opencode = true;
    }
    let runs = case.next(Vec::new(), None).await;
    case.ended().await;
    let resolved = runs.resolve_legacy_model("ses_held").await.unwrap();
    assert_eq!(resolved, Some(actual));
}

/// Time for a message to go once more by itself, if it did.
const SETTLES: Duration = Duration::from_millis(2500);

/// A conversation at rest, sent `words`, its agent asked `asked` times by now.
async fn asked(case: &Case, words: &str, times: usize) -> SessionRuns {
    let input = Input::new("msg_cut".into(), words.into(), Vec::new(), Delivery::Steer);
    asked_with(case, input, times).await
}

async fn asked_with(case: &Case, input: Input, times: usize) -> SessionRuns {
    let runs = case.next(Vec::new(), None).await;
    case.ended().await;
    runs.prompt("ses_held".into(), input, None).await.unwrap();
    until("its agent asked", || case.script.lock().unwrap().prompts.len() == times).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    runs
}

// Its agent was started again for it, with the words under an ID of their own: that's the one it
// has. Asked only about the first, it says no, and the message went twice.
#[tokio::test]
async fn a_message_its_agent_was_started_again_for_goes_once_through_a_restart() {
    let case = Case::left_under_way(Recover::Replays).await;
    let runs = asked(&case, "exits", 2).await;
    runs.hand_over(Default::default()).await.unwrap();
    drop(runs);
    let runs = case.next(Vec::new(), None).await;
    tokio::time::sleep(SETTLES).await;
    assert_eq!(case.script.lock().unwrap().prompts.len(), 2);
    assert!(runs.inbox("ses_held").await.unwrap().unwrap().is_empty());
}

// Stopped before its agent said anything, and Kuvo gone before the turn ended.
#[tokio::test]
async fn a_message_that_was_stopped_doesnt_go_again_after_a_restart() {
    let case = Case::left_under_way(Recover::Replays).await;
    let runs = asked(&case, "silent", 1).await;
    runs.interrupt("ses_held".into()).await.unwrap();
    runs.hand_over(Default::default()).await.unwrap();
    drop(runs);
    let runs = case.next(Vec::new(), None).await;
    tokio::time::sleep(SETTLES).await;
    assert_eq!(case.script.lock().unwrap().prompts, ["silent"]);
    assert!(runs.inbox("ses_held").await.unwrap().unwrap().is_empty());
}

// The next resident can't read the conversation as it starts: the message its turn had begun with
// isn't given up on, nor its turn closed over it.
#[cfg(unix)]
#[tokio::test]
async fn a_message_cut_off_as_it_started_goes_once_its_conversation_can_be_read() {
    use std::os::unix::fs::PermissionsExt;
    let case = Case::left_under_way(Recover::Replays).await;
    let runs = asked(&case, "silent", 1).await;
    runs.hand_over(Default::default()).await.unwrap();
    drop(runs);
    let file = case.root.join("agents/sessions/ses_held/messages-v1.sqlite");
    let mode = |mode| std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
    mode(0o000);
    let runs = case.next(Vec::new(), None).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    // (Someone looks at it meanwhile.)
    let _ = case.store.message_page("ses_held", None, 500, MessageOrder::OldestFirst).await;
    mode(0o600);
    until("it goes again", || case.script.lock().unwrap().prompts.len() == 2).await;
    tokio::time::sleep(SETTLES).await;
    assert_eq!(case.script.lock().unwrap().prompts, ["silent", "silent"]);
    assert!(runs.inbox("ses_held").await.unwrap().unwrap().is_empty());
}

// Held back before its agent could be asked about it: it waits for the person, who sends it.
#[tokio::test]
async fn a_message_cut_off_as_it_started_waits_once_its_queue_is_held() {
    let case = Case::left_under_way(Recover::Replays).await;
    let runs = asked(&case, "silent", 1).await;
    runs.hand_over(Default::default()).await.unwrap();
    drop(runs);
    let runs = case.next(Vec::new(), None).await;
    let _ = runs.set_delivery("ses_held".into(), "msg_cut".into(), Delivery::Queue, false).await;
    tokio::time::sleep(SETTLES).await;
    assert_eq!(case.script.lock().unwrap().prompts.len(), 1);
    assert_eq!(runs.inbox("ses_held").await.unwrap().unwrap().len(), 1);
    runs.advance_line("ses_held".into(), "msg_cut".into(), true).await.unwrap();
    until("it goes when it's sent", || case.script.lock().unwrap().prompts.len() == 2).await;
}

// Sent again by the person while its agent is still being asked: what the agent says is of the start
// before, and brings the one under way no second time.
#[tokio::test]
async fn one_sent_again_while_its_agent_is_asked_goes_once() {
    let case = Case::left_under_way(Recover::Replays).await;
    let runs = asked(&case, "silent, then fails", 1).await;
    runs.hand_over(Default::default()).await.unwrap();
    drop(runs);
    case.script.lock().unwrap().slow = Duration::from_millis(500);
    let runs = case.next(Vec::new(), None).await;
    until("its agent is being asked", || case.script.lock().unwrap().asked == 1).await;
    runs.advance_line("ses_held".into(), "msg_cut".into(), true).await.unwrap();
    until("it goes when it's sent", || prompts(&case) == 2).await;
    tokio::time::sleep(SETTLES).await;
    assert_eq!((prompts(&case), waiting(&runs).await), (2, vec![("msg_cut".into(), true)]));
}

// Stopped before the write, the turn ends without an answer. The wake stays unconfirmed.
#[tokio::test]
async fn a_wake_up_stopped_as_it_gets_ready_doesnt_go_again() {
    let case = Case::left_under_way(Recover::Replays).await;
    let runs = case.next(Vec::new(), None).await;
    case.ended().await;
    runs.prompt("ses_held".into(), wake_up("stop before sending"), None).await.unwrap();
    until("prepared", || case.script.lock().unwrap().prepared).await;
    runs.interrupt("ses_held".into()).await.unwrap();
    waits_so(&runs, &[("msg_cut", true)]).await;
    let runs = after(&case, runs).await;
    waits_so(&runs, &[("msg_cut", true)]).await;
    assert_eq!(prompts(&case), 0);
}

#[tokio::test]
async fn a_wake_up_stopped_after_the_write_doesnt_go_again() {
    let case = Case::left_under_way(Recover::Replays).await;
    let runs = asked_with(&case, wake_up("silent"), 1).await;
    runs.interrupt("ses_held".into()).await.unwrap();
    waits_so(&runs, &[("msg_cut", false)]).await;
    let runs = after(&case, runs).await;
    waits_so(&runs, &[("msg_cut", true)]).await;
    assert_eq!(prompts(&case), 1);
}

/// A wake-up of Kuvo's own, due now.
fn wake_up(words: &str) -> Input {
    let mut wake = Input::new("msg_cut".into(), words.into(), Vec::new(), Delivery::Queue);
    wake.metadata = json!({"kuvo": {"person": false, "wake": {"occurrence": "1-Often1-1d"}}}).as_object().cloned();
    wake
}

/// The next resident, with time for what the one before (`runs`) left to go once more.
async fn after(case: &Case, runs: SessionRuns) -> SessionRuns {
    runs.hand_over(Default::default()).await.unwrap();
    drop(runs);
    let runs = case.next(Vec::new(), None).await;
    tokio::time::sleep(SETTLES).await;
    runs
}

fn prompts(case: &Case) -> usize {
    case.script.lock().unwrap().prompts.len()
}

/// What waits in the conversation's line, each with whether it's said not to be confirmed.
async fn waiting(runs: &SessionRuns) -> Vec<(String, bool)> {
    runs.listed("ses_held").await.unwrap().unwrap().iter()
        .map(|item| (item["id"].as_str().unwrap().to_owned(), item["unconfirmed"] == true))
        .collect()
}

/// Until what waits in the conversation's line is `expected`.
async fn waits_so(runs: &SessionRuns, expected: &[(&str, bool)]) {
    let mut now = Vec::new();
    for _ in 0..1_000 {
        now = waiting(runs).await;
        if now.iter().map(|(id, unconfirmed)| (id.as_str(), *unconfirmed)).eq(expected.iter().copied()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{now:?} waits, not {expected:?}");
}

// Its agent can say that it never had it, each time: it goes until it does.
#[tokio::test]
async fn a_wake_up_cut_off_as_it_started_goes_again_until_its_agent_has_it() {
    let case = Case::left_under_way(Recover::Replays).await;
    let mut runs = asked_with(&case, wake_up("silent"), 1).await;
    for times in 2..=3 {
        runs = after(&case, runs).await;
        until("it goes again", || prompts(&case) == times).await;
    }
    case.script.lock().unwrap().has.push("msg_cut".into());
    let runs = after(&case, runs).await;
    assert_eq!((prompts(&case), waiting(&runs).await), (3, vec![]));
}

// Its agent can't say: nothing of it is there, so it goes again, once however often Kuvo starts.
#[tokio::test]
async fn a_wake_up_nobody_can_ask_about_goes_again_once() {
    let case = Case::left_under_way(Recover::Replays).await;
    case.script.lock().unwrap().says = false;
    let mut runs = asked_with(&case, wake_up("silent"), 1).await;
    runs = after(&case, runs).await;
    assert_eq!(prompts(&case), 2);
    for _ in 0..2 {
        runs = after(&case, runs).await;
        assert_eq!((prompts(&case), waiting(&runs).await), (2, vec![("msg_cut".into(), true)]));
    }
    // The person sends it.
    runs.advance_line("ses_held".into(), "msg_cut".into(), true).await.unwrap();
    until("it goes when it's sent", || prompts(&case) == 3).await;
}

// The person's own is theirs to send again, also with a wake-up added to it.
#[tokio::test]
async fn a_persons_message_nobody_can_ask_about_waits_for_them() {
    for with_news in [false, true] {
        let case = Case::left_under_way(Recover::Replays).await;
        case.script.lock().unwrap().says = false;
        let runs = case.next(Vec::new(), None).await;
        case.ended().await;
        if with_news {
            let mut news = wake_up("The build ended.");
            news.id = "msg_news".into();
            let kuvo = &mut news.metadata.as_mut().unwrap()["kuvo"];
            (kuvo["routineAt"], kuvo["routineDeferred"]) = (json!(kuvo_store::now_ms_u64()), json!(true));
            kuvo["routineDeferredUntil"] = json!(u64::MAX / 2);
            runs.prompt("ses_held".into(), news, None).await.unwrap();
        }
        let mut input = Input::new("msg_cut".into(), "silent".into(), Vec::new(), Delivery::Steer);
        input.metadata = json!({"kuvo": {"person": true}}).as_object().cloned();
        runs.prompt("ses_held".into(), input, None).await.unwrap();
        until("its agent asked", || prompts(&case) == 1).await;
        assert_eq!(case.script.lock().unwrap().prompts[0].contains("The build ended."), with_news);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let runs = after(&case, runs).await;
        assert_eq!((prompts(&case), waiting(&runs).await), (1, vec![("msg_cut".into(), true)]), "with news: {with_news}");
    }
}

// Its agent did something of it: it had it.
#[tokio::test]
async fn a_wake_up_its_agent_worked_on_never_goes_again() {
    let case = Case::left_under_way(Recover::Replays).await;
    case.script.lock().unwrap().says = false;
    let runs = asked_with(&case, wake_up("silent"), 1).await;
    runs.hand_over(Default::default()).await.unwrap();
    drop(runs);
    case.store.write_messages("ses_held", vec![json!({"type":"assistant","id":"msg_msg_cut_1","agent":"build",
        "model":{"providerID":"codex-cli","id":"one"},"time":{"created":20},
        "content":[{"type":"tool","id":"call_9","name":"shell","state":{"status":"running","input":{"command":"make"}},"time":{"created":20}}]})]).await.unwrap();
    let runs = case.next(Vec::new(), None).await;
    tokio::time::sleep(SETTLES).await;
    assert_eq!((prompts(&case), waiting(&runs).await), (1, vec![]));
}

// Its turn went wrong with Kuvo there: nothing was cut off, and it's not tried over and over.
#[tokio::test]
async fn a_wake_up_whose_turn_failed_isnt_sent_again() {
    let case = Case::left_under_way(Recover::Replays).await;
    let runs = asked_with(&case, wake_up("fails"), 1).await;
    tokio::time::sleep(SETTLES).await;
    assert_eq!(prompts(&case), 1);
    let runs = after(&case, runs).await;
    assert_eq!((prompts(&case), waiting(&runs).await), (1, vec![("msg_cut".into(), true)]));
}

// A round of a repeating one takes the place of an earlier one that waits for the person, once Kuvo
// knows that it does. A wake-up of another kind doesn't, and one that other news joined stays.
#[tokio::test]
async fn the_next_round_of_a_wake_up_takes_the_place_of_one_nobody_can_settle() {
    let round = |id: &str, occurrence: &str, words: &str| {
        let mut wake = wake_up(words);
        wake.id = id.into();
        wake.metadata.as_mut().unwrap()["kuvo"]["wake"]["occurrence"] = occurrence.into();
        wake
    };
    let case = Case::left_under_way(Recover::Replays).await;
    let runs = asked_with(&case, wake_up("fails"), 1).await;
    waits_so(&runs, &[("msg_cut", true)]).await;
    runs.prompt("ses_held".into(), round("msg_other", "2-Other1-1d", "Another"), None).await.unwrap();
    until("it goes", || prompts(&case) == 2).await;
    case.ended().await;
    assert_eq!(waiting(&runs).await, [("msg_cut".into(), true)]);
    // (Each of them fails: never more than the last one waits.)
    for (times, id) in [(3, "msg_second"), (4, "msg_third")] {
        runs.prompt("ses_held".into(), round(id, &format!("{times}-Often1-1d"), "fails"), None).await.unwrap();
        until("the next round goes", || prompts(&case) == times).await;
        waits_so(&runs, &[(id, true)]).await;
    }
    let said: Vec<_> = case.rows().await.iter().filter(|row| row["type"] == "user").map(|row| row["id"].clone()).collect();
    assert_eq!(said, [TURN, "msg_cut", "msg_other", "msg_second", "msg_third"]);
}

/// A worktree that was put away.
struct PutAway;

impl Keeper for PutAway {
    fn bring_back<'a>(&'a self, folder: &'a Path) -> Pin<Box<dyn Future<Output = std::io::Result<()>> + Send + 'a>> {
        Box::pin(async move { std::fs::create_dir_all(folder) })
    }

    fn could_bring_back(&self, _: &Path) -> bool {
        true
    }
}

// Its conversation's folder was gone as it came due, so its agent was never asked: once the folder is
// back, the next round goes in its place.
#[tokio::test]
async fn the_next_round_goes_though_the_one_before_was_turned_away() {
    let case = Case::left_under_way(Recover::Replays).await;
    let (file, folder) = (case.root.join("agents/sessions/ses_held/session.json"), case.root.join("work"));
    let mut header: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    header["location"]["directory"] = json!(folder);
    std::fs::write(file, header.to_string()).unwrap();
    let runs = case.next(Vec::new(), None).await;
    case.ended().await;
    runs.prompt("ses_held".into(), wake_up("Every day"), None).await.unwrap();
    while runs.current_turn("ses_held".into()).await.unwrap().is_some() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // (Another would only be turned away as well.)
    let turned_away = async || runs.listed("ses_held").await.unwrap().unwrap()[0]["turnedAway"] == true;
    assert_eq!((prompts(&case), turned_away().await), (0, false));
    std::fs::create_dir(&folder).unwrap();
    assert!(turned_away().await);
    std::fs::remove_dir(&folder).unwrap();
    // (In a worktree that was put away, it's a start that brings it back.)
    let (folders, keeper): (Folders, Arc<dyn Keeper>) = (Folders::default(), Arc::new(PutAway));
    folders.kept_by(&keeper);
    runs.use_folders(folders);
    assert!(turned_away().await);
    let mut next = wake_up("Every day, again");
    next.id = "msg_second".into();
    next.metadata.as_mut().unwrap()["kuvo"]["wake"]["occurrence"] = "2-Often1-1d".into();
    runs.prompt("ses_held".into(), next, None).await.unwrap();
    until("the next round goes", || prompts(&case) == 1).await;
    waits_so(&runs, &[]).await;
    assert!(case.script.lock().unwrap().prompts[0].ends_with("Every day, again"));
    assert_eq!(prompts(&case), 1);
}

// Until its agent was asked, nobody can say that it waits for the person.
#[tokio::test]
async fn one_cut_off_is_said_to_be_settled_still_until_its_agent_was_asked() {
    let case = Case::left_under_way(Recover::Replays).await;
    case.script.lock().unwrap().says = false;
    let runs = asked_with(&case, wake_up("silent"), 1).await;
    let runs = after(&case, runs).await;
    runs.hand_over(Default::default()).await.unwrap();
    drop(runs);
    let runs = case.next(Vec::new(), None).await;
    let settling = async || runs.listed("ses_held").await.unwrap().unwrap()[0]["settling"] == true;
    assert!(settling().await);
    tokio::time::sleep(SETTLES).await;
    assert!(!settling().await);
}

#[tokio::test]
async fn a_tool_move_keeps_the_waiting_line_through_an_update_during_copying() {
    let case = Case::left_under_way(Recover::Replays).await;
    let runs = case.next(Vec::new(), None).await;
    case.ended().await;
    let send = |id: &str, text: &str, delivery| {
        let input = Input::new(id.into(), text.into(), Vec::new(), delivery);
        runs.prompt("ses_held".into(), input, None)
    };
    send("msg_move", "wait", Delivery::Steer).await.unwrap();
    until("the turn under way", || prompts(&case) == 1).await;
    send("msg_second", "second", Delivery::Queue).await.unwrap();
    let folder = case.root.join("run/moves");
    std::fs::create_dir_all(&folder).unwrap();
    let journal = json!({
        "formatVersion": 2, "id": "mov_held", "thing": "ses_held", "sessions": ["ses_held"],
        "role": "from", "stage": "holding", "phase": "copying", "trip": {}, "toolDestination": "Lab"
    });
    std::fs::write(folder.join("mov_held.json"), journal.to_string()).unwrap();
    runs.hand_over(Default::default()).await.unwrap();
    send("msg_third", "third", Delivery::Queue).await.unwrap();
    let line = case.store.line("ses_held").await.unwrap().unwrap();
    assert_eq!(line.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["msg_second", "msg_third"]);
    assert!(line.iter().all(|input| input.delivery == Delivery::Queue && !input.held));
}

#[tokio::test]
async fn a_crash_before_the_cut_only_continues_the_reserved_turn() {
    // No surviving runtime can report a move cut. Repair closes the open
    // transcript, and the journal names the one turn it can continue.
    let case = Case::left_under_way(Recover::Fails).await;
    assert!(case.store.repair("ses_held").await.unwrap());
    let runs = case.next(Vec::new(), None).await;
    assert!(!runs.cut_for_move("ses_held", "msg_other").await.unwrap());
    assert!(runs.cut_for_move("ses_held", TURN).await.unwrap());
}

#[tokio::test]
async fn a_cancel_on_startup_observes_repair_before_releasing_waiting_work() {
    let case = Case::left_under_way(Recover::Fails).await;
    let runs = case.next(Vec::new(), None).await;
    // This is the first interaction. No turn read, move pause or
    // transcript page has yet waited for the new runtime to start.
    assert!(runs.cut_for_move("ses_held", TURN).await.unwrap());
}

#[tokio::test]
async fn an_answer_carried_after_repair_neither_starts_nor_hides_a_turn() {
    let case = Case::left_under_way(Recover::Fails).await;
    assert!(case.store.repair("ses_held").await.unwrap());
    let notice = json!({"type":"synthetic","id":"msg_answermove1","text":"Moving to Lab.",
        "metadata":{"kuvo":{"notice":true,"proposal":{"words":"Moves to Lab now."}}}});
    assert!(case.store.write_messages("ses_held", vec![notice]).await.unwrap());
    assert!(!case.store.repair("ses_held").await.unwrap());
    let runs = case.next(Vec::new(), None).await;
    assert!(runs.cut_for_move("ses_held", TURN).await.unwrap());
}
