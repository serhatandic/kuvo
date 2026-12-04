//! Real Codex adapter, resident message line and holder across controller processes.
//! Only the app-server is scripted. Its client IDs are the native delivery receipts.
//! This uses the Unix holder fixture (short socket paths and separate release executables).
#![cfg(unix)]

use kuvo_agents::{
    accounts::AgentKind,
    codex::CodexFactory,
    hold::{HoldKind, Limits, Output, Start},
    inbox::{Delivery, Input, ReceiptFields, SavedReceipt},
    live_asks::AskKey,
    permissions::ConfigLocation,
    resident::ResidentAgents,
    roster::Factory,
    runtime::Runtime,
    session::Answer,
    session_runs::{SessionRuns, Update},
    session_store::{MessageOrder, SessionStore},
};
use kuvo_store::home::Home;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env, fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

const SESSION: &str = "ses_card";
const TURN: &str = "msg_card";
const THREAD: &str = "native-thread";
const NATIVE: &str = "native-turn";
const WORDS: &str = "Continue with the second approach.";

#[test]
fn a_codex_card_answer_survives_switch_and_rollback_before_native_acceptance() {
    scenario(true, false, false);
}

#[test]
fn a_codex_card_answer_accepted_before_restart_is_not_sent_again() {
    scenario(false, false, false);
}

#[test]
fn a_codex_card_answer_starting_the_next_native_turn_survives_restart() {
    scenario(false, true, false);
}

#[test]
fn a_saved_card_receipt_that_never_reached_the_holder_is_delivered_after_restart() {
    scenario(false, false, true);
}

fn scenario(rollback: bool, between: bool, prewrite: bool) {
    let root = tempfile::Builder::new()
        .prefix("ka-")
        .tempdir_in("/tmp")
        .unwrap();
    if between {
        fs::write(root.path().join("between"), "").unwrap();
    }
    let _cleanup = Cleanup(root.path().to_owned());
    let original = env::current_exe().unwrap();
    let trial_dir = root.path().join("trial");
    fs::create_dir(&trial_dir).unwrap();
    let trial = trial_dir.join(original.file_name().unwrap());
    fs::hard_link(&original, &trial)
        .or_else(|_| fs::copy(&original, &trial).map(drop))
        .unwrap();
    let mut first = launch(
        &original,
        root.path(),
        if prewrite { "prewrite" } else { "first" },
    );
    assert_eq!(report(&mut first), "answered");
    if !prewrite {
        until(
            "the answer reached the app-server but is not accepted yet",
            || root.path().join("handed").exists(),
        );
    }
    if !rollback && !prewrite {
        fs::write(root.path().join("allow"), "").unwrap();
        until("native acceptance", || {
            root.path().join("accepted.json").exists()
        });
    }
    first.stop();
    if prewrite {
        // No native request exists yet; only the durable pre-send receipt.
        fs::write(root.path().join("allow"), "").unwrap();
    }
    if rollback {
        let mut replacement = launch(&trial, root.path(), "trial");
        assert_eq!(report(&mut replacement), "attached");
        replacement.stop();
        // The trial did not need the previous resident's memory to keep the
        // answer, and the rollback happens before the native side accepts it.
        fs::write(root.path().join("allow"), "").unwrap();
    }
    // The answer may have been accepted without the outgoing resident ever
    // seeing the RPC result. Only the native client ID can settle it.
    fs::write(root.path().join("reply"), "").unwrap();
    let mut next = launch(&original, root.path(), "next");
    let mut next_output = BufReader::new(next.0.stdout.take().unwrap());
    assert_eq!(read_report(&mut next_output), "delivered");
    assert!(next.0.wait().unwrap().success());
    let accepted: Vec<Value> =
        serde_json::from_slice(&fs::read(root.path().join("accepted.json")).unwrap()).unwrap();
    assert_eq!(accepted.len(), 1);
    assert_eq!(accepted[0]["text"], WORDS);
    assert!(
        accepted[0]["clientId"]
            .as_str()
            .unwrap()
            .starts_with("msg_ask_")
    );
}

fn until(what: &str, mut found: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !found() {
        assert!(Instant::now() < deadline, "Timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Every process belongs to this scratch home, including a holder left by
/// a failed assertion in a controller.
struct Cleanup(PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = fs::write(self.0.join("allow"), "");
        let _ = fs::write(self.0.join("reply"), "");
        if let Ok(home) = Home::new(self.0.clone()) {
            let holders = kuvo_agents::hold::Directory::for_home(&home);
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let _ = holders.stop_all().await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), async {
                        while holders
                            .records()
                            .await
                            .is_ok_and(|records| !records.is_empty())
                        {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                    })
                    .await;
                });
        }
    }
}

struct Probe(Child);
impl Probe {
    fn stop(&mut self) {
        self.0.kill().unwrap();
        assert!(!self.0.wait().unwrap().success());
    }
}
impl Drop for Probe {
    fn drop(&mut self) {
        if self.0.try_wait().is_ok_and(|exit| exit.is_none()) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn environment(root: &Path) -> kuvo_os::platform::Environment {
    ["HOME", "TMPDIR", "TEMP", "TMP", "USERPROFILE"]
        .into_iter()
        .map(|name| (name.into(), root.as_os_str().into()))
        .chain([("CARD_ROOT".into(), root.as_os_str().into())])
        .collect()
}

fn launch(exe: &Path, root: &Path, mode: &str) -> Probe {
    Probe(
        Command::new(exe)
            .env_clear()
            .envs(environment(root))
            .env("CARD_MODE", mode)
            .env("CARD_BOX", env!("CARGO_BIN_EXE_kuvo-box"))
            .args([
                "--exact",
                "card_controller",
                "--ignored",
                "--quiet",
                "--nocapture",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
    )
}

fn report(probe: &mut Probe) -> String {
    let mut reader = BufReader::new(probe.0.stdout.take().unwrap());
    read_report(&mut reader)
}

fn read_report(reader: &mut impl BufRead) -> String {
    loop {
        let mut line = String::new();
        assert_ne!(
            reader.read_line(&mut line).unwrap(),
            0,
            "controller did not report"
        );
        if let Some((_, result)) = line.split_once("CARD-REPORT ") {
            return result.trim().to_owned();
        }
    }
}

#[test]
#[ignore = "private controller process"]
fn card_controller() {
    let root = PathBuf::from(env::var_os("CARD_ROOT").unwrap());
    let binary = PathBuf::from(env::var_os("CARD_BOX").unwrap());
    let mode = env::var("CARD_MODE").unwrap();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(25), drive(root, binary, &mode))
                .await
                .unwrap();
        });
}

async fn drive(root: PathBuf, binary: PathBuf, mode: &str) {
    let home = Home::new(root.clone()).unwrap();
    let runtime = Runtime::for_home(&home);
    let store = SessionStore::new(root.join("agents/sessions"));
    if matches!(mode, "first" | "prewrite") {
        let project = root.join("project");
        fs::create_dir(&project).unwrap();
        store
            .create(
                json!({
                    "id":SESSION,"location":{"directory":project},"agent":"build",
                    "model":{"providerID":"codex-cli","id":"one"},
                    "time":{"created":1,"updated":1}
                })
                .as_object()
                .unwrap()
                .clone(),
            )
            .await
            .unwrap();
        assert!(
            store
                .save_state(
                    SESSION,
                    "codex-cli",
                    json!({"codexThread":THREAD}).as_object().unwrap().clone()
                )
                .await
                .unwrap()
        );
        assert!(
            store
                .write_messages(
                    SESSION,
                    vec![json!({"type":"user","id":TURN,"text":"Ask me","time":{"created":2}})]
                )
                .await
                .unwrap()
        );
        let mut holder = runtime.holders().start(&binary, Start {
            command: vec![env::current_exe().unwrap(), "--exact".into(), "card_app_server".into(), "--ignored".into(), "--quiet".into(), "--nocapture".into()],
            cwd: Some(project),
            env: environment(&root),
            kind: HoldKind::JsonRpc,
            meta: json!({"kind":"codex","provider":"codex-cli","initialized":true,
                "turns":{(THREAD):{"session":SESSION,"from":0,"turn":TURN,
                    "state":{"codexTurn":NATIVE,"model":{"providerID":"codex-cli","id":"one"}}}}
            }).as_object().unwrap().clone(),
            portable_requests: None,
            limits: Limits { orphan: Some(Duration::from_secs(30)), ..Limits::default() },
        }).await.unwrap();
        holder.input.prepare(0).await.unwrap();
        loop {
            if let Output::Prepared { prepared } = holder.output.next().await.unwrap() {
                assert!(prepared);
                break;
            }
        }
        if mode == "prewrite" {
            // Model the exact cut between the real line's receipt fsync and
            // the adapter's write. No native input has been submitted.
            let message = AskKey {
                session: SESSION.into(),
                turn: TURN.into(),
                id: "codex-question-question".into(),
            }
            .answer_message()
            .unwrap();
            let mut input = Input::new(message.clone(), WORDS.into(), vec![], Delivery::Steer);
            input.send_now = true;
            // A rollback reader of the old ReceiptFields shape drops the
            // nested holder field, but keeps the inbox's flattened fields.
            input.other.insert(
                "askAnswerHolder".into(),
                Value::String(format!(
                    "{}:{}",
                    holder.holder_id, holder.welcome.generation
                )),
            );
            input.steer_receipt = Some(SavedReceipt {
                provider: "codex-cli".into(),
                receipt: ReceiptFields {
                    thread: THREAD.into(),
                    turn: NATIVE.into(),
                    message,
                    holder: None,
                },
                unconfirmed: false,
                order: None,
            });
            store
                .edit_line(SESSION, move |line| {
                    line.inputs.push(input);
                    ((), true)
                })
                .await
                .unwrap()
                .unwrap();
            println!("CARD-REPORT answered");
            std::future::pending::<()>().await;
        }
    }
    let factory = Arc::new(CodexFactory::new(home, binary, None)) as Arc<dyn Factory>;
    let (agents, failures) = ResidentAgents::start(
        runtime.clone(),
        HashMap::from([(AgentKind::Codex, factory)]),
    )
    .await
    .unwrap();
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(agents.adopted_turns().len(), 1);
    let update = Update {
        adopted: agents.adopted_turns().to_vec(),
        handover: None,
    };
    let runs = SessionRuns::start_after(
        agents,
        store.clone(),
        root.clone(),
        ConfigLocation::Machine,
        update,
    );
    if mode == "trial" {
        while !runs.running().contains(SESSION) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let line = runs.inbox(SESSION).await.unwrap().unwrap();
        assert_eq!(line.len(), 1);
        assert_eq!(line[0].text, WORDS);
        assert!(line[0].steer_receipt.is_some());
        println!("CARD-REPORT attached");
        std::future::pending::<()>().await;
    }
    if mode == "first" {
        let mut pending = runs.asks().pending();
        let key = pending
            .wait_for(|asks| !asks.is_empty())
            .await
            .unwrap()
            .keys()
            .next()
            .unwrap()
            .clone();
        assert_eq!(key.id, "codex-question-question");
        // Wait for the real projection to process the following native
        // boundary. Otherwise an early answer could intentionally be told
        // again when a sleep begins, which is a different feature.
        let between = root.join("between").exists();
        loop {
            let rows = store
                .message_page(SESSION, None, 100, MessageOrder::OldestFirst)
                .await
                .unwrap()
                .unwrap()
                .messages;
            let ready = rows.iter().any(|row| {
                row["type"] == "assistant"
                    && if between {
                        row["time"]["completed"].is_number()
                    } else {
                        row["content"].as_array().is_some_and(|parts| {
                            parts
                                .iter()
                                .any(|part| part["type"] == "tool" && part["name"] == "sleep")
                        })
                    }
            });
            if ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        runs.reply_question(
            key,
            Answer::Submitted(json!({"q0":WORDS}).as_object().unwrap().clone()),
        )
        .await
        .unwrap();
        println!("CARD-REPORT answered");
        std::future::pending::<()>().await;
    }
    loop {
        let rows = store
            .message_page(SESSION, None, 100, MessageOrder::OldestFirst)
            .await
            .unwrap()
            .unwrap()
            .messages;
        let answers: Vec<_> = rows
            .iter()
            .filter(|row| {
                row["id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("msg_ask_"))
            })
            .collect();
        if runs
            .inbox(SESSION)
            .await
            .unwrap()
            .is_some_and(|line| line.is_empty())
            && !answers.is_empty()
        {
            assert_eq!(answers.len(), 1);
            assert_eq!(answers[0]["text"], WORDS);
            assert!(
                runs.asks().pending().borrow().is_empty(),
                "answered card was shown again"
            );
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    runtime.holders().stop_all().await.unwrap();
    println!("CARD-REPORT delivered");
}

#[test]
#[ignore = "scripted app-server process"]
fn card_app_server() {
    let root = PathBuf::from(env::var_os("CARD_ROOT").unwrap());
    let between = root.join("between").exists();
    let notice = |method: &str, params: Value| {
        println!(
            "{}",
            json!({"jsonrpc":"2.0","method":method,"params":params})
        )
    };
    notice(
        "turn/started",
        json!({"threadId":THREAD,"turn":{"id":NATIVE,"status":"inProgress"}}),
    );
    notice(
        "item/completed",
        json!({"threadId":THREAD,"turnId":NATIVE,
        "item":{"type":"agentMessage","id":"question","text":"Continue?","delivery":"async",
            "questions":[{"title":"Continue?","options":[WORDS]}]}}),
    );
    if between {
        notice(
            "turn/completed",
            json!({"threadId":THREAD,"turn":{"id":NATIVE,"status":"completed"}}),
        );
    } else {
        notice(
            "item/started",
            json!({"threadId":THREAD,"turnId":NATIVE,"item":{"type":"sleep","id":"sleep"}}),
        );
    }
    let mut accepted = Vec::<Value>::new();
    for line in std::io::stdin().lock().lines() {
        let Ok(request) = serde_json::from_str::<Value>(&line.unwrap()) else {
            continue;
        };
        let Some(id) = request.get("id") else {
            continue;
        };
        let params = &request["params"];
        let result = match request["method"].as_str() {
            Some("turn/steer" | "turn/start") => {
                let client = params["clientUserMessageId"].as_str().unwrap();
                let text = params["input"][0]["text"].as_str().unwrap();
                assert_eq!(text, WORDS);
                fs::write(root.join("handed"), "").unwrap();
                until("permission to accept test answer", || {
                    root.join("allow").exists()
                });
                accepted.push(json!({"clientId":client,"text":text}));
                fs::write(
                    root.join("accepted.json"),
                    serde_json::to_vec(&accepted).unwrap(),
                )
                .unwrap();
                assert_eq!(accepted.len(), 1, "duplicate native answer");
                until("permission to return the native reply", || {
                    root.join("reply").exists()
                });
                if between {
                    notice(
                        "turn/started",
                        json!({"threadId":THREAD,"turn":{"id":"next-native-turn","status":"inProgress"}}),
                    );
                    json!({"turn":{"id":"next-native-turn","status":"inProgress"}})
                } else {
                    json!({"turnId":NATIVE})
                }
            }
            Some("thread/read") => {
                let original = json!({"id":NATIVE,"status":if between {"completed"} else {"inProgress"},
                    "itemsView":"full","items":[{"type":"userMessage","clientId":TURN}]});
                let mut turns = vec![original];
                for answer in &accepted {
                    let row = json!({"type":"userMessage","clientId":answer["clientId"]});
                    if between {
                        turns.push(json!({"id":"next-native-turn","status":"inProgress","itemsView":"full","items":[row]}));
                    } else {
                        turns[0]["items"].as_array_mut().unwrap().push(row);
                    }
                }
                json!({"thread":{"id":THREAD,"turns":turns}})
            }
            _ => json!({"data":[]}),
        };
        println!("{}", json!({"jsonrpc":"2.0","id":id,"result":result}));
    }
}
