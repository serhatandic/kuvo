//! A resident taking over Codex's held app-server after an update lets the holder read it again.
//!
//! Real: the Rust holder, the Codex adapter's adoption through `Runtime::activate`, a scratch home
//! (the scenario runs in a child process with its own HOME). Stand-in: this test binary as the
//! app-server, which sends far more than the holder's journal keeps and its pipe holds, but fewer lines than
//! the adapter buffers while the turns it took up are not yet ready.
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

const LINES: usize = 100;
const PADDING: usize = 1000;

#[test]
fn a_held_app_server_kept_for_the_next_resident_is_read_again_once_taken_up() {
    let root = tempfile::Builder::new()
        .prefix("kc-")
        .tempdir_in("/tmp")
        .unwrap();
    let mut process = Command::new(env::current_exe().unwrap());
    process.env_clear();
    for name in ["HOME", "USERPROFILE", "TMPDIR", "TEMP", "TMP"] {
        process.env(name, root.path());
    }
    let output = process
        .env("HOLDER_TEST_BINARY", env!("CARGO_BIN_EXE_kuvo-box"))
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
    let mut earlier = runtime
        .holders()
        .start(
            &binary,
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
                    journal_bytes: Some(8_000),
                    ..Limits::default()
                },
            },
        )
        .await
        .unwrap();
    earlier.input.prepare(0).await.unwrap();
    loop {
        match earlier.output.next().await.unwrap() {
            Output::Prepared { prepared } => {
                assert!(prepared);
                break;
            }
            _ => {}
        }
    }
    drop(earlier);
    // The app-server says more than the kept journal holds: the holder stops reading it.
    fs::write(root.join("go"), "").unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!root.join("written").exists());

    let factory = Arc::new(CodexFactory::new(home, binary, None));
    let (_roster, failures) = runtime
        .activate(&HashMap::from([(
            AgentKind::Codex,
            factory as Arc<dyn Factory>,
        )]))
        .await
        .unwrap();
    assert!(failures.is_empty(), "{failures:?}");

    let until = Instant::now() + Duration::from_secs(15);
    while !root.join("written").exists() && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let read_again = root.join("written").exists();
    stop_holders(&runtime).await;
    assert!(
        read_again,
        "the holder never read the app-server's output again after the next resident took it up"
    );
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
                let _ = controller.input.bye().await;
            }
        }
    })
    .await;
}

/// The app-server: waits to be told, says much more than a journal keeps, then notes it said it all.
#[test]
#[ignore = "agent process launched by the scenario"]
fn codex_pin_app_server() {
    let root = PathBuf::from(env::var_os("HOLDER_TEST_ROOT").unwrap());
    let until = Instant::now() + Duration::from_secs(30);
    while !root.join("go").exists() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    let padding = "x".repeat(PADDING);
    for n in 0..LINES {
        println!(
            "{}",
            json!({"method": "fixture/noise", "params": {"n": n, "pad": padding}})
        );
    }
    fs::write(root.join("written"), "").unwrap();
    for _ in std::io::stdin().lock().lines() {}
}
