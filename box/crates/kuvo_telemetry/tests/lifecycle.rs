//! Routine and agent-task lifecycles kept across a restart, and cleared when sharing is turned off.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use kuvo_telemetry::{
    Analytics, Config,
    catalog::{Agent, RoutineKind, TaskStatus},
    send::now_ms,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

async fn capture() -> (Arc<Mutex<Vec<Value>>>, String) {
    let events = Arc::new(Mutex::new(Vec::<Value>::new()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://127.0.0.1:{}/analytics/v1/batch", listener.local_addr().unwrap().port());
    let kept = events.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let kept = kept.clone();
            tokio::spawn(async move {
                let mut bytes = Vec::new();
                let mut buffer = [0u8; 8192];
                let body = loop {
                    let Ok(read) = stream.read(&mut buffer).await else { return };
                    if read == 0 {
                        return;
                    }
                    bytes.extend_from_slice(&buffer[..read]);
                    let text = String::from_utf8_lossy(&bytes).to_string();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let length: usize = head
                            .lines()
                            .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|n| n.trim().parse().unwrap()))
                            .unwrap_or(0);
                        if body.len() >= length {
                            break body[..length].to_owned();
                        }
                    }
                };
                let batch: Value = serde_json::from_str(&body).unwrap();
                if let Some(list) = batch["events"].as_array() {
                    kept.lock().unwrap().extend(list.iter().cloned());
                }
                let _ = stream
                    .write_all(b"HTTP/1.1 202 Accepted\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}")
                    .await;
            });
        }
    });
    (events, url)
}

#[tokio::test]
async fn routine_and_task_finishes_survive_a_restart_and_are_cleared_when_off() {
    let (events, url) = capture().await;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("analytics");
    std::fs::create_dir_all(&folder).unwrap();
    let config = Config::from_env("0.8.1", {
        let url = url.clone();
        move |name| match name {
            "KUVO_TEST_ANALYTICS_URL" => Some(url.clone()),
            "KUVO_TEST_ANALYTICS_BATCH_MS" => Some("0".into()),
            _ => None,
        }
    });
    let (analytics, _) = Analytics::start(folder.clone(), config);
    analytics.change(None, true).await.unwrap();
    analytics.install();
    let names = |events: &Arc<Mutex<Vec<Value>>>| {
        events.lock().unwrap().iter().map(|event| event["name"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    let since = |events: &Arc<Mutex<Vec<Value>>>, name: &str| {
        events.lock().unwrap().iter().filter(|event| event["name"] == name).cloned().collect::<Vec<_>>()
    };

    // As a new box run finds them: a routine started before the restart and a child task still open.
    let now = now_ms() as i64;
    std::fs::write(folder.join("routines.json"), json!([{"session": "ses_kept", "kind": "watch", "at": now - 5000}]).to_string()).unwrap();
    std::fs::write(folder.join("tasks.json"), json!([{"key": "ses_child", "agent": "claude", "at": now - 3000}]).to_string()).unwrap();

    kuvo_telemetry::routines::ended("ses_kept", true);
    // A resumed child turn closes the original task rather than starting another.
    kuvo_telemetry::tasks::started("ses_child", Some(Agent::Claude));
    kuvo_telemetry::tasks::finished("ses_child", Some(Agent::Claude), TaskStatus::Completed, 0);
    analytics.flush().await;
    assert!(since(&events, "agent_task_started").is_empty(), "{:?}", names(&events));
    let finished = since(&events, "agent_task_finished");
    assert_eq!(finished.len(), 1);
    assert_eq!(finished[0]["properties"]["status"], "completed");
    assert!(finished[0]["properties"]["duration_ms"].as_u64().unwrap() >= 3000);
    let routine = since(&events, "routine_finished");
    assert_eq!(routine.len(), 1);
    assert_eq!(routine[0]["properties"]["kind"], "watch");
    assert_eq!(routine[0]["properties"]["status"], "completed");
    assert!(routine[0]["properties"]["duration_ms"].as_u64().unwrap() >= 5000);
    assert!(!folder.join("routines.json").exists());
    assert!(!folder.join("tasks.json").exists());

    // New ones are recorded and kept as pending in their files until they finish.
    events.lock().unwrap().clear();
    kuvo_telemetry::routines::started("ses_new", RoutineKind::OneOff, Some(100));
    kuvo_telemetry::tasks::started("ses_task", Some(Agent::Codex));
    assert!(folder.join("routines.json").exists() && folder.join("tasks.json").exists());
    kuvo_telemetry::routines::ended("ses_new", false);
    kuvo_telemetry::tasks::finished("ses_task", Some(Agent::Codex), TaskStatus::Failed, 0);
    analytics.flush().await;
    assert_eq!(names(&events), ["routine_started", "agent_task_started", "routine_finished", "agent_task_finished"]);
    assert_eq!(since(&events, "routine_started")[0]["properties"]["late_ms"], 100);
    assert_eq!(since(&events, "routine_finished")[0]["properties"]["status"], "failed");
    assert_eq!(since(&events, "agent_task_finished")[0]["properties"]["status"], "failed");

    // Pending limits store only the fixed agent word and a hash of the model id, never the raw
    // model or provider.
    const MODEL_MARKER: &str = "zq7-own-model";
    kuvo_telemetry::limits::limited("ses_pending_limit", Some(Agent::Claude), MODEL_MARKER);
    let kept_limits = std::fs::read_to_string(folder.join("limits.json")).unwrap();
    assert!(!kept_limits.contains(MODEL_MARKER), "{kept_limits}");
    assert!(!kept_limits.contains("claude-code"), "{kept_limits}");
    let parsed: Value = serde_json::from_str(&kept_limits).unwrap();
    assert_eq!(parsed[0]["agent"], "claude");
    assert!(parsed[0]["model_hash"].as_str().is_some_and(|hash| !hash.is_empty()));

    // Turning sharing off clears state that waited for a finish, and pending limits in memory
    // and on disk together.
    kuvo_telemetry::routines::started("ses_pending", RoutineKind::Repeating, None);
    kuvo_telemetry::tasks::started("ses_pending_task", Some(Agent::Codex));
    analytics.change(Some(false), false).await.unwrap();
    assert!(!folder.join("routines.json").exists() && !folder.join("tasks.json").exists());
    assert!(!folder.join("limits.json").exists());
    analytics.flush().await;
    let count = events.lock().unwrap().len();
    kuvo_telemetry::routines::ended("ses_pending", true);
    kuvo_telemetry::tasks::finished("ses_pending_task", Some(Agent::Codex), TaskStatus::Completed, 0);
    assert!(kuvo_telemetry::limits::followed("ses_pending_limit", Some(Agent::Claude), MODEL_MARKER).is_none());
    analytics.flush().await;
    assert_eq!(events.lock().unwrap().len(), count);

    // Back on: the cleared pending limit is gone, and a new one writes only its own entry (not the
    // old in-memory one back to disk).
    analytics.change(Some(true), false).await.unwrap();
    analytics.flush().await;
    assert!(since(&events, "limit_followed").is_empty());
    kuvo_telemetry::limits::limited("ses_new_limit", Some(Agent::Codex), "gpt-x");
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(folder.join("limits.json")).unwrap()).unwrap();
    assert!(kept.as_array().unwrap().iter().all(|entry| entry["session"] != "ses_pending_limit"), "{kept}");

    // Give the sender a moment to finish its last flush before the folder is removed.
    tokio::time::sleep(Duration::from_millis(20)).await;
}
