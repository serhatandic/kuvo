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
            "#!/bin/sh\nexec '{}' --exact app_server_fixture --ignored --nocapture --quiet\n",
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
        .env("FIXTURE_KILL_HOLDER", if kill_holder { "1" } else { "0" })
        .env("FIXTURE_BOX", env!("CARGO_BIN_EXE_kuvo-box"))
        .args(["--exact", "recovery_scenario", "--ignored", "--nocapture"])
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
