#[tokio::test]
async fn saved_session_headers_keep_vendor_state_and_ignore_incomplete_folders() {
    use kuvo_agents::session_store::SessionStore;

    let temp = tempfile::tempdir().unwrap();
    let saved = temp.path().join("ses_legacy");
    std::fs::create_dir(&saved).unwrap();
    std::fs::write(
        saved.join("session.json"),
        br#"{"id":"ses_legacy","location":{"directory":"project"},"vendorExtension":true}"#,
    )
    .unwrap();
    std::fs::write(
        saved.join("agent.json"),
        br#"{"threads":{"codex-cli":{"state":{"thread":"native-id","generation":2},"seen":"msg_1"}},"inbox":[{"id":"msg_2"}]}"#,
    )
    .unwrap();
    std::fs::create_dir(temp.path().join("ses_empty")).unwrap();
    let future = temp.path().join("ses_future");
    std::fs::create_dir(&future).unwrap();
    let unknown = br#"{"id":"ses_future","formatVersion":100}"#;
    std::fs::write(future.join("session.json"), unknown).unwrap();

    let store = SessionStore::new(temp.path().to_path_buf());
    let headers = store.headers().await.unwrap();
    assert_eq!(headers.len(), 1);
    assert_eq!(headers[0].id(), "ses_legacy");
    assert_eq!(
        headers.into_iter().next().unwrap().into_fields()["vendorExtension"],
        true
    );
    let context = store
        .context("ses_legacy", "codex-cli")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(context.session_id, "ses_legacy");
    assert_eq!(context.directory, std::path::Path::new("project"));
    assert_eq!(context.state["thread"], "native-id");
    assert_eq!(context.state["generation"], 2);
    // Another agent's turn in the same conversation starts with nothing of its own.
    let other = store
        .context("ses_legacy", "claude-code")
        .await
        .unwrap()
        .unwrap();
    assert!(other.state.is_empty());
    assert!(
        store
            .save_state("ses_legacy", "codex-cli", Default::default())
            .await
            .unwrap()
    );
    assert!(
        store
            .context("ses_legacy", "codex-cli")
            .await
            .unwrap()
            .unwrap()
            .state
            .is_empty()
    );
    // The inbox and the slot's other notes stay where the bridge keeps them.
    assert_eq!(
        std::fs::read_to_string(saved.join("agent.json")).unwrap(),
        r#"{"threads":{"codex-cli":{"state":{},"seen":"msg_1"}},"inbox":[{"id":"msg_2"}]}"#
    );
    assert!(store.delete("ses_legacy").await.unwrap());
    assert!(
        !store
            .save_state("ses_legacy", "codex-cli", context.state)
            .await
            .unwrap()
    );
    assert!(!saved.exists());
    assert!(store.read("ses_../../ses_legacy").await.unwrap().is_none());
    assert!(store.read("ses_future").await.is_err());
    assert_eq!(std::fs::read(future.join("session.json")).unwrap(), unknown);
}

#[tokio::test]
async fn a_single_agents_older_state_becomes_the_slot_of_the_agent_that_replied() {
    use kuvo_agents::session_store::SessionStore;
    use serde_json::json;

    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("ses_old");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(
        folder.join("session.json"),
        json!({"id":"ses_old","location":{"directory":"p"},"model":{"providerID":"claude-code","id":"opus"}})
            .to_string(),
    )
    .unwrap();
    std::fs::write(
        folder.join("messages.json"),
        json!([{"id":"msg_a","type":"assistant","model":{"providerID":"codex-cli","id":"gpt"},"content":[]}])
            .to_string(),
    )
    .unwrap();
    std::fs::write(
        folder.join("agent.json"),
        br#"{"inbox":[],"codexThread":"thr_1","snapshots":{}}"#,
    )
    .unwrap();
    let store = SessionStore::new(temp.path().to_path_buf());
    // Codex replied last, so the old single state is its own.
    let codex = store
        .context("ses_old", "codex-cli")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        codex.state,
        *json!({"codexThread":"thr_1"}).as_object().unwrap()
    );
    let claude = store
        .context("ses_old", "claude-code")
        .await
        .unwrap()
        .unwrap();
    assert!(claude.state.is_empty());
    let mut state = codex.state;
    state.insert("codexThread".into(), json!("thr_2"));
    assert!(
        store
            .save_state("ses_old", "claude-code", Default::default())
            .await
            .unwrap()
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("agent.json")).unwrap(),
        r#"{"inbox":[],"snapshots":{},"threads":{"codex-cli":{"state":{"codexThread":"thr_1"},"seen":"msg_a"},"claude-code":{"state":{}}}}"#
    );
    assert!(
        store
            .save_state("ses_old", "codex-cli", state)
            .await
            .unwrap()
    );
    let reread = store
        .context("ses_old", "codex-cli")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reread.state["codexThread"], "thr_2");
}

#[tokio::test]
async fn saved_transcripts_page_both_legacy_arrays_and_bridge_sqlite() {
    use kuvo_agents::session_store::{MessageOrder, SessionStore};
    use kuvo_store::sqlite;
    use serde_json::json;
    use std::time::Duration;

    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("ses_saved");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("session.json"), br#"{"id":"ses_saved"}"#).unwrap();
    let messages = [
        json!({"id":"msg_first", "type":"user", "text":"First"}),
        json!({"id":"msg_second", "type":"assistant", "content":[]}),
        json!({"id":"msg_third", "type":"user", "text":"Third"}),
    ];
    std::fs::write(
        folder.join("messages.json"),
        serde_json::to_vec(&messages).unwrap(),
    )
    .unwrap();
    let store = SessionStore::new(temp.path().to_owned());

    for sqlite_layout in [false, true] {
        if sqlite_layout {
            // (The array's first read took it into the database: the bridge's own, from here.)
            for name in [
                "messages-v1.sqlite",
                "messages-v1.sqlite-wal",
                "messages-v1.sqlite-shm",
            ] {
                let _ = std::fs::remove_file(folder.join(name));
            }
            // Same schema as the bridge writer, beside a stale rollback copy.
            let db = sqlite::open_wal(
                &folder.join("messages-v1.sqlite"),
                Duration::from_secs(1),
                "Kuvo transcript",
                &[|db| {
                    db.execute_batch(
                        "CREATE TABLE message(
                            position INTEGER PRIMARY KEY, id TEXT, body TEXT NOT NULL,
                            insight TEXT, artifacts TEXT
                        );
                        CREATE INDEX message_id ON message(id);",
                    )
                }],
            )
            .unwrap();
            for (position, message) in messages.iter().enumerate() {
                db.execute(
                    "INSERT INTO message(position, id, body) VALUES (?1, ?2, ?3)",
                    (position, message["id"].as_str(), message.to_string()),
                )
                .unwrap();
            }
            std::fs::write(folder.join("messages.json"), b"[]").unwrap();
        }
        let newest = store
            .message_page("ses_saved", None, 2, MessageOrder::NewestFirst)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(newest.messages, [messages[2].clone(), messages[1].clone()]);
        assert!(newest.more);
        let following = store
            .message_page(
                "ses_saved",
                Some("msg_second".into()),
                2,
                MessageOrder::OldestFirst,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(following.messages, [messages[2].clone()]);
        assert!(!following.more);
        let missing = store
            .message_page(
                "ses_saved",
                Some("msg_gone".into()),
                2,
                MessageOrder::NewestFirst,
            )
            .await
            .unwrap()
            .unwrap();
        assert!(missing.messages.is_empty());
        assert!(!missing.more);
    }
}

/// A Codex reply an older bridge kept with its directives as words, as it was saved.
fn kept_codex_reply(id: &str) -> serde_json::Value {
    serde_json::json!({"id": id, "type": "assistant", "time": {"created": 1, "completed": 2},
        "model": {"providerID": "codex-cli", "id": "gpt"},
        "content": [{"type": "text", "text": "Made :codex-file-citation{path=\"/w/moon.pdf\" purpose=\"output\"} for you."}]})
}

/// `rows` saved as the bridge saves a transcript, in `folder`.
fn saved_rows(folder: &std::path::Path, rows: impl IntoIterator<Item = serde_json::Value>) {
    let db = kuvo_store::sqlite::open_wal(
        &folder.join("messages-v1.sqlite"),
        std::time::Duration::from_secs(1),
        "Kuvo transcript",
        &[|db| {
            db.execute_batch(
                "CREATE TABLE message(position INTEGER PRIMARY KEY, id TEXT, body TEXT NOT NULL,
                    insight TEXT, artifacts TEXT);
                 CREATE INDEX message_id ON message(id);",
            )
        }],
    )
    .unwrap();
    for (position, row) in rows.into_iter().enumerate() {
        db.execute(
            "INSERT INTO message(position, id, body) VALUES (?1, ?2, ?3)",
            (position, row["id"].as_str(), row.to_string()),
        )
        .unwrap();
    }
}

/// The row saved at `position`, as it is on disk.
fn saved_row(folder: &std::path::Path, position: i64) -> serde_json::Value {
    let db = rusqlite::Connection::open(folder.join("messages-v1.sqlite")).unwrap();
    let body: String = db
        .query_row(
            "SELECT body FROM message WHERE position = ?1",
            [position],
            |row| row.get(0),
        )
        .unwrap();
    serde_json::from_str(&body).unwrap()
}

// Opening a long conversation, the first time since its box started, reads its newest page and
// nothing before it: a two-week bot took seconds to open as every row it ever wrote was searched
// for Codex's old citations first. Those are read as their own page is, and read as they do now.
#[tokio::test]
async fn opening_a_long_conversation_reads_its_newest_page_not_its_history() {
    use kuvo_agents::session_store::{MessageOrder, SessionStore};
    use serde_json::json;

    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("ses_long");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(
        folder.join("session.json"),
        br#"{"id":"ses_long","title":"Notes on :codex-file-citation{path=\"/w/moon.pdf\" purpose=\"output\"}","model":{"providerID":"codex-cli","id":"gpt"}}"#,
    )
    .unwrap();
    // Its first reply kept from an older bridge, and two weeks of turns after it.
    let history = (0..3_000).map(|n| match n % 3 {
        0 => json!({"id": format!("msg_u{n}"), "type": "user", "text": format!("Turn {n}")}),
        1 => json!({"id": format!("msg_a{n}"), "type": "assistant", "content": [{"type": "text", "text": format!("Reply {n}")}]}),
        _ => json!({"id": format!("msg_i{n}"), "type": "idle", "outcome": "succeeded"}),
    });
    saved_rows(
        &folder,
        std::iter::once(kept_codex_reply("msg_kept")).chain(history),
    );
    let store = SessionStore::new(temp.path().to_owned());
    // (As a box starts: each conversation is made ready as it's first read.)
    store.repair_when_needed(["ses_long".to_owned()]);

    let newest = store
        .message_page("ses_long", None, 100, MessageOrder::NewestFirst)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(newest.messages.len(), 100);
    assert_eq!(newest.messages[0]["id"], "msg_i2999");
    assert!(newest.more);
    // Nothing before its page was read to open it: the first reply is still as it was saved.
    assert_eq!(saved_row(&folder, 0), kept_codex_reply("msg_kept"));
    // Its title reads as it does now.
    let title = store.read("ses_long").await.unwrap().unwrap().into_fields()["title"].clone();
    assert_eq!(title, "Notes on moon.pdf");

    // Scrolled back to it, the first reply reads as one does now: the file it made shown.
    let first = store
        .message_page(
            "ses_long",
            Some("msg_u0".into()),
            10,
            MessageOrder::NewestFirst,
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.messages.len(), 1);
    let shown: Vec<_> = first.messages[0]["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| match part["type"].as_str() {
            Some("text") => part["text"].as_str().unwrap().to_owned(),
            _ => format!(
                "[{} {}]",
                part["name"].as_str().unwrap(),
                part["state"]["input"]["path"].as_str().unwrap()
            ),
        })
        .collect();
    assert_eq!(
        shown,
        ["Made ", "[kuvo_show_file /w/moon.pdf]", " for you."]
    );
}

// A transcript an older release kept as one array is taken into the database as it's first read,
// once: every page after reads its own rows, not the whole array again.
#[tokio::test]
async fn an_older_releases_transcript_is_read_whole_once_then_a_page_at_a_time() {
    use kuvo_agents::session_store::{MessageOrder, SessionStore};
    use serde_json::json;

    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("ses_array");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("session.json"), br#"{"id":"ses_array"}"#).unwrap();
    let rows: Vec<_> = (0..500)
        .map(|n| json!({"id": format!("msg_{n:03}"), "type": "user", "text": format!("Message {n}")}))
        .collect();
    std::fs::write(
        folder.join("messages.json"),
        serde_json::to_vec(&rows).unwrap(),
    )
    .unwrap();
    let store = SessionStore::new(temp.path().to_owned());
    let page = |cursor: Option<&str>| {
        let store = store.clone();
        let cursor = cursor.map(str::to_owned);
        async move {
            store
                .message_page("ses_array", cursor, 100, MessageOrder::NewestFirst)
                .await
                .unwrap()
                .unwrap()
        }
    };

    // While something else holds the conversation (a message being written to it), a read isn't
    // turned away: it reads the array as before, and leaves taking it in for later.
    let held = kuvo_store::locks::OwnedLock::acquire(
        &temp.path().join(".ses_array.lock"),
        std::time::Duration::from_secs(1),
    )
    .unwrap();
    let meanwhile = page(None).await;
    assert_eq!(meanwhile.messages.first().unwrap()["id"], "msg_499");
    assert!(!folder.join("messages-v1.sqlite").exists());
    drop(held);

    let newest = page(None).await;
    assert_eq!(newest.messages.first().unwrap()["id"], "msg_499");
    assert_eq!(newest.messages.last().unwrap()["id"], "msg_400");
    assert!(folder.join("messages-v1.sqlite").exists());
    // The array stays as it was, for going back a version; the next pages don't read it again
    // (its first read took it in: an array that no longer parses doesn't matter to them).
    let kept = std::fs::read(folder.join("messages.json")).unwrap();
    assert_eq!(
        serde_json::from_slice::<Vec<serde_json::Value>>(&kept).unwrap(),
        rows
    );
    std::fs::write(folder.join("messages.json"), b"[{\"id\": \"msg_cut").unwrap();
    let earlier = page(Some("msg_400")).await;
    assert_eq!(earlier.messages.first().unwrap()["id"], "msg_399");
    assert_eq!(earlier.messages.last().unwrap()["id"], "msg_300");
    assert!(earlier.more);
}

#[tokio::test]
async fn transcript_updates_preserve_order_and_cannot_return_after_deletion() {
    use kuvo_agents::session_store::{MessageOrder, SessionStore};
    use kuvo_store::sqlite;
    use serde_json::{Value, json};
    use std::time::Duration;

    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("ses_saved");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("session.json"), br#"{"id":"ses_saved"}"#).unwrap();
    let first = json!({"id":"msg_first","type":"user","text":"private content"});
    let mut answer = json!({
        "id":"msg_step","type":"assistant","content":[{
            "type":"tool","id":"call_one","name":"Read",
            "state":{"status":"running","input":{"file_path":"notes.txt","extra":"private content"}}
        }]
    });
    let idle = json!({"id":"msg_idle","type":"idle","outcome":"succeeded"});
    std::fs::write(
        folder.join("messages.json"),
        serde_json::to_vec(&[first.clone(), answer.clone()]).unwrap(),
    )
    .unwrap();
    let store = SessionStore::new(temp.path().to_path_buf());
    assert!(
        store
            .write_messages("ses_saved", vec![idle.clone()])
            .await
            .unwrap()
    );
    answer["content"][0]["state"]["status"] = "completed".into();
    assert!(
        store
            .write_messages("ses_saved", vec![answer.clone()])
            .await
            .unwrap()
    );
    let complete = store
        .message_page("ses_saved", None, 10, MessageOrder::OldestFirst)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(complete.messages, [first, answer.clone(), idle]);
    {
        let db =
            sqlite::open_index(&folder.join("messages-v1.sqlite"), Duration::from_secs(1)).unwrap();
        let read: String = db
            .query_row(
                "SELECT insight FROM message WHERE id = 'msg_step'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let projected: Value = serde_json::from_str(&read).unwrap();
        assert_eq!(
            projected["content"][0]["state"]["input"],
            json!({"file_path":"notes.txt"})
        );
    }
    assert!(store.delete("ses_saved").await.unwrap());
    assert!(
        !store
            .write_messages("ses_saved", vec![answer])
            .await
            .unwrap()
    );
    assert!(!folder.exists());
}

#[tokio::test]
async fn a_client_change_keeps_the_bridges_own_notes_in_place() {
    use kuvo_agents::session_store::{SessionPatch, SessionStore};
    use serde_json::{Value, json};

    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("ses_notes");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(
        folder.join("session.json"),
        serde_json::to_vec(
            &json!({"id":"ses_notes","title":"Before","time":{"created":1,"updated":2},
            "metadata":{"kuvoAgent":"claude","kuvo":{"messages":"subagent","old":true}}}),
        )
        .unwrap(),
    )
    .unwrap();
    let store = SessionStore::new(temp.path().to_path_buf());
    let given = json!({"kuvo":{"approval":"auto"},"kuvoAgent":"codex","kuvo.pinned":true});
    let Value::Object(given) = given else {
        unreachable!()
    };
    let saved = store
        .update(
            "ses_notes",
            SessionPatch {
                title: Some("After".into()),
                metadata: Some(given),
                ..SessionPatch::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved["title"], "After");
    assert!(saved["time"]["updated"].as_u64().unwrap() > 2);
    // The client's order stays; the agent and the subagent's address are the bridge's.
    assert_eq!(
        serde_json::to_string(&saved["metadata"]).unwrap(),
        r#"{"kuvo":{"approval":"auto","messages":"subagent"},"kuvoAgent":"claude","kuvo.pinned":true}"#
    );
    let reread = store
        .read("ses_notes")
        .await
        .unwrap()
        .unwrap()
        .into_fields();
    assert_eq!(reread["metadata"], saved["metadata"]);
    assert!(
        store
            .update("ses_gone", SessionPatch::default())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn deleting_a_conversation_takes_its_subagents_unless_a_fork_shows_them() {
    use kuvo_agents::{
        permissions::ConfigLocation, resident::ResidentAgents, runtime::Runtime,
        session_runs::SessionRuns, session_store::SessionStore,
    };
    use serde_json::json;
    use std::collections::HashMap;

    let scratch = tempfile::tempdir().unwrap();
    let home = kuvo_store::home::Home::new(scratch.path().to_owned()).unwrap();
    let root = scratch.path().join("agents/sessions");
    let header = |id: &str, parent: Option<&str>| {
        let folder = root.join(id);
        std::fs::create_dir_all(&folder).unwrap();
        let mut fields = json!({"id": id, "location": {"directory": "project"}});
        if let Some(parent) = parent {
            fields["parentID"] = json!(parent);
        }
        std::fs::write(folder.join("session.json"), fields.to_string()).unwrap();
    };
    header("ses_lead", None);
    header("ses_helper", Some("ses_lead"));
    header("ses_shared", Some("ses_lead"));
    header("ses_fork", None);
    header("ses_other", None);
    let store = SessionStore::new(root.clone());
    let step = json!({"id":"msg_step","type":"assistant","content":[
        {"type":"tool","state":{"metadata":{"sessionID":"ses_shared"}}}]});
    assert!(store.write_messages("ses_fork", vec![step]).await.unwrap());

    let (agents, _) = ResidentAgents::start(Runtime::for_home(&home), HashMap::new())
        .await
        .unwrap();
    let runs = SessionRuns::start(
        agents,
        store.clone(),
        scratch.path().to_owned(),
        ConfigLocation::Machine,
    );
    assert!(runs.delete("ses_lead".into()).await.unwrap());
    let left = store
        .headers()
        .await
        .unwrap()
        .iter()
        .map(|header| header.id().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(left, ["ses_fork", "ses_other", "ses_shared"]);
    assert!(!runs.delete("ses_lead".into()).await.unwrap());
}

#[test]
fn insights_read_a_legacy_reply_without_keeping_its_large_tool_output() {
    use kuvo_agents::session_store::legacy_insight;
    use serde_json::json;
    use std::io::Write;

    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("messages.json");
    let mut transcript = std::fs::File::create(&file).unwrap();
    write!(transcript, r#"[{{"type":"assistant","id":"msg_usage","agent":"ada","time":{{"created":1,"completed":2}},
        "model":{{"id":"claude-test","providerID":"claude-code"}},"tokens":{{"input":12,"output":3}},
        "content":[{{"type":"tool","id":"large-result","name":"shell","state":{{"status":"completed","content":[{{"type":"text","text":""#).unwrap();
    let block = "a".repeat(1024 * 1024);
    for _ in 0..48 {
        transcript.write_all(block.as_bytes()).unwrap();
    }
    write!(transcript, r#""}}]}}}},{{"type":"tool","id":"unfinished","name":"read","state":{{"status":"streaming","input":"{{"}}}},{{"type":"tool","id":"skill","name":"skill","state":{{"status":"completed","input":{{"skill":"paper \"résumé\""}},"content":[]}}}}]}}]"#).unwrap();
    drop(transcript);

    let rows = legacy_insight(&file).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["tokens"], json!({"input":12,"output":3}));
    assert_eq!(
        rows[0]["content"],
        json!([{"type":"tool","id":"skill","name":"skill","state":{"status":"completed","input":{"skill":"paper \"résumé\""},"content":[]}}])
    );
}

#[test]
fn listing_saved_conversations_does_not_hold_their_pictures() {
    use kuvo_agents::session_store::SessionStore;
    use serde_json::json;
    use std::io::Write;
    // Peak/RSS is meaningful only in a process of this one scenario, not alongside another test
    // restoring a repository or reading a large tool result.
    const ALONE: &str = "KUVO_TEST_PICTURE_LIST_ALONE";
    if std::env::var_os(ALONE).is_none() {
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "listing_saved_conversations_does_not_hold_their_pictures",
                "--nocapture",
            ])
            .env(ALONE, "1")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        print!("{}", String::from_utf8_lossy(&result.stdout));
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("agents/sessions");
    let picture = "QUJD".repeat(512 * 1024);
    for index in 0..64 {
        let id = format!("ses_{index}");
        let folder = root.join(&id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("session.json"),
            serde_json::to_vec(
                &json!({"id":id,"title":format!("Conversation {index}"),"time":{"created":index}}),
            )
            .unwrap(),
        )
        .unwrap();
        let mut file =
            std::io::BufWriter::new(std::fs::File::create(folder.join("messages.json")).unwrap());
        write!(file,"[{{\"type\":\"user\",\"id\":\"msg_{index}\",\"time\":{{\"created\":{index}}},\"text\":\"A picture\",\"files\":[{{\"mime\":\"image/png\",\"source\":{{\"type\":\"uri\",\"uri\":\"data:image/png;base64,").unwrap();
        file.write_all(picture.as_bytes()).unwrap();
        file.write_all(b"\"}}]}]").unwrap();
    }
    drop(picture);
    #[cfg(unix)]
    fn rss() -> u64 {
        let output = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout)
            .unwrap()
            .trim()
            .parse::<u64>()
            .unwrap()
            * 1024
    }
    #[cfg(unix)]
    let before = rss();
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let headers = rt
        .block_on(SessionStore::new(root.clone()).headers())
        .unwrap();
    assert_eq!(headers.len(), 64);
    for header in headers {
        let index = header
            .id()
            .trim_start_matches("ses_")
            .parse::<u64>()
            .unwrap();
        let fields = header.into_fields();
        assert_eq!(fields["title"], format!("Conversation {index}"));
        assert_eq!(fields["time"]["activity"], index);
        assert!(
            !root
                .join(format!("ses_{index}/messages-v1.sqlite"))
                .exists()
        );
    }
    #[cfg(unix)]
    {
        let growth = rss().saturating_sub(before);
        println!("Listing RSS growth: {} MiB", growth / 1024 / 1024);
        assert!(
            growth < 64 * 1024 * 1024,
            "Listing retained the saved picture bodies ({growth} bytes)."
        );
    }
}

#[tokio::test]
async fn legacy_header_is_stamped_on_write_and_future_header_is_not_replaced_or_deleted() {
    use kuvo_agents::session_store::{SessionPatch, SessionStore};
    use serde_json::{Value, json};

    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("ses_legacy_format");
    std::fs::create_dir(&folder).unwrap();
    let file = folder.join("session.json");
    let legacy =
        json!({"id":"ses_legacy_format","location":{"directory":"project"},"extra":"keep"});
    std::fs::write(&file, serde_json::to_vec(&legacy).unwrap()).unwrap();
    let store = SessionStore::new(home.path().into());
    assert!(store.read("ses_legacy_format").await.unwrap().is_some());
    assert!(
        store
            .update(
                "ses_legacy_format",
                SessionPatch {
                    title: Some("Updated".into()),
                    ..Default::default()
                }
            )
            .await
            .unwrap()
            .is_some()
    );
    let current: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(current["formatVersion"], 1);
    assert_eq!(current["extra"], "keep");
    assert_eq!(current["title"], "Updated");

    let future = br#"{"id":"ses_legacy_format","formatVersion":2,"extra":"keep this"}"#;
    std::fs::write(&file, future).unwrap();
    assert!(store.read("ses_legacy_format").await.is_err());
    assert!(
        store
            .create(legacy.as_object().unwrap().clone())
            .await
            .is_err()
    );
    assert!(
        store
            .update("ses_legacy_format", SessionPatch::default())
            .await
            .is_err()
    );
    assert!(store.delete("ses_legacy_format").await.is_err());
    assert_eq!(std::fs::read(&file).unwrap(), future);
}

/// Listing the conversations again reads only those that changed. A computer that has worked a
/// while keeps thousands, most without an activity stamp of their own; every listing worked each
/// one's out from its transcript again, all the time (#5165).
#[cfg(unix)]
#[tokio::test]
async fn listing_again_reads_only_the_conversations_that_changed() {
    use kuvo_agents::session_store::SessionStore;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let transcript = |id: &str, completed: u64| {
        let row = json!([{"type":"assistant","id":format!("msg_{id}"),"time":{"created":completed,"completed":completed}}]);
        std::fs::write(temp.path().join(id).join("messages.json"), row.to_string()).unwrap();
    };
    for index in 0..3u64 {
        let id = format!("ses_{index}");
        std::fs::create_dir(temp.path().join(&id)).unwrap();
        let header = json!({"id":id,"title":format!("Conversation {index}"),"time":{"created":index}});
        std::fs::write(temp.path().join(&id).join("session.json"), header.to_string()).unwrap();
        transcript(&id, 1000 + index);
    }
    let store = SessionStore::new(temp.path().to_path_buf());
    let activity = |headers: Vec<kuvo_agents::session_store::SessionHeader>| {
        headers
            .into_iter()
            .map(|header| {
                let fields = header.into_fields();
                (fields["title"].clone(), fields["time"]["activity"].clone())
            })
            .collect::<Vec<_>>()
    };
    let first = activity(store.headers().await.unwrap());
    assert_eq!(first[1], (json!("Conversation 1"), json!(1001)));

    // Every transcript unreadable, each file as it was: a listing that read them again couldn't
    // tell their activity.
    let hide = |id: &str, mode: u32| {
        let file = temp.path().join(id).join("messages.json");
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    for index in 0..3 {
        hide(&format!("ses_{index}"), 0o000);
    }
    assert_eq!(activity(store.headers().await.unwrap()), first);

    // What changes is read again: a new turn in one, a new title in another.
    hide("ses_1", 0o600);
    let messages = temp.path().join("ses_1/messages.json");
    let before = std::fs::metadata(&messages).unwrap().modified().unwrap();
    transcript("ses_1", 2001);
    // (As long as before, so told by its time: later, also where the disk's clock moves only every few milliseconds.)
    std::fs::File::options().write(true).open(&messages).unwrap().set_modified(before + std::time::Duration::from_secs(1)).unwrap();
    let header = json!({"id":"ses_2","title":"Renamed","time":{"created":2}});
    std::fs::write(temp.path().join("ses_2/session.json"), header.to_string()).unwrap();
    // (Written by another program: listed once the folder's watch tells of it.)
    let mut again = activity(store.headers().await.unwrap());
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while (again[1].1 != json!(2001) || again[2].0 != json!("Renamed")) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        again = activity(store.headers().await.unwrap());
    }
    assert_eq!(again[0], first[0]);
    assert_eq!(again[1], (json!("Conversation 1"), json!(2001)));
    assert_eq!(again[2].0, json!("Renamed"));
    for index in 0..3 {
        hide(&format!("ses_{index}"), 0o600);
    }
}

/// What lists a conversation's line hears each change saved to it, and nothing for an edit that
/// changed nothing (#5233: a message leaving the line after it was said delivered).
#[tokio::test]
async fn each_saved_change_to_a_line_is_told() {
    use kuvo_agents::session_store::SessionStore;

    let temp = tempfile::tempdir().unwrap();
    let saved = temp.path().join("ses_line");
    std::fs::create_dir(&saved).unwrap();
    std::fs::write(saved.join("session.json"), br#"{"id":"ses_line","location":{"directory":"project"}}"#).unwrap();
    std::fs::write(saved.join("agent.json"), br#"{"inbox":[{"id":"msg_afterRun","text":"After this run"}]}"#).unwrap();
    let store = SessionStore::new(temp.path().to_path_buf());
    let mut changes = store.line_changes();
    changes.borrow_and_update();
    assert_eq!(store.line("ses_line").await.unwrap().unwrap().len(), 1);
    assert!(!changes.has_changed().unwrap(), "a read was told as a change");
    let taken = store
        .edit_line("ses_line", |line| {
            let taken = line.take("msg_afterRun").is_some();
            (taken, taken)
        })
        .await
        .unwrap();
    assert_eq!(taken, Some(true));
    assert!(changes.has_changed().unwrap(), "taking it out of the line wasn't told");
    assert!(store.line("ses_line").await.unwrap().unwrap().is_empty());
}

/// What this computer writes into a conversation is listed at once: the listing doesn't wait for
/// the folder's watch to tell of it, as it does for what other programs write (#5165).
#[cfg(unix)]
#[tokio::test]
async fn a_conversation_written_here_is_listed_at_once() {
    use kuvo_agents::session_store::{SessionPatch, SessionStore};
    use serde_json::json;

    let temp = tempfile::tempdir().unwrap();
    for index in 0..3u64 {
        let id = format!("ses_{index}");
        std::fs::create_dir(temp.path().join(&id)).unwrap();
        let header = json!({"id":id,"title":format!("Conversation {index}"),"time":{"created":index,"activity":index}});
        std::fs::write(temp.path().join(&id).join("session.json"), header.to_string()).unwrap();
    }
    let store = SessionStore::new(temp.path().to_path_buf());
    let titles = |headers: Vec<kuvo_agents::session_store::SessionHeader>| {
        headers.into_iter().map(|header| header.into_fields()["title"].clone()).collect::<Vec<_>>()
    };
    assert_eq!(titles(store.headers().await.unwrap())[1], json!("Conversation 1"));
    for turn in 0..5 {
        let title = format!("Renamed {turn}");
        let patch = SessionPatch { title: Some(title.clone()), ..SessionPatch::default() };
        store.update("ses_1", patch).await.unwrap().expect("the conversation is there");
        assert_eq!(titles(store.headers().await.unwrap())[1], json!(title));
    }
}

#[tokio::test]
async fn an_unreadable_agent_record_cannot_be_replaced_by_a_new_native_id() {
    use kuvo_agents::session_store::SessionStore;
    use serde_json::json;

    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("ses_corrupt");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(
        folder.join("session.json"),
        json!({"id":"ses_corrupt","location":{"directory":temp.path()}}).to_string(),
    )
    .unwrap();
    let store = SessionStore::new(temp.path().to_owned());
    let file = folder.join("agent.json");
    let unreadable: &[&[u8]] = &[
        br#"{"threads":{"codex-cli":{"state":{"codexThread":"thr_old"}}}"#,
        br#"{"threads":[]}"#,
        br#"{"threads":{"codex-cli":"bad slot"}}"#,
        br#"{"threads":{"codex-cli":{"state":["bad state"]}}}"#,
        br#"{"inbox":{}}"#,
        br#"{"inbox":[{}]}"#,
        br#"{"kuvoInstructions":[]}"#,
    ];
    let state = json!({"codexThread":"thr_new"})
        .as_object()
        .unwrap()
        .clone();
    for &unreadable in unreadable {
        std::fs::write(&file, unreadable).unwrap();
        let error = store
            .save_state("ses_corrupt", "codex-cli", state.clone())
            .await
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("agent.json"));
        assert_eq!(std::fs::read(&file).unwrap(), unreadable);
        assert!(store.context("ses_corrupt", "codex-cli").await.is_err());
        assert!(
            store
                .edit_line("ses_corrupt", |_| ((), true))
                .await
                .is_err()
        );
        assert_eq!(std::fs::read(&file).unwrap(), unreadable);
    }

    // Restoring the file lets the same save succeed without losing the inbox.
    std::fs::write(&file, br#"{"inbox":[],"codexThread":"thr_old"}"#).unwrap();
    assert!(
        store
            .save_state("ses_corrupt", "codex-cli", state)
            .await
            .unwrap()
    );
    let kept: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(kept["inbox"], json!([]));
    assert_eq!(
        kept["threads"]["codex-cli"]["state"]["codexThread"],
        "thr_new"
    );
}

// Marking a group answer as posted in its bot's own conversation leaves a row whose metadata it
// can't read as it is: the mark is refused, never written over what was there.
#[tokio::test]
async fn a_posted_mark_refuses_a_row_whose_metadata_it_cannot_read() {
    use kuvo_agents::session_store::SessionStore;
    use serde_json::json;

    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("ses_marked");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(
        folder.join("session.json"),
        json!({"id":"ses_marked","location":{"directory":temp.path()}}).to_string(),
    )
    .unwrap();
    let rows = [
        json!({"id":"msg_text","type":"assistant","metadata":"kept as text"}),
        json!({"id":"msg_list","type":"assistant","metadata":{"kuvo":["kept"]}}),
        json!({"id":"msg_fine","type":"assistant","metadata":{"kuvo":{"news":1}}}),
    ];
    saved_rows(&folder, rows.clone());
    let store = SessionStore::new(temp.path().to_owned());
    let mark = json!({"group":"grp_team","title":"Team"});
    for (position, id) in [(0, "msg_text"), (1, "msg_list")] {
        let error = store
            .mark_row("ses_marked", id, "posted", mark.clone())
            .await
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(saved_row(&folder, position), rows[position as usize]);
    }
    store
        .mark_row("ses_marked", "msg_fine", "posted", mark.clone())
        .await
        .unwrap();
    assert_eq!(
        saved_row(&folder, 2)["metadata"]["kuvo"],
        json!({"news":1,"posted":mark})
    );
}

/// The session list's listing follows the folder's watch rather than reading the folder each time
/// (#5263): while nothing changes it's the same listing, not made again; a conversation made here
/// is listed at once; one another program writes, or removes, as the watch tells of it.
#[tokio::test]
async fn the_lists_listing_follows_the_folder_without_reading_it_again() {
    use kuvo_agents::session_store::{SessionHeader, SessionStore};
    use serde_json::json;

    let temp = tempfile::tempdir().unwrap();
    let write = |id: &str| {
        std::fs::create_dir_all(temp.path().join(id)).unwrap();
        let header = json!({"id":id,"title":id,"time":{"created":1,"activity":1}});
        std::fs::write(temp.path().join(id).join("session.json"), header.to_string()).unwrap();
    };
    for id in ["ses_0", "ses_1", "ses_2"] {
        write(id);
    }
    let store = SessionStore::new(temp.path().to_path_buf());
    let ids = |listing: &[SessionHeader]| listing.iter().map(|header| header.id().to_owned()).collect::<Vec<_>>();
    let first = store.listing().await.unwrap();
    assert_eq!(ids(&first), ["ses_0", "ses_1", "ses_2"]);
    assert!(std::sync::Arc::ptr_eq(&first, &store.listing().await.unwrap()), "an unchanged listing was made again");

    std::fs::create_dir(temp.path().join("ses_3")).unwrap();
    let made = json!({"id":"ses_3","title":"Made here","time":{"created":3,"activity":3}});
    store.create(made.as_object().unwrap().clone()).await.unwrap();
    assert_eq!(ids(&store.listing().await.unwrap()), ["ses_0", "ses_1", "ses_2", "ses_3"]);

    write("ses_4");
    std::fs::remove_dir_all(temp.path().join("ses_0")).unwrap();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut listed = ids(&store.listing().await.unwrap());
    while listed != ["ses_1", "ses_2", "ses_3", "ses_4"] && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        listed = ids(&store.listing().await.unwrap());
    }
    assert_eq!(listed, ["ses_1", "ses_2", "ses_3", "ses_4"]);
}

/// An old Auto choice carried a list name, not the provider that actually answered.
#[tokio::test]
async fn an_old_auto_conversation_lists_its_last_real_model_without_changing_its_choice() {
    use kuvo_agents::session_store::SessionStore;
    use serde_json::json;

    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("ses_auto");
    std::fs::create_dir(&folder).unwrap();
    let selected = json!({"providerID":"auto","id":"retired-list"});
    let actual = json!({"providerID":"codex-cli","id":"gpt-test"});
    let header = json!({"id":"ses_auto","model":selected,"time":{"created":1,"activity":2}});
    std::fs::write(folder.join("session.json"), header.to_string()).unwrap();
    std::fs::write(folder.join("messages.json"), json!([
        {"id":"msg_1","type":"assistant","model":actual,"time":{"created":2}}
    ]).to_string()).unwrap();

    let store = SessionStore::new(temp.path().to_owned());
    let listed = store.listing().await.unwrap();
    assert_eq!(listed[0].listed_model(), Some(&actual));
    assert_eq!(listed[0].shared_fields()["model"], selected);
    assert!(std::sync::Arc::ptr_eq(&listed, &store.listing().await.unwrap()));
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&std::fs::read(folder.join("session.json")).unwrap()).unwrap(), header);
}

// An agent that started a session puts it on another model: the conversation shows who did, after
// the switch itself. The person's own pick shows nothing more.
#[tokio::test]
async fn a_session_says_which_agent_switched_its_model() {
    use kuvo_agents::session_store::{MessageOrder, SessionStore};
    use serde_json::json;

    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("ses_led");
    std::fs::create_dir(&folder).unwrap();
    let opus = json!({"providerID":"claude-code","id":"opus"});
    let sonnet = json!({"providerID":"claude-code","id":"sonnet"});
    std::fs::write(folder.join("session.json"), json!({"id":"ses_led","model":opus,"time":{"created":1}}).to_string()).unwrap();
    let store = SessionStore::new(temp.path().to_owned());
    let said = "Mira switched this session from Opus to Sonnet";
    store.select_model("ses_led", sonnet.clone(), Some(said.into()), true).await.unwrap().unwrap();
    store.select_model("ses_led", opus.clone(), None, true).await.unwrap().unwrap();

    let page = store.message_page("ses_led", None, 10, MessageOrder::OldestFirst).await.unwrap().unwrap();
    let rows: Vec<_> = page.messages.iter().map(|row| (row["type"].as_str().unwrap(), row["text"].as_str())).collect();
    assert_eq!(rows, [("model-switched", None), ("system", Some(said)), ("model-switched", None)]);
}

// A pick back to the model it was on, sent while the pick before is still being written: it's the
// last, so it counts.
#[tokio::test]
async fn a_pick_back_while_another_is_written_isnt_taken_for_no_change() {
    use kuvo_agents::session_store::SessionStore;
    use serde_json::json;

    let temp = tempfile::tempdir().unwrap();
    let header = temp.path().join("ses_back/session.json");
    std::fs::create_dir(header.parent().unwrap()).unwrap();
    let model = |id: &str| json!({"providerID":"claude-code","id":id});
    let write = |id: &str| std::fs::write(&header, json!({"id":"ses_back","model":model(id),"time":{"created":1}}).to_string()).unwrap();
    write("opus");
    let store = SessionStore::new(temp.path().to_owned());
    let held = kuvo_store::locks::OwnedLock::acquire(&temp.path().join(".ses_back.lock"), std::time::Duration::from_secs(1)).unwrap();
    let mut back = Box::pin(store.select_model("ses_back", model("opus"), None, true));
    assert!(tokio::time::timeout(std::time::Duration::from_millis(200), &mut back).await.is_err(), "answered before the other was written");
    write("sonnet");
    drop(held);
    assert_eq!(back.await.unwrap(), Some(Some(model("sonnet"))));
    assert_eq!(store.read("ses_back").await.unwrap().unwrap().shared_fields()["model"], model("opus"));
}

/// Whoever would take a conversation that isn't listed for deleted (its worktree goes with it) is
/// told where one can't be read, at the start too: the list for people just leaves it out.
#[cfg(unix)]
#[tokio::test]
async fn one_that_cant_be_read_is_never_taken_for_deleted() {
    use kuvo_agents::session_store::SessionStore;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let file = |id: &str, name: &str| temp.path().join(id).join(name);
    let good = |id: &str| {
        std::fs::create_dir_all(temp.path().join(id)).unwrap();
        std::fs::write(file(id, "session.json"), json!({"id":id,"title":id,"time":{"created":1}}).to_string()).unwrap();
        std::fs::write(file(id, "messages.json"), "[]").unwrap();
    };
    let mode = |path: std::path::PathBuf, mode: u32| std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    for (what, harm) in [
        ("a header that can't be opened", &(|| mode(file("ses_b", "session.json"), 0o000)) as &dyn Fn()),
        ("half a header", &|| std::fs::write(file("ses_b", "session.json"), "{\"id\":").unwrap()),
        ("a newer Kuvo's", &|| std::fs::write(file("ses_b", "session.json"), json!({"id":"ses_b","formatVersion":100}).to_string()).unwrap()),
        ("no header, but what was said", &|| std::fs::remove_file(file("ses_b", "session.json")).unwrap()),
        ("no telling when it was used", &|| mode(file("ses_b", "messages.json"), 0o000)),
    ] {
        good("ses_a");
        good("ses_b");
        harm();
        let store = SessionStore::new(temp.path().to_path_buf());
        for _ in 0..2 {
            assert!(!store.headers().await.unwrap().is_empty(), "{what}");
            assert!(store.every_header().await.is_err(), "{what}");
        }
        let _ = std::fs::set_permissions(temp.path().join("ses_b"), std::fs::Permissions::from_mode(0o755));
        for name in ["session.json", "messages.json"] {
            let _ = std::fs::set_permissions(file("ses_b", name), std::fs::Permissions::from_mode(0o600));
        }
        good("ses_b");
        let store = SessionStore::new(temp.path().to_path_buf());
        assert_eq!(store.every_header().await.unwrap().len(), 2, "{what}: readable again");
        std::fs::remove_dir_all(temp.path().join("ses_b")).unwrap();
        let store = SessionStore::new(temp.path().to_path_buf());
        assert_eq!(store.every_header().await.unwrap().len(), 1, "{what}: deleted");
    }
    // An address from a previous list can still send a peer straight to the store.
    good("ses_b");
    let store = SessionStore::new(temp.path().to_path_buf());
    assert_eq!(store.headers().await.unwrap().len(), 2);
    std::fs::remove_file(file("ses_b", "session.json")).unwrap();
    for missing in [true, false] {
        if !missing {
            std::fs::copy(file("ses_a", "session.json"), file("ses_b", "session.json")).unwrap();
        }
        assert!(store.read("ses_b").await.is_err());
        assert!(store.conversation_page("ses_b", None, 10, kuvo_agents::session_store::MessageOrder::OldestFirst).await.is_err());
    }
    std::fs::remove_dir_all(temp.path().join("ses_b")).unwrap();
    assert!(store.read("ses_b").await.unwrap().is_none());
    // (An empty folder is one that's just being made, or left over: nothing was said in it.)
    std::fs::create_dir(temp.path().join("ses_c")).unwrap();
    assert_eq!(SessionStore::new(temp.path().to_path_buf()).every_header().await.unwrap().len(), 1);
}
