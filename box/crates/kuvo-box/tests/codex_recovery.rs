//! Real resident, Codex adapter and holder; the test binary is the app-server.
#![cfg(unix)]

use kuvo_agents::{
    accounts::AgentKind,
    codex::CodexFactory,
    inbox::{Delivery, InboxEvent, Input},
    permissions::ConfigLocation,
    resident::ResidentAgents,
    roster::Factory,
    runtime::Runtime,
    session::Outcome,
    session_runs::SessionRuns,
    session_store::MessageOrder,
};
use kuvo_store::home::Home;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    env, fs,
    io::{BufRead, Write},
    path::PathBuf,
    process::Command,
    sync::Arc,
    time::Duration,
};

#[path = "support/asks_twice.rs"]
mod asks_twice;

use asks_twice::{Asking, answers, hears, prompted, run};

const AUTH: (&str, &str) = (".codex/auth.json", r#"{"OPENAI_API_KEY":"test-only"}"#);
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
        ("codex", "app_server_fixture"),
        &[AUTH],
        &[("FIXTURE_KILL_HOLDER", if kill_holder { "1" } else { "0" })],
    );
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
    ask_case("question", "yes", "retry");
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
    ask_case("question", "yes", "handover");
}

#[test]
fn the_same_ask_from_the_same_holder_keeps_its_answer_and_its_number_used_again_does_not() {
    ask_case("command", "once", "replay");
}

#[test]
fn an_approval_given_while_the_connection_is_gone_reaches_the_same_codex_once() {
    ask_case("command", "once", "drop");
}

fn ask_case(kind: &str, reply: &str, path: &str) {
    asks_twice::ask_case(
        "ask_scenario",
        ("codex", "asking_app_server"),
        &[AUTH],
        [kind, reply, path],
    );
}

const COMMANDS: [&str; 2] = ["git status", "rm notes.txt"];
const QUESTIONS: [&str; 2] = ["Which colour?", "Delete everything?"];

#[test]
#[ignore = "launched in the scenario's private environment"]
fn ask_scenario() {
    let question = env::var("ASK_KIND").unwrap() == "question";
    let words = if question { QUESTIONS } else { COMMANDS };
    let asking = Asking {
        kind: AgentKind::Codex,
        provider: "codex-cli",
        action: "shell",
        factory: |home, binary| Arc::new(CodexFactory::new(home, binary, None)) as Arc<dyn Factory>,
    };
    let [first, second] = asks_twice::asks_twice(asking, words.map(String::from)).map(|it| it.1);
    if question {
        for response in [first, second] {
            let status = response["answers"]["q"]["answers"][0].as_str().unwrap();
            assert!(!matches!(status, "yes" | "no"));
        }
    } else {
        assert_eq!(first["decision"], "accept");
        assert_eq!(second["decision"], "decline");
    }
}

/// Every process numbers its requests from 0, and names its turn as the one before did.
#[test]
#[ignore = "stand-in app-server inside the holder"]
fn asking_app_server() {
    let root = PathBuf::from(env::var_os("FIXTURE_ROOT").unwrap());
    let kind = env::var("ASK_KIND").unwrap();
    let goes_on = matches!(env::var("ASK_PATH").unwrap().as_str(), "replay" | "drop");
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
            hears(&root, words, &message);
            if which == 0 && goes_on {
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
                prompted(&root);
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
