//! The resident adapter and two runtimes share a real Rust holder and a recorded CLI protocol.

#[cfg(unix)]
#[path = "../../../test/program.rs"]
mod test_program;

use std::{
    collections::HashMap,
    env, fs, io,
    io::{BufRead, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use kuvo_agents::{
    accounts::AgentKind,
    claude::ClaudeFactory,
    roster::{Agent, Factory, Roster},
    runtime::{AdapterCall, Runtime},
    session::{
        Answer, Decision, Delivery, EventEnvelope, ModelRef, Outcome, PermissionAsk,
        PermissionMode, PermissionReply, Preflight, Prompt, QuestionAsk, SessionContext, Steer,
        SteerReceipt, ToolState, TurnEvent, TurnInput, TurnKind, TurnSink, VendorState,
    },
};
use kuvo_store::home::Home;
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};

const INITIAL: &str = "e84dbe6c-64ec-4fbf-aafa-b1ec9db07891";
const CLEARED: &str = "ee376aaf-ec88-40f9-bb24-f292f6e6ad0d";
const SESSION: &str = "ses_claude_holder";
const GATHER: Duration = Duration::from_secs(8);

#[test]
fn claude_reconnects_with_the_same_pids_and_answers_an_open_ask_once() {
    run_fixture("reconnect");
}

#[test]
fn a_slow_steer_is_answered_in_the_same_running_turn() {
    run_fixture("slow-steer");
}

/// The turn goes on with a message that reached Claude just as it answered: a call of it that says
/// nothing for longer than a missed message is waited for isn't the turn's end (#7088).
#[test]
fn a_long_call_after_a_steer_taken_late_does_not_end_the_turn() {
    run_fixture("quiet-call");
}

#[test]
fn an_old_result_without_message_uuids_does_not_end_the_next_prompt() {
    run_fixture("own-result");
}

#[test]
fn a_prior_result_also_stays_separate_across_replacement() {
    run_fixture("own-result-handover");
}

#[test]
fn a_background_subagent_asking_after_a_reply_begins_no_turn_of_its_own() {
    run_fixture("state-after-result");
}

#[test]
fn a_decision_being_answered_reaches_claude_before_replacement() {
    run_fixture("drain-ask");
}

#[test]
fn a_skill_removed_in_marketplace_is_turned_off_in_claude_code_and_back_on_once_restored() {
    run_fixture("removed-skills");
}

#[test]
fn claude_carries_on_after_a_background_command_finishes() {
    run_private("run_claude_background");
}

#[test]
fn failed_background_completion_does_not_wait_for_routine_gathering() {
    run_private_case("run_claude_background", Some("failed-completion"));
}

#[test]
fn claude_carries_on_automatically_after_a_background_subagent_finishes() {
    run_private("run_claude_background_native");
}

#[test]
fn claude_carries_on_after_background_completion_during_handover() {
    run_private("run_claude_background_handover");
}

#[test]
fn claude_carries_on_for_each_background_completion() {
    run_private("run_claude_multiple_background");
}

#[test]
fn two_fallback_completions_gather_once_across_holder_replacement_and_user_input() {
    run_private("run_claude_gathered_background");
}

#[test]
fn background_native_delivery_overtaking_admission_survives_holder_replacement() {
    run_private_case("run_claude_gathered_background", Some("late-native"));
}

#[test]
fn a_late_task_end_after_replacement_begins_no_second_turn() {
    run_private("run_claude_late_task_end");
}

#[test]
fn a_late_task_end_after_stop_and_replacement_begins_no_turn() {
    run_private_case("run_claude_late_task_end", Some("stopped"));
}

#[test]
fn a_native_turn_starting_after_its_notice_joined_a_message_loses_nothing() {
    run_private("run_claude_native_after_merge");
}

#[cfg(unix)]
#[test]
fn claude_recovers_after_native_process_dies() {
    run_private("run_claude_recovery");
}

#[test]
fn claude_keeps_a_failures_error_and_a_long_success_as_it_was() {
    run_fixture("long-output");
}

fn run_fixture(case: &str) {
    run_private_case("run_claude_adapter", Some(case));
}

fn run_private(test: &str) {
    run_private_case(test, None);
}

fn run_private_case(test: &str, case: Option<&str>) {
    #[cfg(unix)]
    let root = tempfile::Builder::new()
        .prefix("kc-")
        .tempdir_in("/tmp")
        .unwrap();
    #[cfg(windows)]
    let root = tempfile::Builder::new().prefix("kc-").tempdir().unwrap();
    let bin = root.path().join("bin");
    fs::create_dir(&bin).unwrap();
    // A notice told to wait goes along with the next ordinary message.
    write_launcher(
        &bin,
        if test == "run_claude_native_after_merge" {
            "DEFER"
        } else {
            "WAKE"
        },
    );
    #[cfg(windows)]
    kuvo_store::files::write_atomic(
        &root.path().join("run/socket.key"),
        "ab".repeat(32).as_bytes(),
    )
    .unwrap();

    let mut process = Command::new(env::current_exe().unwrap());
    process.env_clear();
    for name in ["SystemRoot", "WINDIR"] {
        if let Some(value) = env::var_os(name) {
            process.env(name, value);
        }
    }
    for name in ["HOME", "USERPROFILE", "TMPDIR", "TEMP", "TMP"] {
        process.env(name, root.path());
    }
    let binary = env::var_os("KUVO_CLAUDE_TEST_BOX")
        .map_or_else(
            || PathBuf::from(env!("CARGO_BIN_EXE_kuvo-box")),
            PathBuf::from,
        )
        .canonicalize()
        .unwrap();
    if let Some(case) = case {
        process.env("CLAUDE_FIXTURE_CASE", case);
    }
    let output = process
        .env("CLAUDE_FIXTURE_BINARY", binary)
        .env("PATH", bin)
        .env("KUVO_TEST_PATH_ONLY", "1")
        .env("KUVO_TEST_VAULT_STORE", "1")
        .env(
            "KUVO_TEST_ROUTINE_GATHER_MS",
            if matches!(
                test,
                "run_claude_gathered_background" | "run_claude_native_after_merge"
            ) {
                GATHER.as_millis().to_string()
            } else {
                "200".into()
            },
        )
        .env("KUVO_SANDBOX", "off")
        .env("CLAUDE_FIXTURE_ROOT", root.path())
        .args(["--exact", test, "--ignored", "--nocapture"])
        .output()
        .unwrap();
    if !output.status.success() {
        stop_fixture_holders(root.path());
    }
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn stop_fixture_holders(root: &Path) {
    let home = Home::new(root.to_owned()).unwrap();
    let holders = kuvo_agents::hold::Directory::for_home(&home);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let _ = tokio::time::timeout(Duration::from_secs(5), async {
            for record in holders.records().await.unwrap_or_default() {
                if let Ok(mut controller) = holders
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

fn write_launcher(bin: &Path, verdict: &str) {
    let program = env::current_exe().unwrap();
    let args = "--exact claude_wire_fixture --ignored --nocapture";
    // `claude auth status`: signed in, as Claude Code says even after a run's sign-in was refused.
    let status = r#"{"loggedIn":true,"authMethod":"claude.ai"}"#;
    let verdict = format!(r#"{{"subtype":"success","result":"{verdict}"}}"#);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = bin.join("claude");
        test_program::write(
            &file,
            format!(
                "#!/bin/sh\nif [ \"$1\" = auth ]; then echo '{status}'; exit 0; fi\nif [ \"$1\" = --print ] && [ \"$3\" = json ]; then /bin/cat >/dev/null; echo '{verdict}'; exit 0; fi\nexec '{}' {args} -- \"$@\"\n",
                program.display().to_string().replace('\'', "'\\''")
            ),
        )
        .unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
    }
    #[cfg(windows)]
    fs::write(
        bin.join("claude.cmd"),
        format!(
            "@if \"%~1\"==\"auth\" (echo {status}& exit /b 0)\r\n@if \"%~1\"==\"--print\" if \"%~3\"==\"json\" (echo {verdict}& exit /b 0)\r\n@\"{}\" {args} -- %*\r\n",
            program.display()
        ),
    )
    .unwrap();
}

#[test]
#[ignore = "Runs in a private environment with the local Claude fixture"]
fn run_claude_adapter() {
    let root = PathBuf::from(env::var_os("CLAUDE_FIXTURE_ROOT").expect("private test home"));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let case = env::var("CLAUDE_FIXTURE_CASE").unwrap();
        // (It moves its clock on ten minutes itself.)
        let most = Duration::from_secs(if case == "quiet-call" { 3600 } else { 40 });
        tokio::time::timeout(most, async {
            match case.as_str() {
                "reconnect" => scenario(root).await,
                "slow-steer" => slow_steer(root).await,
                "quiet-call" => quiet_call(root).await,
                "own-result" => own_result(root, false).await,
                "own-result-handover" => own_result(root, true).await,
                "drain-ask" => drain_ask(root).await,
                "removed-skills" => removed_skills(root).await,
                "long-output" => long_output(root).await,
                "state-after-result" => state_after_result(root).await,
                _ => panic!("unexpected fixture case"),
            }
        })
        .await
        .unwrap();
    });
}

#[test]
#[ignore = "Runs in a private environment with the local Claude fixture"]
fn run_claude_background() {
    run_background(false, false);
}

#[test]
#[ignore = "Runs in a private environment with the local Claude fixture"]
fn run_claude_background_native() {
    run_background(true, false);
}

#[test]
#[ignore = "Runs in a private environment with the local Claude fixture"]
fn run_claude_background_handover() {
    run_background(true, true);
}

fn run_background(native: bool, handover: bool) {
    let root = PathBuf::from(env::var_os("CLAUDE_FIXTURE_ROOT").expect("private test home"));
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(
                Duration::from_secs(25),
                background_scenario(root, native, handover),
            )
            .await
            .expect("Claude's background completion did not settle on its own");
        });
}

async fn resident_fixture(
    root: &Path,
) -> (
    Runtime,
    kuvo_agents::resident::ResidentAgents,
    kuvo_agents::session_runs::SessionRuns,
) {
    // The public session runner checks Claude's local sign-in before starting a holder. Keep
    // the stand-in's entirely synthetic account in this scenario's private home.
    fs::create_dir_all(root.join(".claude")).unwrap();
    fs::write(
        root.join(".claude.json"),
        json!({"oauthAccount":{"accountUuid":"A-0","organizationUuid":"O-1"}}).to_string(),
    )
    .unwrap();
    fs::write(root.join(".claude/.credentials.json"), "{}").unwrap();
    let folder = root.join("agents/sessions").join(SESSION);
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("session.json"),
        json!({
            "id": SESSION, "projectID": "fixture", "agent": "build",
            "location": {"directory": root},
            "model": {"providerID": "claude-code", "id": "haiku"},
            "time": {"created": 1, "updated": 1}
        })
        .to_string(),
    )
    .unwrap();
    open_resident(root).await
}

async fn open_resident(
    root: &Path,
) -> (
    Runtime,
    kuvo_agents::resident::ResidentAgents,
    kuvo_agents::session_runs::SessionRuns,
) {
    use kuvo_agents::{
        permissions::ConfigLocation, resident::ResidentAgents, session_runs::SessionRuns,
    };
    let home = Home::new(root.to_owned()).unwrap();
    let runtime = Runtime::for_home(&home);
    let store = runtime.sessions().clone();
    let factories = HashMap::from([(
        AgentKind::Claude,
        Arc::new(ClaudeFactory::new(
            home,
            PathBuf::from(env::var_os("CLAUDE_FIXTURE_BINARY").unwrap()),
        )) as Arc<dyn Factory>,
    )]);
    let (agents, failures) = ResidentAgents::start(runtime.clone(), factories)
        .await
        .unwrap();
    assert!(failures.is_empty(), "{failures:?}");
    let account = agents.roster().all()[0]
        .agent
        .probe_account()
        .await
        .unwrap();
    assert!(
        account.installed && account.signed_in,
        "Claude fixture is not signed in: {account:?}"
    );
    let runs = SessionRuns::start(
        agents.clone(),
        store.clone(),
        root.to_owned(),
        ConfigLocation::Machine,
    );
    (runtime, agents, runs)
}

async fn background_scenario(root: PathBuf, native: bool, handover: bool) {
    use kuvo_agents::{
        inbox::{Delivery, InboxEvent, Input},
        session_store::MessageOrder,
    };
    let (mut runtime, mut agents, mut runs) = resident_fixture(&root).await;
    let mut store = runtime.sessions().clone();
    let mut events = runs.events();
    let failed = env::var("CLAUDE_FIXTURE_CASE").as_deref() == Ok("failed-completion");
    if failed {
        fs::write(root.join("failed-completion"), "yes").unwrap();
    }
    if handover {
        fs::write(root.join("handover-mode"), "yes").unwrap();
    }
    let words = if native {
        "wait for a background subagent"
    } else {
        "wait for a background command"
    };
    runs.prompt(
        SESSION.into(),
        Input::new(
            "msg_wait00000001".into(),
            words.into(),
            vec![],
            Delivery::Steer,
        ),
        None,
    )
    .await
    .unwrap();
    let mut changed = store.background().changes();
    if !native {
        while !store
            .background()
            .work(false)
            .get(SESSION)
            .is_some_and(|work| work.commands.len() == 1)
        {
            tokio::select! {
                _ = changed.changed() => {},
                event = events.recv() => match event.unwrap() {
                    InboxEvent::Idle { session } | InboxEvent::Ended { session, .. } if session == SESSION => {
                        panic!("Initial Claude command turn ended before starting its background task");
                    }
                    _ => {}
                }
            }
        }
        fs::write(root.join("task-done"), "done").unwrap();
    }
    loop {
        tokio::select! {
            biased;
            _ = changed.changed(), if !native => {
                assert!(store.background().work(false).contains_key(SESSION), "a task disappearing before its first result must not release the conversation");
                fs::write(root.join("allow-task-notification"), "ready").unwrap();
            },
            event = events.recv() => match event.unwrap() {
                InboxEvent::Ended { session, outcome, stopped, .. } if session == SESSION => {
                    assert!(!stopped && matches!(outcome, Some(Outcome::Succeeded)), "{outcome:?}");
                    break;
                }
                InboxEvent::Idle { session } if session == SESSION => panic!("Initial Claude turn became idle without an outcome"),
                _ => {}
            }
        }
    }
    let work = store.background().work(false);
    if native {
        assert_eq!(work[SESSION].subagents.len(), 1);
        if handover {
            let before = runtime
                .holders()
                .records()
                .await
                .unwrap()
                .into_iter()
                .find(|record| record.child.is_some())
                .unwrap();
            runs.hand_over(Default::default()).await.unwrap();
            assert!(agents.prepare_replacement().await.is_empty());
            // Complete after the old resident checkpoint, before the new one attaches.
            fs::write(root.join("task-done"), "done").unwrap();
            let journal = root
                .join("run/agents/hold")
                .join(format!("{}.journal", before.id));
            while !fs::read_to_string(&journal)
                .is_ok_and(|text| text.contains("fixture task completed"))
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            (runtime, agents, runs) = open_resident(&root).await;
            store = runtime.sessions().clone();
            changed = store.background().changes();
            events = runs.events();
            let after = runtime
                .holders()
                .records()
                .await
                .unwrap()
                .into_iter()
                .find(|record| record.child.is_some())
                .unwrap();
            assert_eq!((after.pid, after.child), (before.pid, before.child));
            assert_ne!(after.generation, before.generation);
            fs::write(root.join("handover-attached"), "yes").unwrap();
        } else {
            fs::write(root.join("task-done"), "done").unwrap();
        }
    } else {
        assert!(
            work.contains_key(SESSION),
            "the completed command must still hold the conversation"
        );
    }
    // No background change may leave the conversation unaccounted for while the next turn starts.
    loop {
        tokio::select! {
            biased;
            _ = changed.changed() => assert!(store.background().work(false).contains_key(SESSION), "a completed task must hold the conversation open until its next turn"),
            event = events.recv() => match event.unwrap() {
                InboxEvent::Started { session, .. } if session == SESSION => break,
                InboxEvent::Enqueued { session, input } if failed && session == SESSION
                    && input.metadata.as_ref().is_some_and(|m| m["kuvo"]["nativeCompletion"] == true) => {
                    panic!("a failed completion must not wait in the routine inbox");
                }
                _ => {}
            }
        }
    }
    assert!(store.background().work(false).contains_key(SESSION));
    if native {
        // The native follow-up's state frame was processed before its first model token. A slow
        // model must not cause a duplicate fallback; advance the clock past the grace period.
        while !root.join("native-running-ack").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(6)).await;
        tokio::time::resume();
        fs::write(root.join("native-assistant-go"), "go").unwrap();
    }
    // The stand-in does not end its new turn until the test has observed the hold.
    fs::write(root.join("finish-notification"), "done").unwrap();
    loop {
        if let InboxEvent::Ended {
            session,
            outcome,
            stopped,
            ..
        } = events.recv().await.unwrap()
            && session == SESSION
        {
            assert!(
                !stopped && matches!(outcome, Some(Outcome::Succeeded)),
                "{outcome:?}"
            );
            break;
        }
    }
    assert!(!store.background().work(false).contains_key(SESSION));
    let rows = store
        .message_page(SESSION, None, 500, MessageOrder::OldestFirst)
        .await
        .unwrap()
        .unwrap()
        .messages;
    assert!(
        rows.iter()
            .any(|row| row.to_string().contains("background notification received")),
        "{rows:?}"
    );
    assert!(!root.join("duplicate-notification").exists());
    if failed {
        assert!(
            !rows
                .iter()
                .any(|row| row["metadata"]["kuvo"]["nativeCompletion"] == true)
        );
    }
    agents.roster().all()[0].agent.shutdown().await.unwrap();
}

#[test]
#[ignore = "Runs in a private environment with the local Claude fixture"]
fn run_claude_multiple_background() {
    let root = PathBuf::from(env::var_os("CLAUDE_FIXTURE_ROOT").expect("private test home"));
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(30), multiple_background_scenario(root))
                .await
                .expect("Claude did not handle both background completions")
        });
}

async fn multiple_background_scenario(root: PathBuf) {
    use kuvo_agents::{
        inbox::{Delivery, InboxEvent, Input},
        session_store::MessageOrder,
    };
    let (runtime, agents, runs) = resident_fixture(&root).await;
    let store = runtime.sessions();
    let mut events = runs.events();
    runs.prompt(
        SESSION.into(),
        Input::new(
            "msg_wait00000002".into(),
            "wait for two background commands".into(),
            vec![],
            Delivery::Steer,
        ),
        None,
    )
    .await
    .unwrap();
    async fn ended(events: &mut tokio::sync::broadcast::Receiver<InboxEvent>) {
        loop {
            if let InboxEvent::Ended {
                session,
                outcome,
                stopped,
                ..
            } = events.recv().await.unwrap()
                && session == SESSION
            {
                assert!(
                    !stopped && matches!(outcome, Some(Outcome::Succeeded)),
                    "{outcome:?}"
                );
                return;
            }
        }
    }
    ended(&mut events).await;
    assert_eq!(store.background().work(false)[SESSION].commands.len(), 2);
    fs::write(root.join("task-done"), "done").unwrap();
    // Claude starts task B's native turn while A's notification is waiting for a fallback.
    loop {
        if let InboxEvent::Started { session, .. } = events.recv().await.unwrap()
            && session == SESSION
        {
            break;
        }
    }
    assert!(store.background().work(false).contains_key(SESSION));
    fs::write(root.join("finish-native-B"), "done").unwrap();
    ended(&mut events).await;
    assert!(
        store.background().work(false).contains_key(SESSION),
        "task B's result must not finish task A's pending completion"
    );
    runs.prompt(
        SESSION.into(),
        Input::new(
            "msg_race00000001".into(),
            "user message while results gather".into(),
            vec![],
            Delivery::Steer,
        ),
        None,
    )
    .await
    .unwrap();
    ended(&mut events).await;
    assert!(
        store.background().work(false).contains_key(SESSION),
        "the user turn did not take A"
    );
    ended(&mut events).await;
    assert!(!store.background().work(false).contains_key(SESSION));
    let rows = store
        .message_page(SESSION, None, 500, MessageOrder::OldestFirst)
        .await
        .unwrap()
        .unwrap()
        .messages;
    assert!(
        rows.iter()
            .any(|row| row.to_string().contains("native task B handled")),
        "{rows:?}"
    );
    assert!(
        rows.iter()
            .any(|row| row.to_string().contains("fallback task A handled")),
        "{rows:?}"
    );
    let notices: Vec<_> = rows
        .iter()
        .filter(|row| row.to_string().contains("fixture task A completed"))
        .collect();
    assert_eq!(
        notices.len(),
        1,
        "A must reach the conversation exactly once"
    );
    assert!(
        notices[0]
            .pointer("/metadata/kuvo/routineAt")
            .and_then(Value::as_u64)
            .is_some(),
        "A's fallback must go through the routine inbox, not a separate native prompt"
    );
    assert!(
        !notices[0].to_string().contains("fixture task B completed"),
        "B already had its native turn"
    );

    agents.roster().all()[0].agent.shutdown().await.unwrap();
}

#[test]
#[ignore = "Runs in a private environment with the local Claude fixture"]
fn run_claude_gathered_background() {
    let root = PathBuf::from(env::var_os("CLAUDE_FIXTURE_ROOT").expect("private test home"));
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(40), gathered_background_scenario(root))
                .await
                .expect("background results did not gather across replacement");
        });
}

async fn gathered_background_scenario(root: PathBuf) {
    use kuvo_agents::{
        inbox::{Delivery, InboxEvent, Input},
        session_store::MessageOrder,
    };
    let (runtime, agents, runs) = resident_fixture(&root).await;
    let store = runtime.sessions();
    let mut events = runs.events();
    let late_native = env::var("CLAUDE_FIXTURE_CASE").as_deref() == Ok("late-native");
    if late_native {
        fs::write(root.join("native-after-admission"), "yes").unwrap();
    }
    runs.prompt(
        SESSION.into(),
        Input::new(
            "msg_gather00000001".into(),
            "wait for two fallback commands".into(),
            vec![],
            Delivery::Steer,
        ),
        None,
    )
    .await
    .unwrap();
    async fn ended(events: &mut tokio::sync::broadcast::Receiver<InboxEvent>) {
        loop {
            if let InboxEvent::Ended {
                session,
                outcome,
                stopped,
                ..
            } = events.recv().await.unwrap()
                && session == SESSION
            {
                assert!(
                    !stopped && matches!(outcome, Some(Outcome::Succeeded)),
                    "{outcome:?}"
                );
                break;
            }
        }
    }
    ended(&mut events).await;
    fs::write(root.join("task-done"), "done").unwrap();
    let pending = loop {
        let records = runtime.holders().records().await.unwrap();
        if let Some(tasks) = records
            .iter()
            .find_map(|record| record.meta.get("claudeTasks"))
            && tasks["completing"]
                .as_object()
                .is_some_and(|all| all.len() == 2)
        {
            break tasks.clone();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    let mut admissions = std::collections::BTreeSet::new();
    while admissions.len() < 2 {
        match events.recv().await.unwrap() {
            InboxEvent::Enqueued { session, input }
                if session == SESSION
                    && input
                        .metadata
                        .as_ref()
                        .is_some_and(|m| m["kuvo"]["nativeCompletion"] == true) =>
            {
                assert!(
                    admissions.insert(input.id),
                    "a completion was admitted twice"
                );
            }
            InboxEvent::Started { session, .. } if session == SESSION => {
                panic!("a fallback began a turn before its routine admission");
            }
            _ => {}
        }
    }
    assert_eq!(store.line(SESSION).await.unwrap().unwrap().len(), 2);
    assert!(store.background().work(false).contains_key(SESSION));
    let before = runtime
        .holders()
        .records()
        .await
        .unwrap()
        .into_iter()
        .find(|record| record.child.is_some())
        .unwrap();
    runs.hand_over(Default::default()).await.unwrap();
    if late_native {
        // The old line has closed but the native holder has not detached.
        // Claude starts its own turn for B before the next resident can take it.
        fs::write(root.join("late-native-B"), "go").unwrap();
        loop {
            let records = runtime.holders().records().await.unwrap();
            if records.iter().any(|record| {
                record
                    .meta
                    .get("claudeTasks")
                    .is_some_and(|tasks| tasks["routed"]["B"]["native_from"].is_u64())
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    assert!(agents.prepare_replacement().await.is_empty());
    if !late_native {
        // Simulate losing the holder's last receipt note after the inbox committed.
        // The real holder's previous checkpoint is replayed, but the line's two
        // durable admission IDs must prevent either notice from being inserted twice.
        use kuvo_agents::hold::Replay;
        let record = runtime
            .holders()
            .records()
            .await
            .unwrap()
            .into_iter()
            .find(|record| record.child.is_some())
            .unwrap();
        let mut controller = runtime
            .holders()
            .adopt(&record, Replay::Idle)
            .await
            .unwrap();
        controller
            .input
            .note(serde_json::Map::from_iter([(
                "claudeTasks".into(),
                pending.clone(),
            )]))
            .await
            .unwrap();
        controller.input.bye().await.unwrap();
        drop(controller);
        loop {
            let records = runtime.holders().records().await.unwrap();
            if records
                .iter()
                .any(|record| record.meta.get("claudeTasks") == Some(&pending))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    let (runtime, agents, runs) = open_resident(&root).await;
    let store = runtime.sessions();
    let mut events = runs.events();
    let after = runtime
        .holders()
        .records()
        .await
        .unwrap()
        .into_iter()
        .find(|record| record.child.is_some())
        .unwrap();
    assert_eq!((before.pid, before.child), (after.pid, after.child));
    assert_ne!(before.generation, after.generation);

    if late_native {
        loop {
            if let InboxEvent::Started { session, .. } = events.recv().await.unwrap()
                && session == SESSION
            {
                break;
            }
        }
        fs::write(root.join("finish-native-B"), "done").unwrap();
    } else {
        // A user's message goes ahead of the gathering window. It must not consume or
        // discard the holder's independent results, and the lead still waits on them.
        runs.prompt(
            SESSION.into(),
            Input::new(
                "msg_gather00000002".into(),
                "user message while results gather".into(),
                vec![],
                Delivery::Steer,
            ),
            None,
        )
        .await
        .unwrap();
    }
    ended(&mut events).await;
    assert!(store.background().work(false).contains_key(SESSION));
    ended(&mut events).await;
    assert!(!store.background().work(false).contains_key(SESSION));
    let rows = store
        .message_page(SESSION, None, 500, MessageOrder::OldestFirst)
        .await
        .unwrap()
        .unwrap()
        .messages;
    let notices: Vec<_> = rows
        .iter()
        .filter(|row| {
            row["text"].as_str().is_some_and(|text| {
                text.contains("fixture task A completed")
                    || text.contains("fixture task B completed")
            })
        })
        .collect();
    assert_eq!(
        notices.len(),
        1,
        "fallback results must share one turn: {rows:?}"
    );
    let text = notices[0]["text"].as_str().unwrap();
    assert_eq!(text.matches("fixture task A completed").count(), 1);
    assert_eq!(
        text.matches("fixture task B completed").count(),
        usize::from(!late_native)
    );
    if late_native {
        assert_eq!(
            rows.iter()
                .filter(|row| row.to_string().contains("native task B handled"))
                .count(),
            1
        );
    } else {
        assert!(
            notices[0]["metadata"]["kuvo"]["routineAliases"]
                .as_array()
                .is_some_and(|ids| ids.len() == 1)
        );
    }
    assert_eq!(rows.iter().filter(|row| row["type"] == "idle").count(), 3);
    assert!(store.line(SESSION).await.unwrap().unwrap().is_empty());
    agents.roster().all()[0].agent.shutdown().await.unwrap();
}

#[test]
#[ignore = "Runs in a private environment with the local Claude fixture"]
fn run_claude_late_task_end() {
    let root = PathBuf::from(env::var_os("CLAUDE_FIXTURE_ROOT").expect("private test home"));
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(40), late_task_end_scenario(root))
                .await
                .expect("the late task end did not settle after replacement");
        });
}

/// Claude Code gives its model a task's result and that turn ends (or is stopped); the resident
/// is replaced; only then does Claude Code say the task ended.
async fn late_task_end_scenario(root: PathBuf) {
    use kuvo_agents::{
        inbox::{Delivery, InboxEvent, Input},
        session_store::MessageOrder,
    };
    let stop = env::var("CLAUDE_FIXTURE_CASE").as_deref() == Ok("stopped");
    let (runtime, agents, runs) = resident_fixture(&root).await;
    let mut events = runs.events();
    async fn ended(events: &mut tokio::sync::broadcast::Receiver<InboxEvent>) -> bool {
        loop {
            if let InboxEvent::Ended {
                session, stopped, ..
            } = events.recv().await.unwrap()
                && session == SESSION
            {
                return stopped;
            }
        }
    }
    runs.prompt(
        SESSION.into(),
        Input::new(
            "msg_late00000001".into(),
            "wait for a task that ends late".into(),
            vec![],
            Delivery::Steer,
        ),
        None,
    )
    .await
    .unwrap();
    assert!(!ended(&mut events).await);
    fs::write(root.join("start-late-native"), "go").unwrap();
    loop {
        if let InboxEvent::Started { session, .. } = events.recv().await.unwrap()
            && session == SESSION
        {
            break;
        }
    }
    if stop {
        assert!(runs.interrupt(SESSION.into()).await.unwrap());
    } else {
        kuvo_store::files::write_atomic(&root.join("finish-late-native"), b"done").unwrap();
    }
    assert_eq!(ended(&mut events).await, stop);
    assert!(
        runtime
            .sessions()
            .background()
            .work(false)
            .contains_key(SESSION),
        "Claude Code has not said the task ended"
    );

    let holder = async |runtime: &Runtime| {
        runtime
            .holders()
            .records()
            .await
            .unwrap()
            .into_iter()
            .find(|record| record.child.is_some())
            .unwrap()
    };
    let before = holder(&runtime).await;
    runs.hand_over(Default::default()).await.unwrap();
    assert!(agents.prepare_replacement().await.is_empty());
    // Make the late frame the next resident's responsibility, even on a slow machine.
    fs::write(root.join("end-late-task"), "go").unwrap();
    let journal = root
        .join("run/agents/hold")
        .join(format!("{}.journal", before.id));
    let mut files = kuvo_os::watch::FileSet::new(Default::default());
    files.set_files(vec![journal.clone()]);
    // A journal entry is written in two parts, the frame and its newline.
    // Don't race adoption against the frame being appended.
    while !fs::read_to_string(&journal)
        .unwrap()
        .split_inclusive('\n')
        .any(|line| line.ends_with('\n') && line.contains("late fixture task completed"))
    {
        // The holder keeps the journal open. macOS can withhold the write
        // event until close, so also look for the complete line every 50 ms.
        let _ = tokio::time::timeout(Duration::from_millis(50), files.changed()).await;
    }
    let (runtime, agents, runs) = open_resident(&root).await;
    let store = runtime.sessions();
    let mut events = runs.events();
    let after = holder(&runtime).await;
    assert_eq!((before.pid, before.child), (after.pid, after.child));
    assert_ne!(before.generation, after.generation);
    files.set_files(vec![journal.with_extension("json")]);
    while holder(&runtime)
        .await
        .meta
        .get("claudeTasks")
        .is_some_and(|tasks| tasks["live"].as_array().is_some_and(|ids| !ids.is_empty()))
    {
        files.changed().await;
    }
    // A second continuation would hold the work until its own turn ended.
    let mut work = store.background().changes();
    while store.background().work(false).contains_key(SESSION) {
        work.changed().await.unwrap();
    }
    while let Ok(event) = events.try_recv() {
        assert!(
            !matches!(&event, InboxEvent::Started { session, .. } | InboxEvent::Enqueued { session, .. }
                if session == SESSION),
            "the late task end began another turn"
        );
    }
    assert!(!root.join("late-task-repeated").exists());
    assert!(store.line(SESSION).await.unwrap().unwrap().is_empty());
    let rows = store
        .message_page(SESSION, None, 500, MessageOrder::OldestFirst)
        .await
        .unwrap()
        .unwrap()
        .messages;
    assert!(
        !rows
            .iter()
            .any(|row| row.to_string().contains("late fixture task completed")),
        "{rows:?}"
    );
    agents.roster().all()[0].agent.shutdown().await.unwrap();
}

#[test]
#[ignore = "Runs in a private environment with the local Claude fixture"]
fn run_claude_native_after_merge() {
    let root = PathBuf::from(env::var_os("CLAUDE_FIXTURE_ROOT").expect("private test home"));
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(40), native_after_merge_scenario(root))
                .await
                .expect("the merged message and Claude Code's own turn did not both settle");
        });
}

/// A finished task's notice has joined an ordinary message, so it can't be taken back. Claude
/// Code's own turn for that task comes out first, without naming the task or any message.
async fn native_after_merge_scenario(root: PathBuf) {
    use kuvo_agents::{
        inbox::{Delivery, InboxEvent, Input},
        session_store::MessageOrder,
    };
    const FIRST: &str = "wait for a check that joins a message";
    const QUESTION: &str = "ordinary question after the check";
    let (runtime, agents, runs) = resident_fixture(&root).await;
    let store = runtime.sessions();
    let mut events = runs.events();
    let mut seen = Vec::new();
    async fn ended(
        events: &mut tokio::sync::broadcast::Receiver<InboxEvent>,
        seen: &mut Vec<InboxEvent>,
    ) {
        loop {
            let event = events.recv().await.unwrap();
            if let InboxEvent::Ended {
                session,
                outcome,
                stopped,
                ..
            } = &event
                && session == SESSION
            {
                assert!(
                    !stopped && matches!(outcome, Some(Outcome::Succeeded)),
                    "{outcome:?}"
                );
                return;
            }
            seen.push(event);
        }
    }
    let ask = async |id: &str, text: &str| {
        runs.prompt(
            SESSION.into(),
            Input::new(id.into(), text.into(), vec![], Delivery::Steer),
            None,
        )
        .await
        .unwrap();
    };
    ask("msg_merge00000001", FIRST).await;
    ended(&mut events, &mut seen).await;
    fs::write(root.join("end-check"), "go").unwrap();
    // The verdict and the deferred notice each have a gathering window. Advance
    // only the first, once its timer is armed. The short fixture clock could
    // otherwise send the notice on its own while the question was being saved.
    loop {
        let event = events.recv().await.unwrap();
        let admitted = matches!(&event, InboxEvent::Enqueued { session, input }
            if session == SESSION && input.metadata.as_ref().is_some_and(|m| m["kuvo"]["nativeCompletion"] == true));
        seen.push(event);
        if admitted {
            break;
        }
    }
    let mut changes = store.line_changes();
    tokio::time::pause();
    tokio::time::advance(GATHER).await;
    tokio::time::resume();
    loop {
        let line = store.line(SESSION).await.unwrap().unwrap();
        let [notice] = line.as_slice() else {
            panic!("the notice must still be waiting for the question");
        };
        if notice.metadata.as_ref().is_some_and(|m| m["kuvo"]["routineDeferred"] == true) {
            break;
        }
        changes.changed().await.unwrap();
    }

    ask("msg_merge00000002", QUESTION).await;
    // Claude Code's own turn ends first. The message it has yet to answer is not lost with it.
    ended(&mut events, &mut seen).await;
    fs::write(root.join("answer-question"), "go").unwrap();
    ended(&mut events, &mut seen).await;
    while store.background().work(false).contains_key(SESSION) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    while let Ok(event) = events.try_recv() {
        seen.push(event);
    }

    let started = seen
        .iter()
        .filter(|event| matches!(event, InboxEvent::Started { session, .. } if session == SESSION))
        .count();
    assert_eq!(
        started, 3,
        "the first turn, then one for each of the two replies"
    );
    let notices = seen
        .iter()
        .filter(|event| {
            matches!(event, InboxEvent::Enqueued { session, input } if session == SESSION
                && input.metadata.as_ref().is_some_and(|m| m["kuvo"]["nativeCompletion"] == true))
        })
        .count();
    assert_eq!(notices, 1);
    assert!(store.line(SESSION).await.unwrap().unwrap().is_empty());
    assert!(
        !root.join("merged-turn-interrupted").exists(),
        "Claude Code's own turn was interrupted"
    );
    // What Claude Code was sent, each once: the first message, and the one with the notice.
    let mut sent = Vec::new();
    for file in fs::read_dir(root.join(".claude/projects/fixture-project")).unwrap() {
        for line in fs::read_to_string(file.unwrap().path()).unwrap().lines() {
            sent.push(serde_json::from_str::<Value>(line).unwrap());
        }
    }
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(sent.iter().all(|row| row["uuid"].is_string()), "{sent:?}");
    assert_ne!(sent[0]["uuid"], sent[1]["uuid"], "{sent:?}");
    assert!(sent.iter().any(|row| row["text"] == FIRST), "{sent:?}");
    assert!(
        sent.iter().any(|row| row["text"].as_str().is_some_and(|text| {
            text.starts_with(QUESTION) && text.contains("the joined check passed")
        })),
        "{sent:?}"
    );

    let rows = store
        .message_page(SESSION, None, 500, MessageOrder::OldestFirst)
        .await
        .unwrap()
        .unwrap()
        .messages;
    let at = |words: &str| {
        let found: Vec<_> = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.to_string().contains(words))
            .map(|(index, _)| index)
            .collect();
        assert_eq!(found.len(), 1, "{words}: {rows:?}");
        found[0]
    };
    let question = at(QUESTION);
    assert_eq!(
        question,
        at("the joined check passed"),
        "one message has both"
    );
    let own = at("Claude handled the check itself");
    let answer = at("the ordinary question is answered");
    assert!(question < own && own < answer, "{rows:?}");
    assert_eq!(rows.iter().filter(|row| row["type"] == "idle").count(), 3);
    agents.roster().all()[0].agent.shutdown().await.unwrap();
}

#[cfg(unix)]
#[test]
#[ignore = "Runs in a private environment with the local Claude fixture"]
fn run_claude_recovery() {
    let root = PathBuf::from(env::var_os("CLAUDE_FIXTURE_ROOT").expect("private test home"));
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(25), recovery_scenario(root))
                .await
                .expect("Claude did not resume its interrupted turn")
        });
}

#[cfg(unix)]
async fn recovery_scenario(root: PathBuf) {
    use kuvo_agents::{
        inbox::{Delivery, InboxEvent, Input},
        session_store::MessageOrder,
    };
    let (runtime, agents, runs) = resident_fixture(&root).await;
    let store = runtime.sessions();
    let mut events = runs.events();
    runs.prompt(
        SESSION.into(),
        Input::new(
            "msg_interrupted0001".into(),
            "die mid-turn".into(),
            vec![],
            Delivery::Steer,
        ),
        None,
    )
    .await
    .unwrap();
    while !root.join("accepted").exists()
        || !runs.running().contains(SESSION)
        || !store
            .saved_state(SESSION, "claude-code")
            .await
            .unwrap()
            .is_some_and(|state| state.get("claudeStarted") == Some(&Value::Bool(true)))
    {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(10)) => {},
            event = events.recv() => match event.unwrap() {
                InboxEvent::Idle { session } | InboxEvent::Ended { session, .. } if session == SESSION => panic!("Claude ended before the fixture's process could be killed"),
                _ => {}
            }
        }
    }
    let pid = fs::read_to_string(root.join("accepted"))
        .unwrap()
        .parse::<u32>()
        .unwrap();
    assert!(
        runtime
            .holders()
            .records()
            .await
            .unwrap()
            .iter()
            .any(|record| record.child == Some(pid))
    );
    assert!(
        Command::new("/bin/kill")
            .args(["-KILL", &pid.to_string()])
            .status()
            .unwrap()
            .success()
    );
    loop {
        match events.recv().await.unwrap() {
            InboxEvent::Ended {
                session,
                outcome,
                stopped,
                ..
            } if session == SESSION => {
                assert!(
                    !stopped && matches!(outcome, Some(Outcome::Succeeded)),
                    "{outcome:?}"
                );
                break;
            }
            InboxEvent::Idle { session } if session == SESSION => {
                panic!("The interrupted turn became idle before resuming")
            }
            _ => {}
        }
    }
    let resumed_pid = fs::read_to_string(root.join("resumed"))
        .unwrap()
        .parse::<u32>()
        .unwrap();
    assert_ne!(resumed_pid, pid);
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
    agents.roster().all()[0].agent.shutdown().await.unwrap();
}

async fn scenario(root: PathBuf) {
    let home = Home::new(root.clone()).unwrap();
    let runtime = Runtime::for_home(&home);
    let factory = Arc::new(ClaudeFactory::new(
        home,
        PathBuf::from(env::var_os("CLAUDE_FIXTURE_BINARY").expect("private test binary")),
    ));
    let first = activate(&runtime, factory.clone()).await;
    let old = claude(&first);
    let saved: VendorState = serde_json::from_value(json!({"claudeSession": INITIAL})).unwrap();
    let holder = old.open_thread(context(&root, saved)).await.unwrap();
    assert!(holder.owns_path(&root.join(".claude/plans/fixture.md")));
    assert!(holder.owns_path(&root.join(".claude/projects/project/memory/fixture.md")));
    assert!(!holder.owns_path(&root.join(".claude/projects/project/credentials.json")));
    assert!(!holder.owns_path(&root.join(".claude/plans/../../fixture.md")));
    // Stop can arrive before a new agent has been admitted, including while it is
    // waiting for memory. A withdrawn turn must not create a holder or poison the
    // next turn on this conversation.
    let cancelled = input(
        "turn_cancelled",
        TurnKind::Prompt(prompt("msg_cancelled", "not sent")),
    );
    cancelled.start_cancel.cancel();
    let (cancelled_sink, _events, _asks) = Sink::new();
    assert!(holder.start(cancelled, cancelled_sink).await.is_err());
    assert!(
        kuvo_agents::hold::Directory::for_home(&Home::new(root.clone()).unwrap())
            .records()
            .await
            .unwrap()
            .is_empty()
    );
    let (sink, mut events, mut questions) = Sink::new();
    let active = holder
        .start(
            input(
                "turn_1",
                TurnKind::Prompt(prompt("msg_first", "ask and reply")),
            ),
            sink.clone(),
        )
        .await
        .unwrap();
    assert_eq!(questions.recv().await.unwrap(), "tool-approve");
    let receipt = active
        .steer_receipt(&prompt("msg_second", "one more"))
        .unwrap();
    assert_eq!(
        (receipt.thread.as_str(), receipt.turn.as_str()),
        (SESSION, "turn_1")
    );
    assert_eq!(
        active
            .steer(prompt("msg_second", "one more"))
            .await
            .unwrap(),
        Steer::Accepted
    );
    // Handed, and Claude hasn't said whether it took it.
    assert_eq!(holder.resolve_steer(receipt.clone()).await.unwrap(), None);
    let before = runtime.holders().records().await.unwrap().pop().unwrap();
    assert!(before.child.is_some());
    old.prepare_replacement().await.unwrap();
    // The turn goes on with the next resident: this one doesn't end it, so what it reports to
    // stays open for as long as this resident is there.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        Arc::strong_count(&sink) > 1,
        "the handed-over turn was let go"
    );
    drop(active);
    drop(holder);
    drop(first);

    let replacement = activate(&runtime, factory.clone()).await;
    let next = claude(&replacement);
    let after = runtime.holders().records().await.unwrap().pop().unwrap();
    assert_eq!((after.pid, after.child), (before.pid, before.child));
    assert_ne!(after.generation, before.generation);
    let note = after.turns().unwrap().remove("main").unwrap();
    let state = sink.state.lock().unwrap().clone();
    assert_eq!(state["claudeSession"], INITIAL);
    let holder = next.open_thread(context(&root, state)).await.unwrap();
    // The recovered turn still waits to hear about it.
    assert_eq!(holder.resolve_steer(receipt.clone()).await.unwrap(), None);
    let (new_sink, mut replayed, mut asks) = Sink::new();
    holder
        .start(
            input("turn_1", TurnKind::Recover { note }),
            new_sink.clone(),
        )
        .await
        .unwrap();
    assert_eq!(asks.recv().await.unwrap(), "tool-approve");
    new_sink.allow.notify_one();
    let end = finish(&mut replayed).await;
    assert!(
        end.iter()
            .any(|event| matches!(event.event, TurnEvent::ReplayCaughtUp))
    );
    assert!(end.iter().any(|event| event.delivery == Delivery::Replay
        && matches!(
            &event.event, TurnEvent::TextDelta { delta, .. } if delta == "starts here"
        )));
    assert!(end.iter().any(|event| matches!(
        &event.event, TurnEvent::TextDelta { delta, .. } if delta == "second message answered"
    )));
    assert!(matches!(
        asks.try_recv(),
        Err(mpsc::error::TryRecvError::Empty)
    ));
    assert!(
        matches!(&end.last().unwrap().event, TurnEvent::Finished(result) if
            matches!(result.outcome, Outcome::Succeeded) && result.missed.is_empty()
        )
    );
    assert_eq!(
        holder.resolve_steer(receipt.clone()).await.unwrap(),
        Some(true)
    );
    let never = SteerReceipt {
        message: "5a0f6a3e-2c1b-4d7e-9f80-1a2b3c4d5e6f".into(),
        ..receipt.clone()
    };
    assert_eq!(holder.resolve_steer(never).await.unwrap(), Some(false));
    let elsewhere = SteerReceipt {
        thread: "ses_other".into(),
        ..receipt
    };
    assert_eq!(holder.resolve_steer(elsewhere).await.unwrap(), None);

    let (cancelled, mut canceled_events, mut asks) = Sink::new();
    let active = holder
        .start(
            input(
                "turn_cancel",
                TurnKind::Prompt(prompt("msg_cancel", "ask then withdraw")),
            ),
            cancelled.clone(),
        )
        .await
        .unwrap();
    assert_eq!(asks.recv().await.unwrap(), "tool-approve");
    assert_eq!(
        active
            .steer(prompt("msg_withdraw", "withdraw"))
            .await
            .unwrap(),
        Steer::Accepted
    );
    let end = finish(&mut canceled_events).await;
    assert_eq!(*cancelled.withdrawn.lock().unwrap(), ["tool-approve"]);
    assert!(
        matches!(&end.last().unwrap().event, TurnEvent::Finished(result) if
            matches!(result.outcome, Outcome::Succeeded) && result.missed.is_empty()
        )
    );

    let (stop, mut stopped_events, mut asks) = Sink::new();
    let active = holder
        .start(
            input(
                "turn_stop",
                TurnKind::Prompt(prompt("msg_stop", "stop while asking")),
            ),
            stop.clone(),
        )
        .await
        .unwrap();
    assert_eq!(asks.recv().await.unwrap(), "tool-approve");
    active.interrupt().await.unwrap();
    let end = finish(&mut stopped_events).await;
    assert_eq!(*stop.withdrawn.lock().unwrap(), ["tool-approve"]);
    assert!(
        matches!(&end.last().unwrap().event, TurnEvent::Finished(result) if
            matches!(result.outcome, Outcome::Interrupted)
        )
    );

    let (clear, mut cleared, _) = Sink::new();
    holder
        .start(
            input("turn_2", TurnKind::Prompt(prompt("msg_clear", "/clear"))),
            clear.clone(),
        )
        .await
        .unwrap();
    let end = finish(&mut cleared).await;
    assert!(
        end.iter()
            .any(|event| matches!(event.event, TurnEvent::ContextCleared))
    );
    let saved = clear.state.lock().unwrap().clone();
    assert_eq!(saved["claudeSession"], CLEARED);
    // A turn under way as the resident makes way: the next one finds it ended after all (its end
    // was written just before the resident went) and lets it go. Its conversation goes on.
    let (asking, _gone, mut asks) = Sink::new();
    let active = holder
        .start(
            input("turn_gone", TurnKind::Prompt(prompt("msg_gone", "ask"))),
            asking.clone(),
        )
        .await
        .unwrap();
    assert_eq!(asks.recv().await.unwrap(), "tool-approve");
    next.prepare_replacement().await.unwrap();
    drop(active);
    drop(holder);
    drop(replacement);
    let saved = asking.state.lock().unwrap().clone();

    let restarted = activate(&runtime, factory).await;
    let restored = claude(&restarted);
    let note = runtime
        .holders()
        .records()
        .await
        .unwrap()
        .pop()
        .unwrap()
        .turns()
        .unwrap()
        .remove("main")
        .unwrap();
    assert_eq!(note.turn.as_deref(), Some("turn_gone"));
    restored.let_go(&note).await.unwrap();
    let holder = restored
        .open_thread(context(&root, saved.clone()))
        .await
        .unwrap();
    let (sink, mut frames, _) = Sink::new();
    holder
        .start(
            input("turn_3", TurnKind::Prompt(prompt("msg_resume", "resume"))),
            sink,
        )
        .await
        .unwrap();
    let end = finish(&mut frames).await;
    let expected = format!("resumed {}", saved["claudeSession"].as_str().unwrap());
    assert!(end.iter().any(
        |event| matches!(&event.event, TurnEvent::TextDelta { delta, .. } if delta == &expected)
    ));
    let (sink, mut diagnostics, _) = Sink::new();
    holder
        .start(
            input(
                "turn_exit",
                TurnKind::Prompt(prompt("msg_exit", "exit with error")),
            ),
            sink,
        )
        .await
        .unwrap();
    let end = finish(&mut diagnostics).await;
    assert!(
        matches!(&end.last().unwrap().event, TurnEvent::Finished(result) if
            matches!(&result.outcome, Outcome::AgentExited(Some(error)) if error.message == "Claude Code stopped: Could not authenticate with Bearer …")
        ),
        "{end:?}"
    );

    // The account's local sign-in files still say signed in after Claude turned it away in a run.
    // Account checks no longer launch `claude auth status` just for this reading.
    fs::create_dir_all(root.join(".claude")).unwrap();
    fs::write(
        root.join(".claude.json"),
        json!({"oauthAccount": {"accountUuid": "A-0", "organizationUuid": "O-1"}}).to_string(),
    )
    .unwrap();
    fs::write(root.join(".claude/.credentials.json"), "{}").unwrap();
    assert!(restored.probe_account().await.unwrap().signed_in);
    let (sink, mut refused, _) = Sink::new();
    holder
        .start(
            input(
                "turn_refused",
                TurnKind::Prompt(prompt("msg_refused", "turn the sign-in away")),
            ),
            sink,
        )
        .await
        .unwrap();
    let end = finish(&mut refused).await;
    assert!(
        matches!(&end.last().unwrap().event, TurnEvent::Finished(result) if
            matches!(&result.outcome, Outcome::Failed(error) if error.kind == "signin")),
        "{end:?}"
    );
    assert!(!end.iter().any(|event| matches!(
        &event.event, TurnEvent::TextDelta { delta, .. } if delta.contains("Failed to authenticate")
    )));
    // That Claude Code goes, and the account needs a sign-in until it's written again.
    let gone = Instant::now();
    while !runtime.holders().records().await.unwrap().is_empty() {
        assert!(
            gone.elapsed() < Duration::from_secs(5),
            "the turned-away Claude Code stayed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let account = restored.probe_account().await.unwrap();
    assert!(!account.signed_in && account.ended, "{account:?}");
    tokio::time::sleep(Duration::from_millis(20)).await;
    fs::write(root.join(".claude/.credentials.json"), "{}").unwrap();
    assert!(restored.probe_account().await.unwrap().signed_in);

    // Where the plan's limits stand, as Claude Code hears in a turn: for the sign-in it started
    // under, as a fingerprint of who that is (the reference's own, from `.claude.json`).
    let account = |id: &str| {
        fs::write(
            root.join(".claude.json"),
            json!({"oauthAccount": {"accountUuid": id, "organizationUuid": "O-1"}}).to_string(),
        )
        .unwrap();
    };
    let heard = |end: &[EventEnvelope]| {
        end.iter()
            .filter_map(|event| match &event.event {
                TurnEvent::PlanLimit(reading) => Some(reading.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    account("A-1");
    let limits =
        |id: &str, text: &str| input(id, TurnKind::Prompt(prompt(&format!("msg_{id}"), text)));
    let (sink, mut first, _) = Sink::new();
    holder
        .start(limits("turn_limits", "hear the limits"), sink)
        .await
        .unwrap();
    let readings = heard(&finish(&mut first).await);
    assert_eq!(readings.len(), 1, "{readings:?}");
    assert_eq!(readings[0].sign_in.as_deref(), Some("ddfa9296fabdbb7b"));
    assert_eq!(
        readings[0]
            .windows
            .iter()
            .map(|window| (window.id.as_str(), window.used))
            .collect::<Vec<_>>(),
        [("five_hour", 0.3), ("seven_day", 0.81)]
    );
    // Signed in as another account since: its next turn starts a Claude Code under that one, and
    // what it hears counts for it.
    account("B-2");
    let (sink, mut second, _) = Sink::new();
    holder
        .start(limits("turn_limits_b", "hear the limits"), sink)
        .await
        .unwrap();
    let readings = heard(&finish(&mut second).await);
    assert_eq!(readings.len(), 1, "{readings:?}");
    assert_eq!(readings[0].sign_in.as_deref(), Some("fc35f91bb5886e9b"));
    // A sign-in that changes while it runs: what it hears then counts for no one.
    let (sink, mut third, _) = Sink::new();
    holder
        .start(
            limits("turn_limits_c", "hear the limits after a sign-in"),
            sink,
        )
        .await
        .unwrap();
    assert!(heard(&finish(&mut third).await).is_empty());
    restored.shutdown().await.unwrap();
    assert!(events.try_recv().is_ok());
}

fn fixture_prompt(id: &str, text: &str) -> TurnInput {
    input(id, TurnKind::Prompt(prompt(&format!("msg_{id}"), text)))
}

fn fixture_runtime(root: &Path) -> (Runtime, Arc<ClaudeFactory>) {
    let home = Home::new(root.to_owned()).unwrap();
    let runtime = Runtime::for_home(&home);
    let factory = Arc::new(ClaudeFactory::new(
        home,
        PathBuf::from(env::var_os("CLAUDE_FIXTURE_BINARY").unwrap()),
    ));
    (runtime, factory)
}

async fn slow_steer(root: PathBuf) {
    let (runtime, factory) = fixture_runtime(&root);
    let roster = activate(&runtime, factory).await;
    let agent = claude(&roster);
    let holder = agent
        .open_thread(context(&root, VendorState::default()))
        .await
        .unwrap();
    // Claude acknowledges the first prompt but not a steer. The next native result
    // may take more than five seconds. Advance the actor's real deadline with a
    // paused clock, not a wall-clock sleep, and keep the CLI gated on another steer.
    let (sink, mut slow_frames, _) = Sink::new();
    let active = holder
        .start(fixture_prompt("turn_slow", "slow steer"), sink)
        .await
        .unwrap();
    let first_steer = prompt("msg_slow_first", "first steer");
    let receipt = active.steer_receipt(&first_steer).unwrap();
    assert_eq!(active.steer(first_steer).await.unwrap(), Steer::Accepted);
    loop {
        let event = slow_frames.recv().await.unwrap();
        if matches!(
            event.event,
            TurnEvent::Context {
                window: Some(120000),
                ..
            }
        ) {
            break;
        }
    }
    // A command handled after that result establishes that the actor already
    // installed its missed-message deadline.
    assert_eq!(holder.resolve_steer(receipt).await.unwrap(), None);
    tokio::time::pause();
    let premature = tokio::time::timeout(Duration::from_secs(6), slow_frames.recv()).await;
    tokio::time::resume();
    assert!(
        premature.is_err(),
        "the turn ended before Claude answered the steer: {premature:?}"
    );
    assert_eq!(
        active
            .steer(prompt("msg_slow_second", "second steer"))
            .await
            .unwrap(),
        Steer::Accepted
    );
    let end = finish(&mut slow_frames).await;
    assert!(end.iter().any(|event| matches!(&event.event,
        TurnEvent::TextDelta { delta, .. } if delta == "Both steers answered"
    )));
    assert!(matches!(&end.last().unwrap().event,
        TurnEvent::Finished(result) if matches!(result.outcome, Outcome::Succeeded) && result.missed.is_empty()
    ));

    agent.shutdown().await.unwrap();
}

async fn quiet_call(root: PathBuf) {
    let (runtime, factory) = fixture_runtime(&root);
    let roster = activate(&runtime, factory).await;
    let agent = claude(&roster);
    let holder = agent
        .open_thread(context(&root, VendorState::default()))
        .await
        .unwrap();
    let (sink, mut frames, _) = Sink::new();
    let active = holder
        .start(fixture_prompt("turn_quiet", "answer as a message comes"), sink)
        .await
        .unwrap();
    let late = prompt("msg_quiet_late", "and the tests");
    let receipt = active.steer_receipt(&late).unwrap();
    assert_eq!(active.steer(late).await.unwrap(), Steer::Accepted);
    // It took the message after its result, and its call runs.
    loop {
        if let TurnEvent::Tool { state: ToolState::Running { .. }, .. } = frames.recv().await.unwrap().event {
            break;
        }
    }
    // (Handled after that frame: whatever it set or cleared stands.)
    let _ = holder.resolve_steer(receipt).await.unwrap();
    tokio::time::pause();
    let ended = tokio::time::timeout(Duration::from_secs(600), async {
        loop {
            if let TurnEvent::Finished(result) = frames.recv().await.unwrap().event {
                break result;
            }
        }
    })
    .await;
    tokio::time::resume();
    assert!(ended.is_err(), "the turn ended with a call under way: {ended:?}");
    fs::write(root.join("quiet-call-over"), "").unwrap();
    let end = finish(&mut frames).await;
    assert!(end.iter().any(|event| matches!(&event.event, TurnEvent::Tool { state: ToolState::Completed { .. }, .. })));
    assert!(end.iter().any(|event| matches!(&event.event, TurnEvent::TextDelta { delta, .. } if delta == "The tests pass")));
    assert!(matches!(&end.last().unwrap().event,
        TurnEvent::Finished(result) if matches!(result.outcome, Outcome::Succeeded) && result.missed.is_empty()
    ));
    agent.shutdown().await.unwrap();
}

/// A skill removed in Marketplace (`removed-skills.json`, as the box's projection writes it) is
/// turned off in Claude Code's own settings: one it finds itself (its built-in ones,
/// ~/.claude/skills) too, by its name and as Anthropic's skills plugin names it. Restored, the
/// next turn starts Claude Code without it.
async fn removed_skills(root: PathBuf) {
    let removed = root.join("box/marketplace/removed-skills.json");
    fs::create_dir_all(removed.parent().unwrap()).unwrap();
    fs::write(&removed, r#"["frontend-design"]"#).unwrap();
    let (runtime, factory) = fixture_runtime(&root);
    let roster = activate(&runtime, factory).await;
    let agent = claude(&roster);
    let holder = agent
        .open_thread(context(&root, VendorState::default()))
        .await
        .unwrap();
    let said = |events: &[EventEnvelope]| {
        events
            .iter()
            .filter_map(|event| match &event.event {
                TurnEvent::TextDelta { delta, .. } => Some(delta.clone()),
                _ => None,
            })
            .collect::<String>()
    };
    let (sink, mut frames, _) = Sink::new();
    holder
        .start(fixture_prompt("turn_removed", "which skills are off"), sink)
        .await
        .unwrap();
    let settings: Value = serde_json::from_str(&said(&finish(&mut frames).await)).unwrap();
    assert_eq!(
        settings,
        json!({"skillOverrides":{"frontend-design":"off","anthropic-skills:frontend-design":"off"}})
    );

    fs::write(&removed, "[]").unwrap();
    let (sink, mut frames, _) = Sink::new();
    holder
        .start(fixture_prompt("turn_restored", "which skills are off"), sink)
        .await
        .unwrap();
    assert_eq!(said(&finish(&mut frames).await), "none");
    agent.shutdown().await.unwrap();
}

/// Claude Code starts with its highest limit, or a failure that printed more than 30,000 characters
/// loses its error. Successes past 30,000 are still told as they were, two at once too: the
/// beginning, and a file with all of it. With a limit the person set, Kuvo changes nothing.
async fn long_output(root: PathBuf) {
    let (runtime, factory) = fixture_runtime(&root);
    let roster = activate(&runtime, factory).await;
    let agent = claude(&roster);
    let mut told = Vec::new();
    for turn in ["turn_long", "turn_own_limit"] {
        let holder = agent.open_thread(context(&root, VendorState::default())).await.unwrap();
        let (sink, mut frames, _) = Sink::new();
        holder.start(fixture_prompt(turn, "two long outputs"), sink).await.unwrap();
        let said = finish(&mut frames).await.iter().filter_map(|event| match &event.event {
            TurnEvent::TextDelta { delta, .. } => Some(delta.clone()),
            _ => None,
        }).collect::<String>();
        told.push(serde_json::from_str::<Value>(&said).unwrap());
        agent.close_thread(SESSION).await.unwrap();
        fs::create_dir_all(root.join(".claude")).unwrap();
        fs::write(root.join(".claude/settings.json"), r#"{"env":{"BASH_MAX_OUTPUT_LENGTH":"40000"}}"#).unwrap();
    }
    assert_eq!(told[0]["limit"], "150000");
    for name in ["A", "B"] {
        let output = &told[0][name]["hookSpecificOutput"]["updatedToolOutput"];
        assert_eq!(output["stdout"].as_str().unwrap(), &long_print(name)[..30_000]);
        let file = PathBuf::from(output["persistedOutputPath"].as_str().unwrap());
        assert!(file.starts_with(root.join("run/agents/tool-results").join(SESSION)), "{file:?}");
        assert_eq!(fs::read_to_string(file).unwrap(), long_print(name));
    }
    assert_eq!(told[1], json!({"limit":null, "A":{}, "B":{}}));
    agent.shutdown().await.unwrap();
}

/// 40,000 characters and how it went, as the command `name` prints them.
fn long_print(name: &str) -> String {
    format!("a line {name}\n").repeat(4_445) + "RESULT: passed"
}

/// Claude Code says its session's state changes (`requires_action`, then `running`) on its main
/// conversation when a subagent it left running in the background asks to use a tool, after the
/// reply's result too. That begins no turn of its own: nothing is offered to the conversation (no
/// line under the reply), and the next message is answered as usual.
async fn state_after_result(root: PathBuf) {
    let (runtime, factory) = fixture_runtime(&root);
    let roster = activate(&runtime, factory).await;
    let agent = claude(&roster);
    let (offers, mut offered) = mpsc::unbounded_channel();
    let mut own_context = context(&root, VendorState::default());
    own_context.own_turns = kuvo_agents::session::OwnTurns::new(offers);
    let holder = agent.open_thread(own_context).await.unwrap();
    let said = |events: &[EventEnvelope]| {
        events
            .iter()
            .filter_map(|event| match &event.event {
                TurnEvent::TextDelta { delta, .. } => Some(delta.clone()),
                _ => None,
            })
            .collect::<String>()
    };
    let succeeded = |events: &[EventEnvelope]| {
        matches!(&events.last().unwrap().event,
            TurnEvent::Finished(result) if matches!(result.outcome, Outcome::Succeeded))
    };
    let (sink, mut frames, _) = Sink::new();
    holder
        .start(
            fixture_prompt("turn_reply", "reply while a background subagent asks"),
            sink,
        )
        .await
        .unwrap();
    let reply = finish(&mut frames).await;
    assert_eq!(said(&reply), "Here's my answer");
    assert!(succeeded(&reply), "{reply:?}");
    // Read in order, with no turn here: Kuvo answers the request Claude Code sends after them
    // (`native-running-ack`) once it has read them, or offers a turn of its own first.
    let read = async {
        while !root.join("native-running-ack").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::select! {
        () = read => {}
        _ = offered.recv() => panic!("a turn of its own was offered after the reply"),
    }
    let (sink, mut frames, _) = Sink::new();
    holder
        .start(
            fixture_prompt("turn_next", "answer after the subagent asked"),
            sink,
        )
        .await
        .unwrap();
    let next = finish(&mut frames).await;
    assert_eq!(said(&next), "And the next one");
    assert!(succeeded(&next), "{next:?}");
    assert!(
        offered.try_recv().is_err(),
        "a turn of its own was offered after the reply"
    );
    agent.shutdown().await.unwrap();
}

async fn own_result(root: PathBuf, replacement: bool) {
    let (runtime, factory) = fixture_runtime(&root);
    let roster = activate(&runtime, factory.clone()).await;
    let agent = claude(&roster);
    // Older Claude Code results have no user_message_uuids. An own turn is rejected,
    // but Claude only emits its final result after the next user prompt reaches its pipe.
    let (offers, mut offered) = mpsc::unbounded_channel();
    let mut own_context = context(&root, VendorState::default());
    own_context.own_turns = kuvo_agents::session::OwnTurns::new(offers);
    let holder = agent.open_thread(own_context).await.unwrap();
    let (sink, mut initial, _) = Sink::new();
    holder
        .start(fixture_prompt("turn_own", "leave own turn"), sink)
        .await
        .unwrap();
    finish(&mut initial).await;
    let offer = offered.recv().await.unwrap();
    // Reject it, then explicitly discard to ensure the native interrupt was sent before
    // the next prompt, without waiting for a wall clock or for an unrelated result.
    offer.taken.send(false).unwrap();
    assert!(holder.discard_own().await.unwrap());
    let before = runtime.holders().records().await.unwrap().pop().unwrap();
    let (sink, mut next_turn, _) = Sink::new();
    holder
        .start(
            fixture_prompt(
                "turn_after_own",
                if replacement {
                    "answer next prompt after replacement"
                } else {
                    "answer next prompt"
                },
            ),
            sink.clone(),
        )
        .await
        .unwrap();
    let end = if replacement {
        agent.prepare_replacement().await.unwrap();
        drop(holder);
        drop(roster);
        let next = activate(&runtime, factory).await;
        let adopted = claude(&next);
        let note = runtime
            .holders()
            .records()
            .await
            .unwrap()
            .pop()
            .unwrap()
            .turns()
            .unwrap()
            .remove("main")
            .unwrap();
        let state = sink.state.lock().unwrap().clone();
        let holder = adopted.open_thread(context(&root, state)).await.unwrap();
        let (sink, mut replayed, _) = Sink::new();
        holder
            .start(input("turn_after_own", TurnKind::Recover { note }), sink)
            .await
            .unwrap();
        let end = finish(&mut replayed).await;
        let after = runtime.holders().records().await.unwrap().pop().unwrap();
        assert_eq!(
            after.child, before.child,
            "replacement must preserve the native conversation"
        );
        adopted.shutdown().await.unwrap();
        end
    } else {
        let end = finish(&mut next_turn).await;
        let after = runtime.holders().records().await.unwrap().pop().unwrap();
        assert_eq!(
            after.child, before.child,
            "the same native conversation must take the prompt"
        );
        agent.shutdown().await.unwrap();
        end
    };

    assert!(
        end.iter().any(|event| matches!(
            &event.event, TurnEvent::TextDelta { delta, .. } if delta == "Your next prompt"
        )),
        "{end:?}"
    );
    assert!(
        matches!(&end.last().unwrap().event, TurnEvent::Finished(result) if matches!(result.outcome, Outcome::Succeeded))
    );
}

async fn drain_ask(root: PathBuf) {
    let (runtime, factory) = fixture_runtime(&root);
    let roster = activate(&runtime, factory.clone()).await;
    let agent = claude(&roster);
    let holder = agent
        .open_thread(context(&root, VendorState::default()))
        .await
        .unwrap();
    // A user decision has already been made when the update starts. Its policy
    // future has one final asynchronous step before the control reply can be sent.
    // Preparing the holder must wait for that answer, not reopen the ask next time.
    let (mut sink, _frames, mut asks) = Sink::new();
    Arc::get_mut(&mut sink).unwrap().draining = true;
    holder
        .start(
            fixture_prompt("turn_draining", "approve during update"),
            sink.clone(),
        )
        .await
        .unwrap();
    assert_eq!(asks.recv().await.unwrap(), "tool-approve");
    sink.allow.notify_one();
    sink.decision_started.notified().await;
    {
        let preparing = agent.prepare_replacement();
        tokio::pin!(preparing);
        tokio::select! {
            result = &mut preparing => panic!("Prepared while the accepted reply was still blocked: {result:?}"),
            () = sink.preparing.notified() => {}
        }
        // While the actor is still waiting for the first answer, let the native
        // CLI send a second request. Wait for the real holder to journal it so
        // it must arrive before the first Prepared boundary.
        fs::write(root.join("send-late-approval"), "").unwrap();
        let record = runtime.holders().records().await.unwrap().pop().unwrap();
        let journal = root
            .join("run/agents/hold")
            .join(format!("{}.journal", record.id));
        while !fs::read_to_string(&journal)
            .unwrap_or_default()
            .contains("approval-late")
        {
            tokio::task::yield_now().await;
        }
        sink.complete.notify_one();
        tokio::select! {
            result = &mut preparing => panic!("Prepared before the late request was drained: {result:?}"),
            ask = asks.recv() => assert_eq!(ask.unwrap(), "tool-approve-late"),
        }
        sink.allow.notify_one();
        sink.decision_started.notified().await;
        tokio::select! {
            result = &mut preparing => panic!("Prepared while the late reply was still blocked: {result:?}"),
            () = sink.preparing.notified() => sink.complete.notify_one(),
        }
        preparing.await.unwrap();
    }
    // Both answers really reached the native CLI, including the one that crossed
    // the first Prepare boundary while the actor was answering another request.
    for name in ["approval", "approval-late"] {
        let boundary = root.join(format!("{name}-during-update"));
        while !boundary.exists() {
            tokio::task::yield_now().await;
        }
        assert_eq!(fs::read_to_string(boundary).unwrap(), "allow");
    }

    // The held process now belongs to the next runtime, not this one.
    drop(holder);
    drop(roster);
    let replacement = activate(&runtime, factory).await;
    claude(&replacement).shutdown().await.unwrap();
}

async fn activate(runtime: &Runtime, factory: Arc<ClaudeFactory>) -> Roster {
    let (roster, failures) = runtime
        .activate(&HashMap::from([(
            AgentKind::Claude,
            factory as Arc<dyn Factory>,
        )]))
        .await
        .unwrap();
    assert!(failures.is_empty());
    roster
}

fn claude(roster: &Roster) -> &Arc<dyn Agent> {
    &roster.all()[0].agent
}

fn context(root: &Path, state: VendorState) -> SessionContext {
    SessionContext {
        session_id: SESSION.into(),
        directory: root.to_owned(),
        state,
        background: Default::default(),
        person_waits: Default::default(),
        own_turns: Default::default(),
        completion_inbox: None,
    }
}

fn input(id: &str, kind: TurnKind) -> TurnInput {
    TurnInput {
        id: id.into(),
        kind,
        model: ModelRef {
            provider: "claude-code".into(),
            id: "haiku".into(),
            variant: Some("low".into()),
        },
        instructions: "Fixture instructions".into(),
        permissions: PermissionMode::AskFirst,
        plan: false,
        start_cancel: Default::default(),
        bot: false,
    }
}

fn prompt(id: &str, text: &str) -> Prompt {
    Prompt {
        id: id.into(),
        text: text.into(),
        files: Vec::new(),
        synthetic: false,
        card_answer: None,
    }
}

async fn finish(events: &mut mpsc::UnboundedReceiver<EventEnvelope>) -> Vec<EventEnvelope> {
    let mut result = Vec::new();
    loop {
        let event = events.recv().await.unwrap();
        let done = matches!(event.event, TurnEvent::Finished(_));
        result.push(event);
        if done {
            return result;
        }
    }
}

struct Sink {
    events: mpsc::UnboundedSender<EventEnvelope>,
    asks: mpsc::UnboundedSender<String>,
    state: Mutex<VendorState>,
    withdrawn: Mutex<Vec<String>>,
    allow: Notify,
    draining: bool,
    decision_started: Notify,
    preparing: Notify,
    complete: Notify,
}

impl Sink {
    fn new() -> (
        Arc<Self>,
        mpsc::UnboundedReceiver<EventEnvelope>,
        mpsc::UnboundedReceiver<String>,
    ) {
        let (send, events) = mpsc::unbounded_channel();
        let (ask, asks) = mpsc::unbounded_channel();
        (
            Arc::new(Self {
                events: send,
                asks: ask,
                state: Mutex::default(),
                withdrawn: Mutex::default(),
                allow: Notify::new(),
                draining: false,
                decision_started: Notify::new(),
                preparing: Notify::new(),
                complete: Notify::new(),
            }),
            events,
            asks,
        )
    }
}

impl TurnSink for Sink {
    fn event(&self, event: EventEnvelope) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            self.events.send(event).unwrap();
            Ok(())
        })
    }

    fn save_state(&self, state: VendorState) -> AdapterCall<'_, ()> {
        Box::pin(async move {
            *self.state.lock().unwrap() = state;
            Ok(())
        })
    }
}
/// Claude Code's own ID for the ask Kuvo names `id`, which has its holder in front.
fn native(id: &str) -> &str {
    let (_, native) = id
        .strip_prefix("claude-")
        .and_then(|rest| rest.split_once('-'))
        .unwrap_or_else(|| panic!("{id} isn't named by its holder"));
    native
}

impl kuvo_agents::session::AskSink for Sink {
    fn preflight(&self, ask: PermissionAsk, _: bool) -> AdapterCall<'_, Preflight> {
        Box::pin(async move {
            if native(&ask.id) == "old-hook" {
                return std::future::pending().await;
            }
            Ok(Preflight::Ask)
        })
    }

    fn permission(&self, ask: PermissionAsk) -> AdapterCall<'_, PermissionReply> {
        Box::pin(async move {
            assert!(
                ask.tool_call_id.as_deref() == Some("tool-approve")
                    || (self.draining && ask.tool_call_id.as_deref() == Some("tool-approve-late"))
            );
            assert_eq!(ask.action, "shell");
            assert_eq!(ask.resources, ["echo fixture"]);
            self.asks.send(native(&ask.id).into()).unwrap();
            self.allow.notified().await;
            if self.draining {
                self.decision_started.notify_one();
                self.complete.notified().await;
            }
            Ok(Decision::Always.into())
        })
    }

    fn question(&self, _: QuestionAsk) -> AdapterCall<'_, Answer> {
        Box::pin(async { panic!("no question expected") })
    }

    fn wait_for_pending_ask<'a>(&'a self, _: &'a str) -> AdapterCall<'a, ()> {
        Box::pin(async move {
            if self.draining {
                self.preparing.notify_one();
                std::future::pending().await
            } else {
                Ok(())
            }
        })
    }

    fn cancel_ask<'a>(&'a self, id: &'a str) -> AdapterCall<'a, ()> {
        Box::pin(async move {
            self.withdrawn.lock().unwrap().push(native(id).into());
            Ok(())
        })
    }
}

#[test]
#[ignore = "Fixture subprocess launched by the real holder"]
fn claude_wire_fixture() {
    // With one test thread the harness starts a "test … " line first: end it, so the next line
    // Claude's reader sees is the first frame.
    println!();
    let args: Vec<_> = env::args().collect();
    let resume = args
        .iter()
        .position(|arg| arg == "--resume")
        .map(|index| args[index + 1].clone());
    let native = args
        .iter()
        .position(|arg| arg == "--resume" || arg == "--session-id")
        .map(|index| args[index + 1].clone())
        .unwrap();
    // Claude Code's transcript keeps each user message it takes, by the UUID it was sent with.
    let transcript = {
        let home = env::var_os("HOME")
            .or_else(|| env::var_os("USERPROFILE"))
            .unwrap();
        let folder = PathBuf::from(home).join(".claude/projects/fixture-project");
        fs::create_dir_all(&folder).unwrap();
        folder.join(format!("{native}.jsonl"))
    };
    let took = |input: &Value| {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&transcript)
            .unwrap();
        // Keep the thread and the words alongside the ID. A stray send,
        // including one to another thread, must be identifiable on failure.
        let row = json!({
            "type": "user", "uuid": input["uuid"], "sessionId": native,
            "pid": std::process::id(), "text": input["message"]["content"][0]["text"],
        });
        writeln!(file, "{row}").unwrap();
    };
    let ask = json!({
        "type":"control_request","request_id":"approval","request":{
            "subtype":"can_use_tool","tool_name":"Bash","input":{"command":"echo fixture"},
            "tool_use_id":"tool-approve","permission_suggestions":[{
                "type":"addRules","destination":"localSettings","behavior":"allow","rules":[]
            }]
        }
    });
    let mut open = false;
    let mut own = false;
    let mut own_waiting = false;
    let mut update_approval = false;
    let mut slow = None;
    let mut quiet = None;
    let mut steered = None;
    let mut late_task = false;
    let mut merged = false;
    let mut printed: Option<(Value, Value)> = None;
    for line in io::stdin().lock().lines() {
        let message: Value = serde_json::from_str(&line.unwrap()).unwrap();
        match message["type"].as_str() {
            Some("control_request") => {
                let pending = if open && message["request"]["subtype"] == "initialize" {
                    vec![ask.clone()]
                } else {
                    Vec::new()
                };
                emit(json!({"type":"control_response","response":{
                    "subtype":"success","request_id":message["request_id"],"response":{},
                    "pending_permission_requests":pending
                }}));
                if own_waiting && message["request"]["subtype"] == "initialize" {
                    own_waiting = false;
                    own = false;
                    old_own_result();
                }
                if open && message["request"]["subtype"] == "initialize" {
                    emit(json!({"type":"control_cancel_request","request_id":"old-hook"}));
                    emit(ask.clone());
                }
                if merged && message["request"]["subtype"] == "interrupt" {
                    fs::write(
                        PathBuf::from(env::var_os("HOME").unwrap()).join("merged-turn-interrupted"),
                        "interrupted",
                    )
                    .unwrap();
                }
                if late_task && message["request"]["subtype"] == "interrupt" {
                    kuvo_store::files::write_atomic(
                        &PathBuf::from(env::var_os("HOME").unwrap()).join("finish-late-native"),
                        b"stopped",
                    )
                    .unwrap();
                }
                if open && message["request"]["subtype"] == "interrupt" {
                    open = false;
                    emit(json!({"type":"control_cancel_request","request_id":"approval"}));
                    emit(
                        json!({"type":"result","subtype":"error_during_execution","is_error":true}),
                    );
                }
            }
            Some("user") if message["priority"] == "next" => {
                if let Some(first) = quiet.take() {
                    result(vec![first]);
                    took(&message);
                    emit(json!({"type":"assistant","message":{"id":"tests","model":"haiku","content":[
                        {"type":"tool_use","id":"long-call","name":"Bash","input":{"command":"make test"}}]}}));
                    let uuid = message["uuid"].clone();
                    std::thread::spawn(move || {
                        wait_for_file("quiet-call-over");
                        emit(json!({"type":"user","message":{"role":"user","content":[
                            {"type":"tool_result","tool_use_id":"long-call","content":"ok"}]}}));
                        assistant("tests-over", "The tests pass");
                        result(vec![uuid]);
                    });
                } else if let Some(first) = slow.as_ref() {
                    if let Some(steered) = steered.take() {
                        took(&steered);
                        took(&message);
                        assistant("slow-next", "Both steers answered");
                        result(vec![steered["uuid"].clone(), message["uuid"].clone()]);
                        slow = None;
                    } else {
                        steered = Some(message);
                        emit(json!({"type":"result","subtype":"success","is_error":false,
                            "user_message_uuids":[first], "modelUsage":{"haiku":{"contextWindow":120000}}}));
                    }
                } else if message["message"]["content"][0]["text"] == "withdraw" {
                    emit(json!({"type":"control_cancel_request", "request_id":"approval"}));
                    open = false;
                    took(&message);
                    result(vec![message["uuid"].clone()]);
                } else {
                    assert!(steered.is_none(), "a message reached the CLI twice");
                    steered = Some(message);
                }
            }
            Some("user") => {
                took(&message);
                let text = message["message"]["content"][0]["text"].as_str().unwrap();
                match text {
                    "wait for a check that joins a message" => {
                        emit(json!({"type":"system","subtype":"init","session_id":INITIAL}));
                        emit(
                            json!({"type":"assistant","message":{"id":"joined-start","model":"haiku","content":[{"type":"tool_use","id":"joined-call","name":"Bash","input":{"command":"echo check","run_in_background":true}}]}}),
                        );
                        emit(
                            json!({"type":"system","subtype":"task_started","task_id":"joined-task","task_type":"local_bash","tool_use_id":"joined-call","description":"joined check","is_backgrounded":true}),
                        );
                        emit(
                            json!({"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"joined-task","task_type":"local_bash","description":"joined check"}]}),
                        );
                        assistant("joined-waiting", "Waiting for the check.");
                        result(vec![message["uuid"].clone()]);
                        std::thread::spawn(|| {
                            wait_for_file("end-check");
                            emit(
                                json!({"type":"system","subtype":"task_notification","task_id":"joined-task","tool_use_id":"joined-call","status":"completed","summary":"the joined check passed"}),
                            );
                            emit(
                                json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}),
                            );
                        });
                    }
                    question if question.starts_with("ordinary question after the check") => {
                        assert!(
                            question.contains("the joined check passed"),
                            "the notice was not sent with the message"
                        );
                        assert!(!merged, "the message reached Claude twice");
                        merged = true;
                        let uuid = message["uuid"].clone();
                        // Claude Code takes its turns one at a time, and its own came first. Such
                        // a turn answers no message, so its frames carry no user_message_uuids.
                        std::thread::spawn(move || {
                            assistant("joined-own", "Claude handled the check itself");
                            emit(json!({"type":"result","subtype":"success","is_error":false}));
                            wait_for_file("answer-question");
                            emit(
                                json!({"type":"assistant","user_message_uuid":uuid,"user_message_uuids":[uuid],"message":{"id":"joined-answer","model":"haiku","content":[{"type":"text","text":"the ordinary question is answered"}]}}),
                            );
                            result(vec![uuid]);
                        });
                    }
                    "wait for a task that ends late" => {
                        late_task = true;
                        emit(json!({"type":"system","subtype":"init","session_id":INITIAL}));
                        emit(
                            json!({"type":"assistant","message":{"id":"late-start","model":"haiku","content":[{"type":"tool_use","id":"late-call","name":"Bash","input":{"command":"echo late","run_in_background":true}}]}}),
                        );
                        emit(
                            json!({"type":"system","subtype":"task_started","task_id":"late-task","task_type":"local_bash","tool_use_id":"late-call","description":"late fixture task","is_backgrounded":true}),
                        );
                        emit(
                            json!({"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"late-task","task_type":"local_bash"}]}),
                        );
                        assistant("late-waiting", "Waiting for the task.");
                        result(vec![message["uuid"].clone()]);
                        std::thread::spawn(late_task_fixture);
                    }
                    notification if notification.contains("late fixture task completed") => {
                        fs::write(
                            PathBuf::from(env::var_os("HOME").unwrap()).join("late-task-repeated"),
                            "repeated",
                        )
                        .unwrap();
                        assistant("late-repeated", "the result is handled again");
                        result(vec![message["uuid"].clone()]);
                    }
                    "wait for two background commands" | "wait for two fallback commands" => {
                        let fallback_only = text == "wait for two fallback commands";
                        emit(json!({"type":"system","subtype":"init","session_id":INITIAL}));
                        for id in ["A", "B"] {
                            let call = format!("call-{id}");
                            emit(
                                json!({"type":"assistant","message":{"id":format!("background-{id}"),"model":"haiku","content":[{"type":"tool_use","id":call,"name":"Bash","input":{"command":format!("echo {id}"),"run_in_background":true}}]}}),
                            );
                            emit(
                                json!({"type":"system","subtype":"task_started","task_id":id,"task_type":"local_bash","tool_use_id":call,"description":format!("fixture task {id}"),"is_backgrounded":true}),
                            );
                        }
                        emit(
                            json!({"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"A","task_type":"local_bash"},{"task_id":"B","task_type":"local_bash"}]}),
                        );
                        assistant("waiting-multiple", "Waiting for both tasks.");
                        result(vec![message["uuid"].clone()]);
                        std::thread::spawn(move || {
                            wait_for_file("task-done");
                            emit(
                                json!({"type":"system","subtype":"task_notification","task_id":"A","tool_use_id":"call-A","status":"completed","summary":"fixture task A completed"}),
                            );
                            if !fallback_only {
                                emit(
                                    json!({"type":"system","subtype":"turn_starting","mode":"task-notification","task_id":"B"}),
                                );
                            }
                            emit(
                                json!({"type":"system","subtype":"task_notification","task_id":"B","tool_use_id":"call-B","status":"completed","summary":"fixture task B completed"}),
                            );
                            emit(
                                json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}),
                            );
                            let late_native = fallback_only
                                && PathBuf::from(env::var_os("HOME").unwrap())
                                    .join("native-after-admission")
                                    .exists();
                            if late_native {
                                wait_for_file("late-native-B");
                                emit(
                                    json!({"type":"system","subtype":"turn_starting","mode":"task-notification","task_id":"B"}),
                                );
                            }
                            if !fallback_only || late_native {
                                assistant("native-B", "native task B handled");
                                wait_for_file("finish-native-B");
                                result(Vec::new());
                            }
                        });
                    }
                    notification
                        if notification.contains("fixture task A completed")
                            && notification.contains("fixture task B completed") =>
                    {
                        let marker =
                            PathBuf::from(env::var_os("HOME").unwrap()).join("gathered-background");
                        assert!(
                            !marker.exists(),
                            "the gathered completions reached Claude twice"
                        );
                        fs::write(marker, "once").unwrap();
                        assistant("gathered", "both fallback results handled");
                        result(vec![message["uuid"].clone()]);
                    }
                    "user message while results gather" => {
                        emit(json!({"type":"system","subtype":"status","status":"requesting"}));
                        assistant("user-race", "user message handled");
                        result(vec![message["uuid"].clone()]);
                    }
                    notification if notification.contains("fixture task A completed") => {
                        assert!(
                            !notification.contains("fixture task B completed"),
                            "B's native turn already handled it"
                        );
                        assistant("fallback-A", "fallback task A handled");
                        result(vec![message["uuid"].clone()]);
                    }
                    "wait for a background command" | "wait for a background subagent" => {
                        let native = text.ends_with("subagent");
                        let (tool, input, task_type) = if native {
                            (
                                "Agent",
                                json!({"description":"Review","prompt":"Check the change","subagent_type":"general-purpose","run_in_background":true}),
                                "local_agent",
                            )
                        } else {
                            (
                                "Bash",
                                json!({"command":"echo fixture","run_in_background":true}),
                                "local_bash",
                            )
                        };
                        emit(json!({"type":"system","subtype":"init","session_id":INITIAL}));
                        emit(
                            json!({"type":"assistant","message":{"id":"background","model":"haiku","content":[{"type":"tool_use","id":"background-call","name":tool,"input":input}]}}),
                        );
                        emit(
                            json!({"type":"system","subtype":"task_started","task_id":"background-task","task_type":task_type,"tool_use_id":"background-call","description":"fixture task","is_backgrounded":true}),
                        );
                        emit(
                            json!({"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"background-task","task_type":task_type,"description":"fixture task"}]}),
                        );
                        assistant("waiting", "Waiting for the background task.");
                        let uuid = message["uuid"].clone();
                        if native {
                            result(vec![uuid.clone()]);
                        }
                        std::thread::spawn(move || {
                            wait_for_file("task-done");
                            if !native {
                                // The background list can clear before the exact notification.
                                emit(
                                    json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}),
                                );
                                wait_for_file("allow-task-notification");
                                result(vec![uuid]);
                            }
                            if native {
                                // Native task delivery can start before its lifecycle notification.
                                emit(
                                    json!({"type":"system","subtype":"turn_starting","mode":"task-notification","task_id":"background-task"}),
                                );
                            }
                            let failed = PathBuf::from(env::var_os("HOME").unwrap())
                                .join("failed-completion")
                                .exists();
                            emit(
                                json!({"type":"system","subtype":"task_notification","task_id":"background-task","tool_use_id":"background-call","status":if failed {"failed"} else {"completed"},"summary":if failed {"fixture task failed"} else {"fixture task completed"}}),
                            );
                            if native {
                                emit(
                                    json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}),
                                );
                            }
                            if native {
                                fs::write(
                                    PathBuf::from(env::var_os("HOME").unwrap())
                                        .join("native-notification"),
                                    "started",
                                )
                                .unwrap();
                                emit(
                                    json!({"type":"system","subtype":"session_state_changed","state":"running"}),
                                );
                                if PathBuf::from(env::var_os("HOME").unwrap())
                                    .join("handover-mode")
                                    .exists()
                                {
                                    // Control requests are live-only; issue this barrier only after the new
                                    // resident has attached, so it proves the prior state frame was replayed.
                                    wait_for_file("handover-attached");
                                }
                                emit(
                                    json!({"type":"control_request","request_id":"native-barrier","request":{"subtype":"fixture_barrier"}}),
                                );
                                wait_for_file("native-assistant-go");
                                assistant("notification", "background notification received");
                                wait_for_file("finish-notification");
                                result(Vec::new());
                            }
                        });
                    }
                    notification
                        if notification.contains("fixture task completed")
                            || notification.contains("fixture task failed") =>
                    {
                        if PathBuf::from(env::var_os("HOME").unwrap())
                            .join("native-notification")
                            .exists()
                        {
                            fs::write(
                                PathBuf::from(env::var_os("HOME").unwrap())
                                    .join("duplicate-notification"),
                                "duplicate",
                            )
                            .unwrap();
                            panic!("Native notification was delivered twice");
                        }
                        assistant("notification", "background notification received");
                        wait_for_file("finish-notification");
                        result(vec![message["uuid"].clone()]);
                    }
                    "die mid-turn" => {
                        emit(json!({"type":"system","subtype":"init","session_id":INITIAL}));
                        assistant("partial", "Started before restart");
                        fs::write(
                            PathBuf::from(env::var_os("HOME").unwrap()).join("accepted"),
                            std::process::id().to_string(),
                        )
                        .unwrap();
                    }
                    continuation if continuation.contains("previous step was interrupted") => {
                        assert_eq!(
                            resume.as_deref(),
                            Some(INITIAL),
                            "the restarted Claude must resume its native conversation"
                        );
                        fs::write(
                            PathBuf::from(env::var_os("HOME").unwrap()).join("resumed"),
                            std::process::id().to_string(),
                        )
                        .unwrap();
                        assistant("continued", "Finished after restart");
                        result(vec![message["uuid"].clone()]);
                    }
                    "/clear" => {
                        emit(
                            json!({"type":"conversation_reset","session_id":INITIAL,"new_conversation_id":CLEARED}),
                        );
                        result(Vec::new());
                    }
                    "exit with error" => {
                        eprintln!("Could not authenticate with Bearer fixture.secret");
                        std::process::exit(1);
                    }
                    "turn the sign-in away" => {
                        let words = "Failed to authenticate: OAuth session expired and could not be refreshed";
                        emit(
                            json!({"type":"assistant","error":"authentication_failed","message":{
                                "id":"refused","model":"haiku","content":[{"type":"text","text":words}]
                            }}),
                        );
                        emit(
                            json!({"type":"result","subtype":"success","is_error":true,"result":words,
                            "user_message_uuids":[message["uuid"]]}),
                        );
                    }
                    "hear the limits" | "hear the limits after a sign-in" => {
                        if text.ends_with("sign-in") {
                            let home = env::var_os("HOME")
                                .or_else(|| env::var_os("USERPROFILE"))
                                .unwrap();
                            fs::write(
                                PathBuf::from(home).join(".claude.json"),
                                json!({"oauthAccount": {"accountUuid": "C-3"}}).to_string(),
                            )
                            .unwrap();
                        }
                        emit(json!({"type":"rate_limit_event","rate_limit_info":{
                            "status":"allowed","rateLimitType":"five_hour","utilization":0.3,
                            "unifiedWindows":{
                                "five_hour":{"utilization":0.3,"resetsAt":1_794_100_000},
                                "seven_day":{"utilization":0.81,"resetsAt":1_794_200_000}
                            }
                        }}));
                        result(vec![message["uuid"].clone()]);
                    }
                    "resume" => {
                        assistant("resume", &format!("resumed {}", resume.as_deref().unwrap()));
                        result(Vec::new());
                    }
                    // The settings it was started with (`--settings`), as it reads them.
                    "which skills are off" => {
                        let settings = args
                            .iter()
                            .position(|arg| arg == "--settings")
                            .map_or_else(|| "none".to_owned(), |index| args[index + 1].clone());
                        assistant("skills-off", &settings);
                        result(vec![message["uuid"].clone()]);
                    }
                    "two long outputs" => {
                        for name in ["A", "B"] {
                            emit(json!({"type":"control_request","request_id":format!("{name} {}", message["uuid"]),"request":{
                                "subtype":"hook_callback","callback_id":"kuvo-post-tool-use","tool_use_id":name,"input":{
                                    "hook_event_name":"PostToolUse","session_id":native,"tool_name":"Bash","tool_input":{"command":"make"},
                                    "tool_response":{"stdout":long_print(name),"stderr":"","interrupted":false,"isImage":false}
                                }
                            }}));
                        }
                        let limit = env::var("BASH_MAX_OUTPUT_LENGTH").ok();
                        printed = Some((message["uuid"].clone(), json!({"limit":limit})));
                    }
                    "slow steer" => {
                        slow = Some(message["uuid"].clone());
                        assistant("slow-first", "Working on the first prompt");
                    }
                    "answer as a message comes" => {
                        quiet = Some(message["uuid"].clone());
                        assistant("quiet-first", "Here it is");
                    }
                    "leave own turn" => {
                        assistant("first", "First prompt");
                        result(vec![message["uuid"].clone()]);
                        own = true;
                        assistant("own", "Continuing by myself");
                    }
                    "approve during update" => {
                        update_approval = true;
                        open = true;
                        emit(ask.clone());
                        let mut late = ask.clone();
                        late["request_id"] = json!("approval-late");
                        late["request"]["tool_use_id"] = json!("tool-approve-late");
                        let gate =
                            PathBuf::from(env::var_os("HOME").unwrap()).join("send-late-approval");
                        std::thread::spawn(move || {
                            while !gate.exists() {
                                std::thread::sleep(Duration::from_millis(5));
                            }
                            emit(late);
                        });
                    }
                    "reply while a background subagent asks" => {
                        assistant("reply", "Here's my answer");
                        result(vec![message["uuid"].clone()]);
                        // As Claude Code says it around the subagent's permission request.
                        for state in ["requires_action", "running"] {
                            emit(json!({"type":"system","subtype":"session_state_changed",
                                "state":state,"sdk_host_only":true,"session_id":native}));
                        }
                        emit(json!({"type":"control_request","request_id":"native-barrier",
                            "request":{"subtype":"fixture_barrier"}}));
                    }
                    "answer after the subagent asked" => {
                        assistant("next", "And the next one");
                        result(vec![message["uuid"].clone()]);
                    }
                    "answer next prompt" => {
                        assert!(own, "the old native turn must still be ending");
                        own = false;
                        old_own_result();
                    }
                    "answer next prompt after replacement" => {
                        assert!(own, "the old native turn must still be ending");
                        own_waiting = true;
                    }
                    _ => {
                        emit(json!({"type":"system","subtype":"init","session_id":INITIAL}));
                        assistant("first", "starts here");
                        if text == "ask and reply" {
                            emit(
                                json!({"type":"control_request","request_id":"old-hook","request":{
                                    "subtype":"hook_callback","callback_id":"kuvo-pre-tool-use",
                                    "input":{"hook_event_name":"PreToolUse","tool_name":"Bash",
                                        "tool_input":{"command":"echo fixture"},"tool_use_id":"tool-hook"}
                                }}),
                            );
                        }
                        emit(ask.clone());
                        open = true;
                    }
                }
            }
            Some("control_response") if message["response"]["request_id"] == "native-barrier" => {
                fs::write(
                    PathBuf::from(env::var_os("HOME").unwrap()).join("native-running-ack"),
                    "ack",
                )
                .unwrap();
            }
            // Stopped while it asked: it's told no.
            Some("control_response") if message["response"]["response"]["behavior"] == "deny" => {
                assert!(!open);
                assert_eq!(message["response"]["request_id"], "approval");
            }
            Some("control_response") if printed.is_some() => {
                let (uuid, told) = printed.as_mut().unwrap();
                let name = &message["response"]["request_id"].as_str().unwrap()[..1];
                told[name] = message["response"]["response"].clone();
                if told["A"].is_object() && told["B"].is_object() {
                    assistant("long-told", &told.to_string());
                    result(vec![uuid.clone()]);
                    printed = None;
                }
            }
            Some("control_response") => {
                assert!(open);
                if update_approval {
                    let name = message["response"]["request_id"].as_str().unwrap();
                    assert!(matches!(name, "approval" | "approval-late"));
                    assert_eq!(message["response"]["response"]["behavior"], "allow");
                    let root = PathBuf::from(env::var_os("HOME").unwrap());
                    kuvo_store::files::write_atomic(
                        &root.join(format!("{name}-during-update")),
                        b"allow",
                    )
                    .unwrap();
                    if name == "approval-late" {
                        update_approval = false;
                        open = false;
                        result(Vec::new());
                    }
                    continue;
                }
                assert_eq!(message["response"]["request_id"], "approval");
                assert_eq!(message["response"]["response"]["behavior"], "allow");
                assert_eq!(
                    message["response"]["response"]["updatedPermissions"][0]["destination"],
                    "session"
                );
                open = false;
                result(Vec::new());
                let steered = steered.take().unwrap();
                took(&steered);
                assistant("second", "second message answered");
                result(vec![steered["uuid"].clone()]);
            }
            _ => panic!("unexpected fixture input"),
        }
    }
}

// The controller, holder and new resident set the pace. A detached worker
// timing out on its own would silently drop the remaining protocol frames.
#[tokio::main(flavor = "current_thread")]
async fn late_task_fixture() {
    let home = PathBuf::from(env::var_os("HOME").unwrap());
    let gate = async |name: &str| {
        let path = home.join(name);
        let mut files = kuvo_os::watch::FileSet::new(Default::default());
        files.set_files(vec![path.clone()]);
        loop {
            if let Some(bytes) = kuvo_store::files::read(&path).unwrap() {
                break String::from_utf8(bytes).unwrap();
            }
            files.changed().await;
        }
    };
    gate("start-late-native").await;
    emit(
        json!({"type":"system","subtype":"turn_starting","mode":"task-notification","task_id":"late-task"}),
    );
    assistant("late-native", "the result is handled");
    match gate("finish-late-native").await.as_str() {
        "stopped" => emit(json!({"type":"result","subtype":"error_during_execution","is_error":true})),
        "done" => result(Vec::new()),
        other => panic!("unexpected end of native turn: {other:?}"),
    }
    gate("end-late-task").await;
    emit(
        json!({"type":"system","subtype":"task_notification","task_id":"late-task","tool_use_id":"late-call","status":"completed","summary":"late fixture task completed"}),
    );
    emit(
        json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}),
    );
}

fn wait_for_file(name: &str) {
    let file = PathBuf::from(env::var_os("HOME").unwrap()).join(name);
    let start = Instant::now();
    while !file.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "waiting for {name}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn old_own_result() {
    emit(json!({"type":"result","subtype":"error_during_execution","is_error":true}));
    assistant("next", "Your next prompt");
    emit(json!({"type":"result","subtype":"success","is_error":false}));
}

fn assistant(id: &str, text: &str) {
    emit(
        json!({"type":"assistant","message":{"id":id,"model":"haiku","content":[{"type":"text","text":text}]}}),
    );
}

fn result(ids: Vec<Value>) {
    emit(json!({"type":"result","subtype":"success","is_error":false,"user_message_uuids":ids}));
}

fn emit(value: Value) {
    let mut out = io::stdout().lock();
    writeln!(out, "{value}").unwrap();
    out.flush().unwrap();
}
