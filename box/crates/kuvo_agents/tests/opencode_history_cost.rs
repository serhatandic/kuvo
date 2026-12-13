//! What reading OpenCode's older conversations costs on a computer with 3,000 of them: a
//! measurement, run by hand against two builds. Everything is synthetic, in a temporary home, and
//! only functions both builds have are used, so this file can be copied into an older checkout.
//!
//!   scripts/cargo-box.sh test --release -p kuvo_agents --test opencode_history_cost -- --ignored --nocapture

use kuvo_agents::{acp::opencode_history::OpenCodeHistory, session_store::SessionStore};
use serde_json::json;
use std::time::{Duration, Instant};

const CONVERSATIONS: usize = 3000;
/// How many conversations the one-at-a-time reads ask for, and how often each step is timed.
const ASKED: usize = 20;
const ROUNDS: usize = 5;

/// A third are OpenCode's (each slot naming a native conversation of another ID, as today's do),
/// the rest Claude Code's. The journal lists 100 older ones; one row is the terminal's.
fn synthetic(home: &std::path::Path) {
    let data = home.join("data/opencode");
    std::fs::create_dir_all(&data).unwrap();
    let database = data.join("opencode.db");
    let db = rusqlite::Connection::open(&database).unwrap();
    db.execute_batch(
        "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id, project_id, directory, title, metadata,
           permission, agent, model, cost, tokens_input, tokens_output, tokens_reasoning, tokens_cache_read,
           tokens_cache_write, idle_outcome, time_created, time_updated, time_busy, time_idle, time_viewed,
           time_compacting, time_archived);
         CREATE TABLE session_message (id TEXT, session_id TEXT, type TEXT, seq INTEGER, data TEXT);
         CREATE INDEX message_session ON session_message (session_id);
         BEGIN;",
    )
    .unwrap();
    let row = |id: &str| {
        db.execute("INSERT INTO session_v2 (id, project_id, directory, title, time_created, time_updated) VALUES (?1, 'prj', '/work', 'One', 1, 2)", [id]).unwrap();
        db.execute("INSERT INTO session_message VALUES (?1 || '_m', ?1, 'user', 1, '{\"text\":\"A question.\"}')", [id]).unwrap();
    };
    let older: Vec<_> = (0..100).map(|at| format!("ses_older{at:04}")).collect();
    older.iter().for_each(|id| row(id));
    row("ses_terminal");
    for at in 0..CONVERSATIONS {
        let id = format!("ses_kuvo{at:04}");
        let folder = home.join("agents/sessions").join(&id);
        std::fs::create_dir_all(&folder).unwrap();
        let (provider, state) = if at % 3 == 0 {
            let native = format!("ses_native{at:04}");
            row(&native);
            ("opencode-agent", json!({"opencodeSession": native}))
        } else {
            ("claude-code", json!({"claudeSession": format!("claude-{at}")}))
        };
        let header = json!({
            "formatVersion": 1, "id": id, "title": "One", "location": {"directory": "/work"},
            "model": {"providerID": provider, "id": "fixture"}, "time": {"created": 1, "updated": 2, "idle": 2},
        });
        std::fs::write(folder.join("session.json"), header.to_string()).unwrap();
        std::fs::write(folder.join("agent.json"), json!({"threads": {provider: {"state": state}}}).to_string()).unwrap();
    }
    db.execute_batch("COMMIT").unwrap();
    std::fs::write(
        home.join("data/opencode-native-migration.json"),
        json!({"version": 1, "complete": true, "database": database, "sessions": older}).to_string(),
    )
    .unwrap();
}

fn say(step: &str, calls: usize, mut took: Vec<Duration>) {
    took.sort();
    let each = |at: usize| took[at].as_secs_f64() * 1000.0 / calls as f64;
    println!("{step:<34} {:>9.3} ms a call (fastest {:.3}, slowest {:.3})", each(took.len() / 2), each(0), each(took.len() - 1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, run by hand with --ignored --nocapture"]
async fn survey_reading_three_thousand_conversations() {
    let home = tempfile::tempdir().unwrap();
    synthetic(home.path());
    let store = SessionStore::new(home.path().join("agents/sessions"));
    let history = OpenCodeHistory::new(home.path(), None, store);
    // (The headers' first listing and the files' first read aren't what's compared.)
    assert_eq!(history.native_ids().await.unwrap().len(), CONVERSATIONS / 3 + 100);

    let mut took = Vec::new();
    for _ in 0..ROUNDS {
        let started = Instant::now();
        history.native_ids().await.unwrap();
        took.push(started.elapsed());
    }
    say("every ID (a list, the events)", 1, took);

    // (Not the first conversations of each kind only: spread over the listing.)
    let spread = |kind: &str, from: usize, to: usize| -> Vec<String> {
        (0..ASKED).map(|at| format!("ses_{kind}{:04}", from + at * (to / ASKED / 3) * 3)).collect()
    };
    let older: Vec<_> = (0..ASKED).map(|at| format!("ses_older{:04}", at * 5)).collect();
    for (step, ids, there) in [
        ("an older one the journal lists", older, true),
        ("one a slot names", spread("native", 0, CONVERSATIONS), true),
        ("another agent's (the sweep)", spread("kuvo", 1, CONVERSATIONS), false),
        ("the terminal's, never ours", vec!["ses_terminal".to_owned(); ASKED], false),
    ] {
        let (mut headers, mut transcripts) = (Vec::new(), Vec::new());
        for _ in 0..ROUNDS {
            let started = Instant::now();
            for id in &ids {
                assert_eq!(history.header(id).await.unwrap().is_some(), there, "{id}");
            }
            headers.push(started.elapsed());
            let started = Instant::now();
            for id in &ids {
                assert_eq!(history.retention_transcript(id).await.unwrap().is_some(), there, "{id}");
            }
            transcripts.push(started.elapsed());
        }
        say(&format!("{step}: header"), ids.len(), headers);
        say(&format!("{step}: transcript"), ids.len(), transcripts);
    }
}
