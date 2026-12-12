//! Real resident, Codex adapter and holder; the test binary is the app-server.
#![cfg(unix)]

use kuvo_agents::{
    accounts::AgentKind,
    codex::CodexFactory,
    inbox::{Delivery, InboxEvent, Input},
    live_asks::{Ask, AskKey, LiveAsks, PendingAsk, Reply},
    permissions::ConfigLocation,
    resident::ResidentAgents,
    roster::Factory,
    runtime::Runtime,
    session::{Answer, Decision, Outcome},
    session_runs::{Handover, SessionRuns, Update},
    session_store::{MessageOrder, SessionStore},
};
use kuvo_store::home::Home;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    env, fs,
    io::{BufRead, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};

const SESSION: &str = "ses_interrupted";

#[test]
fn a_killed_codex_app_server_resumes_its_interrupted_turn() {
    recovery_case(false);
}

#[test]
fn a_killed_codex_holder_and_app_server_resume_the_interrupted_turn() {
    recovery_case(true);
}

fn recovery_case(kill_holder: bool) {
    run(
        "recovery_scenario",
        "app_server_fixture",
        &[("FIXTURE_KILL_HOLDER", if kill_holder { "1" } else { "0" })],
    );
}

/// `scenario` in a private environment, where Codex is this binary's `app_server`.
fn run(scenario: &str, app_server: &str, variables: &[(&str, &str)]) {
    let root = tempfile::Builder::new()
        .prefix("kr-")
        .tempdir_in("/tmp")
        .unwrap();
    let bin = root.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let launcher = bin.join("codex");
    fs::write(
        &launcher,
        format!(
            "#!/bin/sh\nexec '{}' --exact {app_server} --ignored --nocapture --quiet\n",
            env::current_exe()
                .unwrap()
                .display()
                .to_string()
                .replace('\'', "'\\''")
        ),
    )
    .unwrap();
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir(root.path().join(".codex")).unwrap();
    fs::write(
        root.path().join(".codex/auth.json"),
        r#"{"OPENAI_API_KEY":"test-only"}"#,
    )
    .unwrap();

    let mut command = Command::new(env::current_exe().unwrap());
    command.env_clear();
    for name in ["HOME", "USERPROFILE", "TMPDIR", "TEMP", "TMP"] {
        command.env(name, root.path());
    }
    let output = command
        .env("PATH", bin)
        .env("CODEX_HOME", root.path().join(".codex"))
        .env("KUVO_TEST_PATH_ONLY", "1")
        .env("FIXTURE_ROOT", root.path())
        .envs(variables.iter().copied())
        .env("FIXTURE_BOX", env!("CARGO_BIN_EXE_kuvo-box"))
        .args(["--exact", scenario, "--ignored", "--nocapture"])
        .output()
        .unwrap();
    if !output.status.success() {
        stop_holders(root.path());
    }
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn stop_holders(root: &Path) {
    let runtime = Runtime::for_home(&Home::new(root.to_owned()).unwrap());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let _ = tokio::time::timeout(Duration::from_secs(5), async {
                for record in runtime.holders().records().await.unwrap_or_default() {
                    if let Ok(mut controller) = runtime
                        .holders()
                        .adopt(&record, kuvo_agents::hold::Replay::Idle)
                        .await
                    {
                        let _ = controller.input.unpin().await;
                        let _ = controller.input.end().await;
                        let _ = controller.input.signal("SIGKILL").await;
                        let _ = controller.input.bye().await;
                    }
                }
            })
            .await;
        });
}

#[test]
#[ignore = "launched in the scenario's private environment"]
fn recovery_scenario() {
    let root = PathBuf::from(env::var_os("FIXTURE_ROOT").unwrap());
    let binary = PathBuf::from(env::var_os("FIXTURE_BOX").unwrap());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let result =
                tokio::time::timeout(Duration::from_secs(20), scenario(root, binary)).await;
            result.expect("the interrupted turn didn't settle on its own");
        });
}

async fn scenario(root: PathBuf, binary: PathBuf) {
    let home = Home::new(root.clone()).unwrap();
    let runtime = Runtime::for_home(&home);
    let store = runtime.sessions().clone();
    let folder = root.join("agents/sessions").join(SESSION);
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("session.json"),
        json!({
            "id":SESSION,"projectID":"fixture","agent":"build",
            "location":{"directory":root},
            "model":{"providerID":"codex-cli","id":"one"},
            "time":{"created":1,"updated":1}
        })
        .to_string(),
    )
    .unwrap();
    let factories = HashMap::from([(
        AgentKind::Codex,
        Arc::new(CodexFactory::new(home, binary, None)) as Arc<dyn Factory>,
    )]);
    let (agents, failures) = ResidentAgents::start(runtime.clone(), factories)
        .await
        .unwrap();
    assert!(failures.is_empty(), "{failures:?}");
    let runs = SessionRuns::start(
        agents.clone(),
        store.clone(),
        root.clone(),
        ConfigLocation::Machine,
    );
    let mut events = runs.events();
    runs.prompt(
        SESSION.into(),
        Input::new(
            "msg_test00000001".into(),
            "Finish my work".into(),
            vec![],
            Delivery::Steer,
        ),
        None,
    )
    .await
    .unwrap();
    // Wait for the app-server to accept and begin the native turn.
    loop {
        let said = store
            .message_page(SESSION, None, 500, MessageOrder::OldestFirst)
            .await
            .unwrap()
            .is_some_and(|page| {
                page.messages
                    .iter()
                    .any(|row| row.to_string().contains("Working before restart"))
            });
        if root.join("accepted").exists() && runs.running().contains(SESSION) && said {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let old_pid = fs::read_to_string(root.join("accepted"))
        .unwrap()
        .parse::<u32>()
        .unwrap();
    let record = runtime
        .holders()
        .records()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.child == Some(old_pid))
        .expect("the fixture's own holder");
    let child = kuvo_os::process::ProcessIdentity::read(old_pid)
        .unwrap()
        .unwrap();
    if env::var("FIXTURE_KILL_HOLDER").unwrap() == "1" {
        // Lose the holder socket first. Its CLI might also have exited before
        // the next signal arrives; only signal the known child if it still lives.
        let holder = kuvo_os::process::ProcessIdentity::read(record.pid)
            .unwrap()
            .unwrap();
        kill(&holder);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    kill(&child);
    // No intervening Ended or Idle is allowed: only the completed logical turn.
    loop {
        match events.recv().await.unwrap() {
            InboxEvent::Ended {
                session,
                outcome,
                stopped,
                ..
            } if session == SESSION => {
                assert!(!stopped);
                assert!(matches!(outcome, Some(Outcome::Succeeded)), "{outcome:?}");
                break;
            }
            InboxEvent::Idle { session } if session == SESSION => {
                panic!("Idle before recovery finished")
            }
            _ => {}
        }
    }
    let resumed = fs::read_to_string(root.join("resumed")).unwrap();
    assert_ne!(resumed.parse::<u32>().unwrap(), old_pid);
    let rows = store
        .message_page(SESSION, None, 500, MessageOrder::OldestFirst)
        .await
        .unwrap()
        .unwrap()
        .messages;
    assert!(
        rows.iter()
            .any(|row| row.to_string().contains("Finished after restart")),
        "{rows:?}"
    );
    assert_eq!(
        rows.iter().filter(|row| row["type"] == "user").count(),
        1,
        "Recovery must not duplicate the user's message"
    );
    let _ = agents.roster().all()[0].agent.shutdown().await;
}

fn kill(process: &kuvo_os::process::ProcessIdentity) {
    use kuvo_os::process::ProcessState;
    if process.state() == ProcessState::Live {
        assert!(
            Command::new("/bin/kill")
                .args(["-KILL", &process.pid.to_string()])
                .status()
                .unwrap()
                .success()
                || process.state() == ProcessState::Stale
        );
    } else {
        assert_eq!(process.state(), ProcessState::Stale);
    }
}

#[test]
#[ignore = "stand-in app-server inside the holder"]
fn app_server_fixture() {
    let root = PathBuf::from(env::var_os("FIXTURE_ROOT").unwrap());
    let mut resumed = false;
    for line in std::io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let Some(id) = request.get("id") else {
            continue;
        };
        let result = match request["method"].as_str().unwrap() {
            "model/list" => json!({"data":[{"model":"one","isDefault":true}]}),
            "thread/start" => {
                assert!(
                    !root.join("accepted").exists(),
                    "Must resume the existing thread"
                );
                json!({"thread":{"id":"native-thread"}})
            }
            "thread/resume" => {
                assert_eq!(request["params"]["threadId"], "native-thread");
                resumed = true;
                fs::write(root.join("resumed"), std::process::id().to_string()).unwrap();
                json!({"thread":{"id":"native-thread"}})
            }
            "turn/start" => {
                assert_eq!(request["params"]["threadId"], "native-thread");
                println!(
                    "{}",
                    json!({"id":id,"result":{"turn":{"id":"native-turn"}}})
                );
                println!(
                    "{}",
                    json!({"method":"turn/started","params":{"threadId":"native-thread","turn":{"id":"native-turn","status":"inProgress"}}})
                );
                if resumed {
                    let text = request["params"]["input"].to_string().to_lowercase();
                    assert!(text.contains("interrupt"), "{text}");
                    println!(
                        "{}",
                        json!({"method":"item/completed","params":{
                            "threadId":"native-thread","turnId":"native-turn",
                            "item":{"type":"agentMessage","id":"answer","text":"Finished after restart"}
                        }})
                    );
                    println!(
                        "{}",
                        json!({"method":"turn/completed","params":{"threadId":"native-thread","turn":{"id":"native-turn","status":"completed"}}})
                    );
                } else {
                    println!(
                        "{}",
                        json!({"method":"item/completed","params":{
                            "threadId":"native-thread","turnId":"native-turn",
                            "item":{"type":"agentMessage","id":"before","text":"Working before restart"}
                        }})
                    );
                    std::io::stdout().flush().unwrap();
                    fs::write(root.join("accepted"), std::process::id().to_string()).unwrap();
                }
                std::io::stdout().flush().unwrap();
                continue;
            }
            _ => json!({}),
        };
        println!("{}", json!({"id":id,"result":result}));
        std::io::stdout().flush().unwrap();
    }
}

// Codex may give a request the number (and its turn the ID) an earlier one had. An answer belongs
// to the one it was given to.

#[test]
fn a_one_time_approval_is_not_given_to_another_command_after_codex_restarts() {
    ask_case("command", "once", "retry");
}

#[test]
fn an_approval_for_the_turn_is_not_given_to_another_command_after_codex_restarts() {
    ask_case("command", "always", "retry");
}

// (Its requests don't name their native turn.)
#[test]
fn an_answer_is_not_given_to_another_question_after_codex_restarts() {
    ask_case("question", "", "retry");
}

#[test]
fn a_one_time_approval_is_not_given_to_a_subagents_other_command_after_codex_restarts() {
    ask_case("child", "once", "retry");
}

#[test]
fn a_one_time_approval_is_not_given_to_another_command_by_the_next_resident() {
    ask_case("command", "once", "handover");
}

#[test]
fn an_approval_for_the_turn_is_not_given_to_another_command_by_the_next_resident() {
    ask_case("command", "always", "handover");
}

#[test]
fn an_answer_is_not_given_to_another_question_by_the_next_resident() {
    ask_case("question", "", "handover");
}

#[test]
fn the_same_ask_from_the_same_holder_keeps_its_answer_and_its_number_used_again_does_not() {
    ask_case("command", "once", "replay");
}

fn ask_case(kind: &str, reply: &str, path: &str) {
    // (The resident making way is still waiting to start Codex again, however slow the computer.)
    let wait = if path == "handover" { "600000" } else { "1" };
    run(
        "ask_scenario",
        "asking_app_server",
        &[
            ("ASK_KIND", kind),
            ("ASK_REPLY", reply),
            ("ASK_PATH", path),
            ("KUVO_TEST_RETRY_MS", wait),
        ],
    );
}

const COMMANDS: [&str; 2] = ["git status", "rm notes.txt"];
const QUESTIONS: [&str; 2] = ["Which colour?", "Delete everything?"];

struct Resident {
    agents: ResidentAgents,
    runtime: Runtime,
    store: SessionStore,
    runs: SessionRuns,
}

impl Resident {
    async fn start(root: &Path, binary: &Path, handover: Option<Handover>) -> Self {
        let home = Home::new(root.to_owned()).unwrap();
        let runtime = Runtime::for_home(&home);
        let store = runtime.sessions().clone();
        let factories = HashMap::from([(
            AgentKind::Codex,
            Arc::new(CodexFactory::new(home, binary.to_owned(), None)) as Arc<dyn Factory>,
        )]);
        let (agents, failures) = ResidentAgents::start(runtime.clone(), factories)
            .await
            .unwrap();
        assert!(failures.is_empty(), "{failures:?}");
        let runs = SessionRuns::start_after(
            agents.clone(),
            store.clone(),
            root.to_owned(),
            ConfigLocation::Machine,
            Update {
                adopted: agents.adopted_turns().to_vec(),
                handover,
            },
        );
        Self {
            agents,
            runtime,
            store,
            runs,
        }
    }

    /// The one ask waiting, and its words.
    async fn asked(&self) -> (AskKey, PendingAsk, String) {
        let mut pending = self.runs.asks().pending();
        let asks = BTreeMap::<AskKey, PendingAsk>::clone(
            &pending.wait_for(|asks| !asks.is_empty()).await.unwrap(),
        );
        assert_eq!(asks.len(), 1);
        let (key, asked) = asks.into_iter().next().unwrap();
        let words = match &asked.ask {
            Ask::Permission(ask) => ask.resources.join(" "),
            Ask::Question(ask) => ask.fields[0].description.clone().unwrap(),
        };
        (key, asked, words)
    }

    /// Makes way for the next, as the box does.
    async fn makes_way(&self) -> Handover {
        let held = self.runtime.held_sessions().await.unwrap();
        let handover = self.runs.hand_over(held).await.unwrap();
        let failures = self.agents.prepare_replacement().await;
        assert!(failures.is_empty(), "{failures:?}");
        handover
    }
}

#[test]
#[ignore = "launched in the scenario's private environment"]
fn ask_scenario() {
    let root = PathBuf::from(env::var_os("FIXTURE_ROOT").unwrap());
    let binary = PathBuf::from(env::var_os("FIXTURE_BOX").unwrap());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(20), asks_twice(root, binary))
                .await
                .expect("the second ask wasn't put to you, or the turn didn't end");
        });
}

async fn asks_twice(root: PathBuf, binary: PathBuf) {
    let path = env::var("ASK_PATH").unwrap();
    let question = env::var("ASK_KIND").unwrap() == "question";
    let words = if question { QUESTIONS } else { COMMANDS };
    let sessions = root.join("agents/sessions");
    fs::create_dir_all(sessions.join(SESSION)).unwrap();
    fs::write(
        sessions.join(SESSION).join("session.json"),
        json!({
            "id":SESSION,"projectID":"fixture","agent":"build",
            "location":{"directory":root},
            "model":{"providerID":"codex-cli","id":"one"},
            "permissions":[{"action":"shell","resource":"*","effect":"ask"}],
            "time":{"created":1,"updated":1}
        })
        .to_string(),
    )
    .unwrap();
    let mut resident = Resident::start(&root, &binary, None).await;
    let message = Input::new(
        "msg_test00000001".into(),
        "Finish my work".into(),
        vec![],
        Delivery::Steer,
    );
    resident
        .runs
        .prompt(SESSION.into(), message, None)
        .await
        .unwrap();
    let (first, asked, said) = resident.asked().await;
    assert_eq!(said, words[0]);
    let yes = match env::var("ASK_REPLY").unwrap().as_str() {
        "always" => Reply::Permission(Decision::Always),
        "once" => Reply::Permission(Decision::Once),
        _ => Reply::Question(submitted("blue")),
    };
    let _before = match path.as_str() {
        "replay" => {
            let handover = resident.makes_way().await;
            assert!(handover.retries.is_empty());
            // You answered, and the resident went before Codex heard: what's saved is all there is.
            let book = LiveAsks::start_with(Some(sessions.clone()));
            let turn = book.for_turn(first.session.clone(), first.turn.clone());
            let Ask::Permission(ask) = asked.ask else {
                panic!("expected a command to approve");
            };
            let waiting = tokio::spawn(async move { turn.permission(ask).await });
            book.pending()
                .wait_for(|asks| asks.contains_key(&first))
                .await
                .unwrap();
            book.reply(first.clone(), yes).await.unwrap();
            assert_eq!(waiting.await.unwrap().unwrap(), Decision::Once);
            assert!(answers(&root).is_empty());
            let next = Resident::start(&root, &binary, Some(handover)).await;
            Some(std::mem::replace(&mut resident, next))
        }
        "handover" => {
            resident.runs.asks().reply(first.clone(), yes).await.unwrap();
            // (Its exit is saved: the turn waits to start Codex again.)
            loop {
                let page = resident
                    .store
                    .message_page(SESSION, None, 500, MessageOrder::OldestFirst)
                    .await
                    .unwrap()
                    .unwrap();
                if page
                    .messages
                    .iter()
                    .any(|row| row["metadata"]["kuvo"]["nativeAttempt"] == true)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let handover = resident.makes_way().await;
            assert!(handover.retries.contains_key(SESSION));
            let next = Resident::start(&root, &binary, Some(handover)).await;
            Some(std::mem::replace(&mut resident, next))
        }
        _ => {
            resident.runs.asks().reply(first.clone(), yes).await.unwrap();
            None
        }
    };
    let mut events = resident.runs.events();
    let (second, _, said) = resident.asked().await;
    assert_eq!(said, words[1]);
    assert_ne!(second, first);
    // Codex has heard the one answer, to what it was given for.
    let heard = answers(&root);
    assert_eq!(heard.len(), 1, "{heard:?}");
    assert_eq!(heard[0]["asked"], words[0]);
    let no = if question {
        Reply::Question(submitted("no"))
    } else {
        assert_eq!(heard[0]["result"]["decision"], "accept");
        Reply::Permission(Decision::Reject)
    };
    resident.runs.asks().reply(second, no).await.unwrap();
    loop {
        if let InboxEvent::Ended {
            session, outcome, ..
        } = events.recv().await.unwrap()
            && session == SESSION
        {
            assert!(matches!(outcome, Some(Outcome::Succeeded)), "{outcome:?}");
            break;
        }
    }
    let heard = answers(&root);
    assert_eq!(heard.len(), 2, "{heard:?}");
    assert_eq!(heard[1]["asked"], words[1]);
    if question {
        assert_eq!(heard[0]["result"]["answers"]["q"]["answers"], json!(["blue"]));
        assert_eq!(heard[1]["result"]["answers"]["q"]["answers"], json!(["no"]));
    } else {
        assert_eq!(heard[1]["result"]["decision"], "decline");
    }
    let _ = resident.agents.roster().all()[0].agent.shutdown().await;
}

fn submitted(words: &str) -> Answer {
    Answer::Submitted(json!({"q":words}).as_object().unwrap().clone())
}

/// What Codex heard to its requests, in order.
fn answers(root: &Path) -> Vec<Value> {
    fs::read_to_string(root.join("answers"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Every process numbers its requests from 0, and names its turn as the one before did.
#[test]
#[ignore = "stand-in app-server inside the holder"]
fn asking_app_server() {
    let root = PathBuf::from(env::var_os("FIXTURE_ROOT").unwrap());
    let kind = env::var("ASK_KIND").unwrap();
    let replay = env::var("ASK_PATH").unwrap() == "replay";
    let say = |message: Value| {
        println!("{message}");
        std::io::stdout().flush().unwrap();
    };
    let ask = |which: usize| {
        let (method, params) = match kind.as_str() {
            "question" => (
                "item/tool/requestUserInput",
                json!({"threadId":"native-thread","itemId":"item","questions":[
                    {"id":"q","header":"Question","question":QUESTIONS[which]}
                ]}),
            ),
            "child" => (
                "item/commandExecution/requestApproval",
                json!({"threadId":"child-thread","turnId":"child-turn","itemId":"item",
                    "command":COMMANDS[which]}),
            ),
            _ => (
                "item/commandExecution/requestApproval",
                json!({"threadId":"native-thread","turnId":"native-turn","itemId":"item",
                    "command":COMMANDS[which]}),
            ),
        };
        say(json!({"id":0,"method":method,"params":params}));
    };
    let mut which = 0;
    for line in std::io::stdin().lock().lines() {
        let message: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let Some(id) = message.get("id") else {
            continue;
        };
        let Some(method) = message["method"].as_str() else {
            assert_eq!(*id, 0);
            let words = if kind == "question" {
                QUESTIONS[which]
            } else {
                COMMANDS[which]
            };
            let mut file = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(root.join("answers"))
                .unwrap();
            writeln!(file, "{}", json!({"asked":words,"result":message["result"]})).unwrap();
            if which == 0 && replay {
                which = 1;
                ask(which);
                continue;
            }
            if which == 0 {
                std::process::exit(1);
            }
            say(json!({"method":"item/completed","params":{
                "threadId":"native-thread","turnId":"native-turn",
                "item":{"type":"agentMessage","id":"answer","text":"Finished"}
            }}));
            say(json!({"method":"turn/completed","params":{"threadId":"native-thread",
                "turn":{"id":"native-turn","status":"completed"}}}));
            continue;
        };
        let result = match method {
            "model/list" => json!({"data":[{"model":"one","isDefault":true}]}),
            "thread/start" | "thread/resume" => json!({"thread":{"id":"native-thread"}}),
            "turn/start" => {
                say(json!({"id":id,"result":{"turn":{"id":"native-turn"}}}));
                say(json!({"method":"turn/started","params":{"threadId":"native-thread",
                    "turn":{"id":"native-turn","status":"inProgress"}}}));
                if kind == "child" && !root.join("spawned").exists() {
                    // It starts a subagent, and goes: the same one asks in the next two processes.
                    fs::write(root.join("spawned"), "").unwrap();
                    say(json!({"method":"item/started","params":{
                        "threadId":"native-thread","turnId":"native-turn",
                        "item":{"type":"collabAgentToolCall","id":"spawn","tool":"spawnAgent",
                            "status":"inProgress","prompt":"Look around"}
                    }}));
                    say(json!({"method":"thread/started","params":{"thread":{"id":"child-thread",
                        "source":{"subAgent":{"thread_spawn":{"parent_thread_id":"native-thread"}}}
                    }}}));
                    std::process::exit(1);
                }
                if kind == "child" {
                    say(json!({"method":"turn/started","params":{"threadId":"child-thread",
                        "turn":{"id":"child-turn","status":"inProgress"}}}));
                }
                which = usize::from(!answers(&root).is_empty());
                ask(which);
                continue;
            }
            _ => json!({}),
        };
        say(json!({"id":id,"result":result}));
    }
}
