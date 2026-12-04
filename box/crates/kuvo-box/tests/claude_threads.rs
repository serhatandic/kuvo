//! The resident adapter and two runtimes share a real Rust holder and a recorded CLI protocol.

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
        PermissionMode, Preflight, Prompt, QuestionAsk, SessionContext, Steer, SteerReceipt,
        TurnEvent, TurnInput, TurnKind, TurnSink, VendorState,
    },
};
use kuvo_store::home::Home;
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};

const INITIAL: &str = "e84dbe6c-64ec-4fbf-aafa-b1ec9db07891";
const CLEARED: &str = "ee376aaf-ec88-40f9-bb24-f292f6e6ad0d";
const SESSION: &str = "ses_claude_holder";

#[test]
fn claude_reconnects_with_the_same_pids_and_answers_an_open_ask_once() {
    run_fixture("reconnect");
}

#[test]
fn a_slow_steer_is_answered_in_the_same_running_turn() {
    run_fixture("slow-steer");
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
fn a_decision_being_answered_reaches_claude_before_replacement() {
    run_fixture("drain-ask");
}

fn run_fixture(case: &str) {
    #[cfg(unix)]
    let root = tempfile::Builder::new()
        .prefix("kc-")
        .tempdir_in("/tmp")
        .unwrap();
    #[cfg(windows)]
    let root = tempfile::Builder::new().prefix("kc-").tempdir().unwrap();
    let bin = root.path().join("bin");
    fs::create_dir(&bin).unwrap();
    write_launcher(&bin);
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
    let output = process
        .env("CLAUDE_FIXTURE_BINARY", binary)
        .env("PATH", bin)
        .env("KUVO_TEST_PATH_ONLY", "1")
        .env("KUVO_SANDBOX", "off")
        .env("CLAUDE_FIXTURE_ROOT", root.path())
        .env("CLAUDE_FIXTURE_CASE", case)
        .args(["--exact", "run_claude_adapter", "--ignored", "--nocapture"])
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

fn write_launcher(bin: &Path) {
    let program = env::current_exe().unwrap();
    let args = "--exact claude_wire_fixture --ignored --nocapture";
    // `claude auth status`: signed in, as Claude Code says even after a run's sign-in was refused.
    let status = r#"{"loggedIn":true,"authMethod":"claude.ai"}"#;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = bin.join("claude");
        fs::write(
            &file,
            format!(
                "#!/bin/sh\nif [ \"$1\" = auth ]; then echo '{status}'; exit 0; fi\nexec '{}' {args} -- \"$@\"\n",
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
            "@if \"%~1\"==\"auth\" (echo {status}& exit /b 0)\r\n@\"{}\" {args} -- %*\r\n",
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
        tokio::time::timeout(Duration::from_secs(40), async {
            match case.as_str() {
                "reconnect" => scenario(root).await,
                "slow-steer" => slow_steer(root).await,
                "own-result" => own_result(root, false).await,
                "own-result-handover" => own_result(root, true).await,
                "drain-ask" => drain_ask(root).await,
                _ => panic!("unexpected fixture case"),
            }
        })
        .await
        .unwrap();
    });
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
        own_turns: Default::default(),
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
impl kuvo_agents::session::AskSink for Sink {
    fn preflight(&self, ask: PermissionAsk, _: bool) -> AdapterCall<'_, Preflight> {
        Box::pin(async move {
            if ask.id == "old-hook" {
                return std::future::pending().await;
            }
            Ok(Preflight::Ask)
        })
    }

    fn permission(&self, ask: PermissionAsk) -> AdapterCall<'_, Decision> {
        Box::pin(async move {
            assert!(
                ask.tool_call_id.as_deref() == Some("tool-approve")
                    || (self.draining && ask.tool_call_id.as_deref() == Some("tool-approve-late"))
            );
            assert_eq!(ask.action, "shell");
            assert_eq!(ask.resources, ["echo fixture"]);
            self.asks.send(ask.id).unwrap();
            self.allow.notified().await;
            if self.draining {
                self.decision_started.notify_one();
                self.complete.notified().await;
            }
            Ok(Decision::Always)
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
            self.withdrawn.lock().unwrap().push(id.into());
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
    let took = |uuid: &Value| {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&transcript)
            .unwrap();
        writeln!(file, "{}", json!({"type":"user","uuid":uuid})).unwrap();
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
    let mut steered = None;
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
                if open && message["request"]["subtype"] == "interrupt" {
                    open = false;
                    emit(json!({"type":"control_cancel_request","request_id":"approval"}));
                    emit(
                        json!({"type":"result","subtype":"error_during_execution","is_error":true}),
                    );
                }
            }
            Some("user") if message["priority"] == "next" => {
                if let Some(first) = slow.as_ref() {
                    if let Some(steered) = steered.take() {
                        took(&steered);
                        took(&message["uuid"]);
                        assistant("slow-next", "Both steers answered");
                        result(vec![steered, message["uuid"].clone()]);
                        slow = None;
                    } else {
                        steered = Some(message["uuid"].clone());
                        emit(json!({"type":"result","subtype":"success","is_error":false,
                            "user_message_uuids":[first], "modelUsage":{"haiku":{"contextWindow":120000}}}));
                    }
                } else if message["message"]["content"][0]["text"] == "withdraw" {
                    emit(json!({"type":"control_cancel_request", "request_id":"approval"}));
                    open = false;
                    took(&message["uuid"]);
                    result(vec![message["uuid"].clone()]);
                } else {
                    assert!(steered.is_none(), "a message reached the CLI twice");
                    steered = Some(message["uuid"].clone());
                }
            }
            Some("user") => {
                took(&message["uuid"]);
                let text = message["message"]["content"][0]["text"].as_str().unwrap();
                match text {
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
                    "slow steer" => {
                        slow = Some(message["uuid"].clone());
                        assistant("slow-first", "Working on the first prompt");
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
            // Stopped while it asked: it's told no.
            Some("control_response") if message["response"]["response"]["behavior"] == "deny" => {
                assert!(!open);
                assert_eq!(message["response"]["request_id"], "approval");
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
                result(vec![steered]);
            }
            _ => panic!("unexpected fixture input"),
        }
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
