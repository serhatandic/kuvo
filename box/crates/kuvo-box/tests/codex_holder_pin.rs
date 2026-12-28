//! A held agent keeps draining output even when its replay journal fills.
//!
//! Real: the Rust holder, the Codex adapter's adoption through `Runtime::activate`, a scratch home
//! (the scenario runs in a child process with its own HOME). Stand-in: this test binary as the
//! app-server, which sends far more than the holder's journal or its pipe can keep.
#![cfg(unix)]

use kuvo_agents::{
    accounts::AgentKind,
    codex::CodexFactory,
    hold::{HoldKind, Limits, Output, Start},
    roster::Factory,
    runtime::Runtime,
};
use kuvo_os::platform::Environment;
use kuvo_store::home::Home;
use serde_json::json;
use std::{
    collections::HashMap,
    env, fs,
    io::BufRead,
    path::PathBuf,
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

const LINES: usize = 512;
const PADDING: usize = 1000;

#[test]
fn detached_pinned_holder_drains_a_long_stream_and_reports_a_gap() {
    run("detached");
}

#[test]
fn attached_holder_trims_acknowledged_output_during_a_long_stream() {
    run("attached");
}

#[test]
fn a_stalled_controller_gets_a_gap_without_stalling_the_agent() {
    run("slow");
}

#[test]
fn a_gap_replays_the_retained_end_even_if_the_earlier_box_acknowledged_it() {
    run("terminal");
}

#[test]
fn an_old_holder_is_retired_after_its_saved_turn_is_released() {
    run("old");
}

#[test]
#[ignore = "requires HOLDER_TEST_OLD_BINARY pointing to a predecessor build"]
fn a_predecessor_with_an_evicted_request_replays_it_on_adoption() {
    assert!(env::var_os("HOLDER_TEST_OLD_BINARY").is_some());
    run("old-gap");
}

fn run(mode: &str) {
    let root = tempfile::Builder::new()
        .prefix("kc-")
        .tempdir_in("/tmp")
        .unwrap();
    let mut process = Command::new(env::current_exe().unwrap());
    process.env_clear();
    for name in ["HOME", "USERPROFILE", "TMPDIR", "TEMP", "TMP"] {
        process.env(name, root.path());
    }
    if let Some(old) = env::var_os("HOLDER_TEST_OLD_BINARY") {
        process.env("HOLDER_TEST_OLD_BINARY", old);
    }
    let output = process
        .env(
            "HOLDER_TEST_BINARY",
            env::var_os("HOLDER_TEST_RUN_BINARY")
                .unwrap_or_else(|| env!("CARGO_BIN_EXE_kuvo-box").into()),
        )
        .env("HOLDER_TEST_MODE", mode)
        .env("HOLDER_TEST_ROOT", root.path())
        .args([
            "--exact",
            "codex_pin_scenario",
            "--ignored",
            "--nocapture",
            "--quiet",
        ])
        .output()
        .unwrap();
    if !output.status.success() {
        // A scenario that stopped early leaves its holder and app-server running.
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let runtime = Runtime::for_home(&Home::new(root.path().to_owned()).unwrap());
                stop_holders(&runtime).await;
            });
    }
    print!("{}", String::from_utf8_lossy(&output.stdout));
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "launched by the scenario"]
fn codex_pin_scenario() {
    let root = PathBuf::from(env::var_os("HOLDER_TEST_ROOT").unwrap());
    let binary = PathBuf::from(env::var_os("HOLDER_TEST_BINARY").unwrap());
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(scenario(root.clone(), binary));
}

async fn scenario(root: PathBuf, binary: PathBuf) {
    let home = Home::new(root.clone()).unwrap();
    let runtime = Runtime::for_home(&home);
    let mut environment: Environment = env::vars_os().collect();
    environment.insert("HOLDER_TEST_ROOT".into(), root.as_os_str().into());
    // The earlier resident: a turn under way in Codex's app-server, its holder's journal kept for
    // the next resident, which is then not there for a while.
    let mode = env::var("HOLDER_TEST_MODE").unwrap();
    let old_binary = (mode == "old" || mode == "old-gap")
        .then(|| env::var_os("HOLDER_TEST_OLD_BINARY"))
        .flatten()
        .map(PathBuf::from);
    let mut earlier = runtime
        .holders()
        .start(
            old_binary.as_deref().unwrap_or(&binary),
            Start {
                command: vec![
                    env::current_exe().unwrap(),
                    "--exact".into(),
                    "codex_pin_app_server".into(),
                    "--ignored".into(),
                    "--nocapture".into(),
                    "--quiet".into(),
                ],
                cwd: Some(root.clone()),
                env: environment,
                kind: HoldKind::JsonRpc,
                meta: json!({
                    "kind": "codex",
                    "provider": "codex-cli",
                    "initialized": true,
                    "turns": {"thread": {"session": "ses_pinned", "from": 0, "turn": "msg_pinned"}},
                })
                .as_object()
                .unwrap()
                .clone(),
                portable_requests: None,
                limits: Limits {
                    journal_bytes: Some(16_000),
                    ..Limits::default()
                },
            },
        )
        .await
        .unwrap();
    let id = earlier.holder_id.clone();
    let journal = root.join("run/agents/hold").join(format!("{id}.journal"));
    let record_path = journal.with_extension("json");
    if mode == "attached" {
        // No active turn requires history here. Drive one batch at a time so the holder
        // knows it was received before the next batch starts.
        earlier
            .input
            .note(json!({"turns":{}}).as_object().unwrap().clone())
            .await
            .unwrap();
        let mut max_bytes = 0;
        for batch in 0..64 {
            earlier.input.write("batch").await.unwrap();
            let mut received = 0;
            loop {
                let frame = tokio::time::timeout(Duration::from_secs(5), earlier.output.next())
                    .await
                    .unwrap()
                    .unwrap();
                if let Output::Line { sequence, line, .. } = frame {
                    earlier.input.acknowledge(sequence).await.unwrap();
                    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) {
                        if value["method"] == "fixture/noise" {
                            received += 1;
                        }
                        if value["method"] == "fixture/end" {
                            break;
                        }
                    }
                }
            }
            assert_eq!(received, 8, "batch {batch}");
            // A metadata write is a barrier after the acknowledgements.
            earlier
                .input
                .note(json!({"batch":batch}).as_object().unwrap().clone())
                .await
                .unwrap();
            wait_for("acknowledgements to be handled", || {
                let value: serde_json::Value =
                    serde_json::from_slice(&fs::read(&record_path).unwrap()).unwrap();
                value["meta"]["batch"] == batch
            })
            .await;
            let bytes = fs::metadata(&journal).unwrap().len();
            max_bytes = max_bytes.max(bytes);
            assert!(
                bytes <= 1_000,
                "journal did not trim acknowledged lines in batch {batch}: {bytes} bytes"
            );
        }
        // A single large acknowledged line should not stick around to preserve a smaller tail.
        earlier.input.write("large").await.unwrap();
        let Output::Line { sequence, line, .. } = earlier.output.next().await.unwrap() else {
            panic!("large output missing");
        };
        assert_eq!(line.len(), 15_000);
        earlier.input.acknowledge(sequence).await.unwrap();
        earlier
            .input
            .note(json!({"largeAcked":true}).as_object().unwrap().clone())
            .await
            .unwrap();
        wait_for("large acknowledgment to be handled", || {
            let value: serde_json::Value =
                serde_json::from_slice(&fs::read(&record_path).unwrap()).unwrap();
            value["meta"]["largeAcked"] == true
        })
        .await;
        assert_eq!(fs::metadata(&journal).unwrap().len(), 0);
        // A pinned active turn keeps its acknowledged range while it fits, then
        // releases it immediately even if a prepared update did not go ahead.
        earlier.input.note(json!({"turns":{"thread":{"session":"ses_pinned","from":sequence,"turn":"msg_pinned"}}}).as_object().unwrap().clone()).await.unwrap();
        earlier.input.prepare(sequence).await.unwrap();
        assert!(matches!(
            earlier.output.next().await.unwrap(),
            Output::Prepared { prepared: true }
        ));
        earlier.input.write("batch").await.unwrap();
        let last = loop {
            if let Output::Line { sequence, line, .. } = earlier.output.next().await.unwrap() {
                earlier.input.acknowledge(sequence).await.unwrap();
                if line.contains("fixture/end") {
                    break sequence;
                }
            }
        };
        assert!(
            fs::metadata(&journal).unwrap().len() > 8_000,
            "active turn's replay should still be available"
        );
        earlier
            .input
            .note(json!({"turns":{}}).as_object().unwrap().clone())
            .await
            .unwrap();
        wait_for("active-turn journal to trim at completion", || {
            fs::metadata(&journal).unwrap().len() == 0
        })
        .await;
        drop(earlier);
        let record = runtime.holders().records().await.unwrap().pop().unwrap();
        let next = runtime
            .holders()
            .adopt(&record, kuvo_agents::hold::Replay::Idle)
            .await
            .unwrap();
        let (rpc, _incoming) =
            kuvo_agents::rpc::Rpc::over(next, kuvo_agents::rpc::Options::default());
        assert_eq!(
            rpc.seen(),
            last,
            "a new turn after an idle adoption must not start replay at zero"
        );
        drop(rpc);
        println!(
            "64 batches, 512 notifications; largest journal after acknowledgements: {max_bytes} bytes"
        );
    } else if mode == "terminal" {
        // Transport receipt does not mean the resident's turn writer durably
        // saved the completion. It must still get the retained end on recovery.
        for _ in 0..64 {
            earlier.input.write("batch").await.unwrap();
            loop {
                if let Output::Line { line, sequence, .. } = earlier.output.next().await.unwrap() {
                    earlier.input.acknowledge(sequence).await.unwrap();
                    if line.contains("fixture/end") {
                        break;
                    }
                }
            }
        }
        earlier.input.write("complete").await.unwrap();
        let terminal = loop {
            if let Output::Line { line, sequence, .. } = earlier.output.next().await.unwrap() {
                earlier.input.acknowledge(sequence).await.unwrap();
                if line.contains("fixture/completed") {
                    break sequence;
                }
            }
        };
        earlier.input.prepare(0).await.unwrap();
        assert!(matches!(
            earlier.output.next().await.unwrap(),
            Output::Prepared { prepared: true }
        ));
        let child = earlier.welcome.child;
        drop(earlier);
        let record = runtime.holders().records().await.unwrap().pop().unwrap();
        let mut next = runtime
            .holders()
            .adopt(&record, kuvo_agents::hold::Replay::Recover(0))
            .await
            .unwrap();
        assert!(next.welcome.gap);
        assert_eq!(next.welcome.child, child);
        assert!(
            next.cursor < terminal,
            "recovery skipped the retained completion by using a transport acknowledgement"
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Output::Line { line, sequence, .. } = next.output.next().await.unwrap() {
                    if line.contains("fixture/completed") {
                        assert_eq!(sequence, terminal);
                        break;
                    }
                }
            }
        })
        .await
        .expect("the retained terminal event was not replayed");
    } else if mode == "old-gap" {
        earlier.input.write("ask").await.unwrap();
        loop {
            if let Output::Line { line, sequence, .. } = earlier.output.next().await.unwrap() {
                earlier.input.acknowledge(sequence).await.unwrap();
                if line.contains("fixture/ask") {
                    break;
                }
            }
        }
        for _ in 0..64 {
            earlier.input.write("batch").await.unwrap();
            loop {
                if let Output::Line { line, sequence, .. } = earlier.output.next().await.unwrap() {
                    earlier.input.acknowledge(sequence).await.unwrap();
                    if line.contains("fixture/end") {
                        break;
                    }
                }
            }
        }
        drop(earlier);
        let record = runtime.holders().records().await.unwrap().pop().unwrap();
        assert!(!record.bounded_journal());
        let mut next = runtime
            .holders()
            .adopt(&record, kuvo_agents::hold::Replay::Recover(0))
            .await
            .unwrap();
        assert!(next.welcome.gap);
        assert!(next.welcome.generation > record.generation + 1);
        assert!(
            matches!(next.output.next().await.unwrap(), Output::Line { again: true, line, .. } if line.contains("fixture/ask"))
        );
        next.input
            .write(json!({"id":17,"result":{}}).to_string())
            .await
            .unwrap();
    } else if mode == "detached" || mode == "slow" {
        earlier.input.prepare(0).await.unwrap();
        loop {
            if let Output::Prepared { prepared } = earlier.output.next().await.unwrap() {
                assert!(prepared);
                break;
            }
        }
        let mut stalled = if mode == "slow" {
            Some(earlier)
        } else {
            drop(earlier);
            None
        };
        // Observe the pinned journal without reading the controller. Each
        // evicted prefix requires a real file replacement. A progressing
        // stream must never look stalled just because the disk is busy.
        let written = root.join("written");
        let mut changes = kuvo_os::watch::FileSet::new(Default::default());
        changes.set_files(vec![journal.clone(), written.clone()]);
        fs::write(root.join("go"), "").unwrap();
        let mut max_bytes = 0;
        let mut drained = 0;
        let stall = Duration::from_secs(10);
        let mut deadline = tokio::time::Instant::now() + stall;
        loop {
            tokio::select! {
                biased;
                // Rechecking the journal never extends the stall deadline.
                _ = tokio::time::sleep_until(deadline) => {
                    panic!("holder stopped draining (notifications seen: {drained})")
                }
                _ = changes.changed() => {}
                // macOS can defer the write event until the holder closes the journal.
                _ = tokio::time::sleep(Duration::from_millis(50)) => {}
            }
            max_bytes = max_bytes.max(fs::metadata(&journal).unwrap().len());
            let text = fs::read_to_string(&journal).unwrap();
            max_bytes = max_bytes.max(text.len() as u64);
            if written.exists()
                && text.ends_with('\n')
                && text
                    .lines()
                    .last()
                    .is_some_and(|line| line.contains("fixture/end"))
            {
                break;
            }
            // The last write may be in progress. Only a complete, later
            // notification can restart the stall detector.
            let latest = text.lines().rev().find_map(|line| {
                let frame = serde_json::from_str::<serde_json::Value>(line).ok()?;
                frame["params"]["n"].as_u64()
            });
            if let Some(n) = latest {
                assert!(n < LINES as u64);
                if n + 1 > drained {
                    drained = n + 1;
                    deadline = tokio::time::Instant::now() + stall;
                }
            }
        }
        assert!(
            max_bytes <= 16_000,
            "detached journal grew to {max_bytes} bytes"
        );
        println!("512 {mode} notifications; largest sampled journal: {max_bytes} bytes");
        if let Some(mut controller) = stalled.take() {
            let gap = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    match controller.output.next().await.unwrap() {
                        Output::Refused { refused } => break refused,
                        _ => {}
                    }
                }
            })
            .await
            .expect("stalled reader never got a gap");
            assert!(gap.contains("could not be replayed"));
            assert_eq!(
                controller.output.next().await.unwrap_err().kind(),
                std::io::ErrorKind::UnexpectedEof
            );
        }
        let record = runtime.holders().records().await.unwrap().pop().unwrap();
        let mut next = runtime
            .holders()
            .adopt(&record, kuvo_agents::hold::Replay::Acknowledged)
            .await
            .unwrap();
        assert!(next.welcome.gap);
        assert!(next.welcome.first > 1);
        assert!(fs::metadata(&journal).unwrap().len() <= 16_000);
        let mut recovered_ask = false;
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(5), next.output.next())
                .await
                .unwrap()
                .unwrap();
            if let Output::Refused { refused } = &frame {
                panic!("the retained tail should replay once output is drained: {refused}");
            }
            if let Output::Line { line, again, .. } = frame {
                if line.contains("fixture/ask") {
                    assert!(again, "pending request was outside the retained journal");
                    recovered_ask = true;
                }
                if line.contains("fixture/end") {
                    break;
                }
            }
        }
        assert!(
            recovered_ask,
            "an unanswered request must survive journal eviction"
        );
        let evidence = fs::read_to_string(journal.with_file_name("lifecycle.log")).unwrap();
        assert!(evidence.contains("holder replay gap"));
    } else {
        // The old release's record has no bounded-journal capability. This exercises
        // the actual adapter's retirement path without needing a downloaded release.
        let mut record: serde_json::Value =
            serde_json::from_slice(&fs::read(&record_path).unwrap()).unwrap();
        if old_binary.is_some() {
            assert!(
                record.get("journalPolicy").is_none(),
                "not an old-build holder"
            );
        } else {
            record.as_object_mut().unwrap().remove("journalPolicy");
            fs::write(&record_path, serde_json::to_vec(&record).unwrap()).unwrap();
        }
        drop(earlier);
        let factory = Arc::new(CodexFactory::new(home, binary, None));
        let (roster, failures) = runtime
            .activate(&HashMap::from([(
                AgentKind::Codex,
                factory as Arc<dyn Factory>,
            )]))
            .await
            .unwrap();
        assert!(failures.is_empty(), "{failures:?}");
        let record = runtime.holders().records().await.unwrap().pop().unwrap();
        assert_eq!(record.generation, 2);
        let note = record.turns().unwrap().pop_first().unwrap().1;
        assert!(
            record_path.exists(),
            "old holder was stopped with an active turn"
        );
        roster.all()[0].agent.let_go(&note).await.unwrap();
        // Ordinary idle expiry is five seconds. A legacy holder is deliberately retired at
        // once, rather than waiting for the idle expiry or being reused by another turn.
        let lifecycle = journal.with_file_name("lifecycle.log");
        tokio::time::timeout(
            Duration::from_secs(3),
            wait_for("old holder to be signalled once quiet", || {
                fs::read_to_string(&lifecycle).is_ok_and(|log| {
                    log.lines().any(|line| {
                        serde_json::from_str::<serde_json::Value>(line).is_ok_and(|event| {
                            event["id"] == id && event["event"] == "controller signalled child"
                        })
                    })
                })
            }),
        )
        .await
        .expect("legacy holder was not retired immediately");
        wait_for("old holder to exit", || !record_path.exists()).await;
    }
    stop_holders(&runtime).await;
}

async fn wait_for(what: &str, mut condition: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < until, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn stop_holders(runtime: &Runtime) {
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
                while let Ok(frame) = controller.output.next().await {
                    if matches!(frame, Output::Exited { .. }) {
                        let _ = controller.input.bye().await;
                        let _ = controller.output.next().await;
                        break;
                    }
                }
            }
        }
    })
    .await;
}

/// The app-server: waits to be told, says much more than a journal keeps, then notes it said it all.
#[tokio::test]
#[ignore = "agent process launched by the scenario"]
async fn codex_pin_app_server() {
    let root = PathBuf::from(env::var_os("HOLDER_TEST_ROOT").unwrap());
    let mode = env::var("HOLDER_TEST_MODE").unwrap();
    let padding = "x".repeat(PADDING);
    let burst = |count| {
        for n in 0..count {
            println!(
                "{}",
                json!({"method": "fixture/noise", "params": {"n": n, "pad": padding}})
            );
        }
        println!("{}", json!({"method": "fixture/end"}));
    };
    if mode == "detached" || mode == "slow" {
        // Only the controller can put us in the state this stream tests.
        let go = root.join("go");
        let mut changes = kuvo_os::watch::FileSet::new(Default::default());
        changes.set_files(vec![go.clone()]);
        while !go.exists() {
            changes.changed().await;
        }
        println!("{}", json!({"id":17, "method":"fixture/ask"}));
        burst(LINES);
        fs::write(root.join("written"), "").unwrap();
    }
    for line in std::io::stdin().lock().lines() {
        match line.unwrap().as_str() {
            "batch" => burst(8),
            "large" => println!("{}", "x".repeat(15_000)),
            "ask" => println!("{}", json!({"id":17, "method":"fixture/ask"})),
            "complete" => println!("{}", json!({"method":"fixture/completed"})),
            _ => {}
        }
    }
}
