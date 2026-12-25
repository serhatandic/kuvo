use super::*;

/// A home whose OpenCode database has two conversations, in OpenCode's own columns.
fn home_with_two() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("data/opencode");
    std::fs::create_dir_all(&folder).unwrap();
    let db = Connection::open(folder.join("opencode.db")).unwrap();
    db.execute_batch(&format!(
        "CREATE TABLE session_v2 ({COLUMNS}, slug TEXT);
         CREATE TABLE session_message (id TEXT, session_id TEXT, type TEXT, seq INTEGER, data TEXT);
         INSERT INTO session_v2 (id, project_id, directory, title, metadata, model, cost, tokens_input, tokens_output,
           tokens_reasoning, tokens_cache_read, tokens_cache_write, idle_outcome, time_created, time_updated, time_archived)
           VALUES ('ses_old', 'prj', '/work', 'Old one', '{{\"kuvo\":{{\"chat\":\"/work\"}}}}',
             '{{\"id\":\"deepseek-v4.1-flash\",\"providerID\":\"opencode-go\"}}', 0.5, 100, 10, 0, 0, 0, 'succeeded', 1, 2, 3);
         INSERT INTO session_v2 (id, parent_id, project_id, directory, title, time_created, time_updated)
           VALUES ('ses_child', 'ses_old', 'prj', '/work', 'Its subagent', 4, 5);
         INSERT INTO session_message (id, session_id) VALUES ('msg_1', 'ses_old'), ('msg_2', 'ses_old');"
    ))
    .unwrap();
    home
}

#[tokio::test]
async fn its_conversations_are_listed_as_opencode_gave_them_without_starting_it() {
    let home = home_with_two();
    let store = SessionStore::new(home.path().join("agents/sessions"));
    let history = OpenCodeHistory::new(home.path(), None, store);
    let listed = history.listed(BTreeSet::new()).await.unwrap();
    assert_eq!(
        Value::Object(listed[0].clone()),
        json!({
            "id": "ses_old", "projectID": "prj",
            "model": { "id": "deepseek-v4.1-flash", "providerID": "opencode-go" },
            "cost": 0.5, "tokens": { "input": 100, "output": 10, "reasoning": 0, "cache": { "read": 0, "write": 0 } },
            "outcome": "succeeded", "time": { "created": 1, "updated": 2, "archived": 3 }, "title": "Old one",
            "metadata": { "kuvo": { "chat": "/work" }, "kuvoAgent": "opencode" },
            "location": { "directory": "/work" },
        })
    );
    assert_eq!(listed[1]["parentID"], "ses_old");
    // One the agents keep already isn't listed again.
    let kept = BTreeSet::from(["ses_old".to_owned()]);
    let rest = history.listed(kept).await.unwrap();
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0]["id"], "ses_child");
}

/// Whoever would take one that isn't listed for deleted is told where one can't be read.
#[tokio::test]
async fn one_that_cant_be_read_is_left_out_of_the_list_and_an_error_for_all_of_them() {
    let home = home_with_two();
    let store = SessionStore::new(home.path().join("agents/sessions"));
    let history = OpenCodeHistory::new(home.path(), None, store.clone());
    assert_eq!(history.every(BTreeSet::new()).await.unwrap().len(), 2);
    let database = home.path().join("data/opencode/opencode.db");
    Connection::open(&database).unwrap().execute("UPDATE session_v2 SET directory = x'ff' WHERE id = 'ses_child'", []).unwrap();
    let history = OpenCodeHistory::new(home.path(), None, store.clone());
    assert_eq!(history.listed(BTreeSet::new()).await.unwrap().len(), 1);
    assert!(history.every(BTreeSet::new()).await.is_err());
    std::fs::write(&database, "not a database, but long enough to be read as one").unwrap();
    assert!(OpenCodeHistory::new(home.path(), None, store.clone()).every(BTreeSet::new()).await.is_err());
    std::fs::remove_file(&database).unwrap();
    assert!(OpenCodeHistory::new(home.path(), None, store).every(BTreeSet::new()).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_home_without_its_database_lists_none_and_takes_none() {
    let home = tempfile::tempdir().unwrap();
    let store = SessionStore::new(home.path().join("agents/sessions"));
    let history = OpenCodeHistory::new(home.path(), None, store);
    assert!(history.listed(BTreeSet::new()).await.unwrap().is_empty());
    assert!(!history.take("ses_old").await.unwrap());
}

#[tokio::test]
async fn one_of_its_conversations_needs_opencode_to_be_taken() {
    let home = home_with_two();
    let store = SessionStore::new(home.path().join("agents/sessions"));
    let history = OpenCodeHistory::new(home.path(), None, store.clone());
    assert!(!history.take("ses_unknown").await.unwrap());
    let error = history.take("ses_old").await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
    assert!(store.read("ses_old").await.unwrap().is_none());
}

#[tokio::test]
async fn its_words_are_read_in_order_without_taking_it_in() {
    let home = home_with_two();
    {
        let db = Connection::open(home.path().join("data/opencode/opencode.db")).unwrap();
        db.execute_batch(
            "DELETE FROM session_message;
             INSERT INTO session_message (id, session_id, type, seq, data) VALUES
               ('msg_b', 'ses_old', 'assistant', 2, '{\"content\":[{\"type\":\"text\",\"text\":\"An answer.\"}]}'),
               ('msg_a', 'ses_old', 'user', 1, '{\"text\":\"A question.\"}'),
               ('msg_x', 'ses_old', 'user', 3, 'not json');",
        )
        .unwrap();
    }
    let store = SessionStore::new(home.path().join("agents/sessions"));
    let history = OpenCodeHistory::new(home.path(), None, store.clone());
    let rows = history.transcript("ses_old").await.unwrap().unwrap();
    assert_eq!(
        Value::Array(rows),
        json!([
            { "id": "msg_a", "type": "user", "text": "A question." },
            { "id": "msg_b", "type": "assistant", "content": [{ "type": "text", "text": "An answer." }] },
        ])
    );
    let visited = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let each = visited.clone();
    history.visit_transcript("ses_old", true, move |row| each.lock().unwrap().push(row["id"].clone())).await.unwrap().unwrap();
    assert_eq!(*visited.lock().unwrap(), ["msg_a", "msg_b"]);
    assert!(history.transcript("ses_unknown").await.unwrap().is_none());
    assert!(store.read("ses_old").await.unwrap().is_none());
}

#[tokio::test]
async fn a_historical_mac_conversation_opens_without_an_opencode_executable() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("data/opencode");
    std::fs::create_dir_all(&path).unwrap();
    let db = Connection::open(path.join("opencode.db")).unwrap();
    db.execute_batch(include_str!("../../../../test/fixtures/rehome/engine-2.2.6.sql")).unwrap();
    let id: String = db.query_row("SELECT id FROM session_v2 WHERE EXISTS (SELECT 1 FROM session_message WHERE session_id = session_v2.id) LIMIT 1", [], |row| row.get(0)).unwrap();
    drop(db);
    let store = SessionStore::new(home.path().join("agents/sessions"));
    let history = OpenCodeHistory::new(home.path(), None, store.clone());
    let before = history.transcript(&id).await.unwrap().unwrap();
    assert!(!before.is_empty());
    assert!(history.take(&id).await.unwrap());
    assert!(store.read(&id).await.unwrap().is_some());
}

#[tokio::test]
async fn released_opencode_conversations_are_available_before_the_schema_migration() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("data/opencode");
    std::fs::create_dir_all(&folder).unwrap();
    let db = Connection::open(folder.join("opencode.db")).unwrap();
    db.execute_batch(include_str!(
        "../../../../test/fixtures/rehome/engine-2.0.32.sql"
    ))
    .unwrap();
    let store = SessionStore::new(home.path().join("agents/sessions"));
    let history = OpenCodeHistory::new(home.path(), None, store);
    let listed = history.all().await.unwrap();
    assert_eq!(listed.len(), 5);
    let first = &listed[0];
    assert_eq!(first["title"], "git edit");
    assert_eq!(
        first["time"],
        json!({
            "created": 1794773547759_i64,
            "updated": 1794773548269_i64,
            "idle": 1794773548270_i64,
        })
    );
    let id = first["id"].as_str().unwrap();
    assert_eq!(
        history.header(id).await.unwrap().as_ref(),
        Some(first.as_ref())
    );
    // Once OpenCode has migrated the same database, the new field appears too.
    db.execute_batch(
        "ALTER TABLE session_v2 ADD COLUMN time_busy INTEGER;
         UPDATE session_v2 SET time_busy = 1794773547760 WHERE title = 'git edit';",
    )
    .unwrap();
    assert_eq!(
        history.header(id).await.unwrap().unwrap()["time"]["busy"],
        1794773547760_i64
    );
}

#[tokio::test]
async fn moved_native_history_stays_retired_until_a_new_local_agent_slot_owns_it() {
    let home = home_with_two();
    let store = SessionStore::new(home.path().join("agents/sessions"));
    let history = OpenCodeHistory::new(home.path(), None, store.clone());
    let database = home.path().join("data/opencode/opencode.db");
    std::fs::write(home.path().join("data/opencode-native-migration.json"), json!({
        "version":1, "complete":true, "database":database, "sessions":["ses_old"]
    }).to_string()).unwrap();
    let header = history.header("ses_old").await.unwrap().unwrap();
    let state = json!({"acpSession":"ses_old"}).as_object().unwrap().clone();
    store.create(header.clone()).await.unwrap();
    store.save_imported_state("ses_old", AgentKind::OpenCode.provider(), state.clone()).await.unwrap();
    assert!(store.retire_moved("ses_old").await.unwrap());
    assert!(history.all().await.unwrap().is_empty());
    assert!(history.header("ses_old").await.unwrap().is_none());
    assert!(history.header("ses_child").await.unwrap().is_none());
    // The terminal's database was not modified, and a returned move with an
    // explicit local slot may re-establish ownership without reviving the
    // historical raw list receipt.
    let db = Connection::open(&database).unwrap();
    assert_eq!(db.query_row("SELECT count(*) FROM session_v2", [], |row| row.get::<_,i64>(0)).unwrap(), 2);
    drop(db);
    store.create(header).await.unwrap();
    store.save_imported_state("ses_old", AgentKind::OpenCode.provider(), state).await.unwrap();
    assert!(history.native_ids().await.unwrap().contains("ses_old"));
    assert!(history.header("ses_old").await.unwrap().is_some());
    assert!(history.all().await.unwrap().is_empty());
}

#[tokio::test]
async fn moved_native_retirement_waits_for_the_shared_deletion_lock() {
    let home = home_with_two();
    let root = home.path().join("agents/sessions");
    let store = SessionStore::new(root.clone());
    let history = OpenCodeHistory::new(home.path(), None, store.clone());
    let database = home.path().join("data/opencode/opencode.db");
    std::fs::write(home.path().join("data/opencode-native-migration.json"), json!({
        "version":1, "complete":true, "database":database, "sessions":["ses_old"]
    }).to_string()).unwrap();
    let header = history.header("ses_old").await.unwrap().unwrap();
    let state = json!({"acpSession":"ses_old"}).as_object().unwrap().clone();
    store.create(header.clone()).await.unwrap();
    store.save_imported_state("ses_old", AgentKind::OpenCode.provider(), state.clone()).await.unwrap();
    let mut other = header;
    other.insert("id".into(), json!("ses_other"));
    store.create(other).await.unwrap();
    store.save_imported_state("ses_other", AgentKind::OpenCode.provider(), state).await.unwrap();

    // Hold the same lock used by explicit deletion. Wait for either the
    // pending-lock marker or premature completion, not an arbitrary delay.
    let lock = kuvo_store::locks::OwnedLock::acquire(&root.join(".native-delete.lock"), std::time::Duration::from_secs(1)).unwrap();
    let moving = store.clone();
    let retiring = tokio::spawn(async move { moving.retire_moved("ses_old").await });
    let waiting = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if retiring.is_finished() { return false; }
            if std::fs::read_dir(&root).unwrap().any(|entry| {
                entry.unwrap().file_name().to_string_lossy().starts_with(".native-delete.lock.pending-")
            }) { return true; }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }).await;
    drop(lock);
    assert!(retiring.await.unwrap().unwrap());
    assert_eq!(waiting.unwrap(), true, "move retirement bypassed the deletion lock");
    assert!(store.retire_moved("ses_other").await.unwrap());
    assert!(history.header("ses_old").await.unwrap().is_none());
}

// OpenCode's database is the terminal's too: an earlier conversation of a deleted one is only
// let go of, so it isn't listed again as one of Kuvo's, and no row is removed.
#[tokio::test]
async fn deleting_a_conversation_lets_go_of_the_opencode_ones_it_had_before() {
    for another_is_it in [false, true] {
        let home = home_with_two();
        let store = SessionStore::new(home.path().join("agents/sessions"));
        let history = OpenCodeHistory::new(home.path(), None, store.clone());
        let database = home.path().join("data/opencode/opencode.db");
        std::fs::write(home.path().join("data/opencode-native-migration.json"), json!({
            "version":1, "complete":true, "database":database, "sessions":["ses_old"]
        }).to_string()).unwrap();
        let state = |native: &str| json!({"opencodeSession":native}).as_object().unwrap().clone();
        let opencode = AgentKind::OpenCode.provider();
        let mut ids = vec!["ses_kuvo"];
        if another_is_it { ids.push("ses_old"); }
        for id in ids {
            let header = json!({"id":id, "location":{"directory":"/work"}});
            store.create(header.as_object().unwrap().clone()).await.unwrap();
        }
        // (Let go of first, as OpenCode says it has it no more, then the new one.)
        store.save_imported_state("ses_kuvo", opencode, state("ses_old")).await.unwrap();
        store.save_fresh_state("ses_kuvo", opencode, Map::new()).await.unwrap();
        store.save_fresh_state("ses_kuvo", opencode, state("ses_next")).await.unwrap();
        // What may be read as ours is as it was: an earlier one adds nothing to it.
        assert_eq!(history.native_ids().await.unwrap(),
            BTreeSet::from(["ses_old".to_owned(), "ses_next".to_owned()]));
        assert!(store.delete("ses_kuvo").await.unwrap());
        assert_eq!(history.native_ids().await.unwrap().contains("ses_old"), another_is_it);
        assert_eq!(history.header("ses_old").await.unwrap().is_some(), another_is_it);
        assert_eq!(history.all().await.unwrap().len(), usize::from(another_is_it));
        let rows = Connection::open(&database).unwrap()
            .query_row("SELECT count(*) FROM session_v2", [], |row| row.get::<_, i64>(0)).unwrap();
        assert_eq!(rows, 2, "the terminal keeps its rows");
    }
}

/// A home whose OpenCode history moved to its own store: the journal lists `ses_old`, and the
/// database's `ses_child` is the terminal's until a conversation here holds it.
fn moved_home() -> (tempfile::TempDir, SessionStore, OpenCodeHistory) {
    let home = home_with_two();
    let database = home.path().join("data/opencode/opencode.db");
    Connection::open(&database).unwrap()
        .execute("UPDATE session_message SET type = 'user', data = '{\"text\":\"A question.\"}'", []).unwrap();
    std::fs::write(home.path().join("data/opencode-native-migration.json"), json!({
        "version":1, "complete":true, "database":database, "sessions":["ses_old"]
    }).to_string()).unwrap();
    let store = SessionStore::new(home.path().join("agents/sessions"));
    let history = OpenCodeHistory::new(home.path(), None, store.clone());
    (home, store, history)
}

async fn save(store: &SessionStore, id: &str, provider: &str, state: Value) {
    if store.read(id).await.unwrap().is_none() {
        let header = json!({"id":id, "location":{"directory":"/work"}});
        store.create(header.as_object().unwrap().clone()).await.unwrap();
    }
    assert!(store.save_state(id, provider, state.as_object().unwrap().clone()).await.unwrap());
}

#[tokio::test]
async fn one_conversation_is_answered_without_reading_every_other_ones_slot() {
    let (home, store, history) = moved_home();
    Connection::open(home.path().join("data/opencode/opencode.db")).unwrap()
        .execute("INSERT INTO session_v2 (id, project_id, directory, time_created, time_updated) VALUES ('ses_native', 'prj', '/work', 6, 7)", []).unwrap();
    // (Listed after the unreadable one, so going through them all would meet that first.)
    save(&store, "ses_zholder", AgentKind::OpenCode.provider(), json!({"opencodeSession":"ses_native"})).await;
    save(&store, "ses_claude", AgentKind::Claude.provider(), json!({"claudeSession":"native"})).await;
    save(&store, "ses_unreadable", AgentKind::Claude.provider(), json!({})).await;
    // A sweep lists every conversation, then asks for each.
    assert_eq!(history.retention_headers().await.unwrap().len(), 2);
    // (Any look at this one's slot fails, so an answer shows it wasn't looked at.)
    std::fs::write(home.path().join("agents/sessions/ses_unreadable/agent.json"), "not json").unwrap();
    assert!(history.header("ses_old").await.unwrap().is_some());
    assert!(history.transcript("ses_old").await.unwrap().is_some());
    assert!(history.retention_transcript("ses_old").await.unwrap().is_some());
    assert!(history.owns_native("ses_old").await.unwrap());
    // One held under another ID is looked for where it was.
    assert!(history.retention_transcript("ses_native").await.unwrap().is_some());
    assert!(history.owns_native("ses_native").await.unwrap());
    // Another agent's, which the database hasn't, needs no look either.
    assert!(history.retention_transcript("ses_claude").await.unwrap().is_none());
    assert!(history.header("ses_claude").await.unwrap().is_none());
    // Whose the terminal's row is can't be told while a slot can't be read: never guessed.
    assert!(history.header("ses_child").await.is_err());
    assert!(history.owns_native("ses_child").await.is_err());
    assert!(history.native_ids().await.is_err());
    assert!(history.retention_headers().await.is_err());
}

#[tokio::test]
async fn every_slot_is_read_in_one_task_however_many_conversations_there_are() {
    let (_home, store, history) = moved_home();
    for at in 0..64 {
        save(&store, &format!("ses_kuvo{at:02}"), AgentKind::OpenCode.provider(), json!({"opencodeSession":format!("ses_native{at:02}")})).await;
    }
    // (The folder's watch is set up by the first.)
    assert_eq!(history.native_ids().await.unwrap().len(), 65);
    // A task waited for is at most a poll more: one for each conversation would be 64.
    let mut polls = 0;
    let mut reading = std::pin::pin!(history.native_ids());
    let ids = std::future::poll_fn(|context| {
        polls += 1;
        reading.as_mut().poll(context)
    }).await.unwrap();
    assert_eq!(ids.len(), 65);
    assert!(polls <= 8, "{polls} waits for 64 conversations");
}

#[tokio::test]
async fn a_slot_changed_or_removed_counts_at_once() {
    let (home, store, history) = moved_home();
    let history = &history;
    let held = |id: &'static str| async move {
        // (The whole list is read last, so each of these starts from what was last seen.)
        let held = history.owns_native(id).await.unwrap();
        assert_eq!(history.header(id).await.unwrap().is_some(), held, "{id}");
        assert_eq!(history.transcript(id).await.unwrap().is_some(), held, "{id}");
        assert_eq!(history.retention_transcript(id).await.unwrap().is_some(), held, "{id}");
        assert_eq!(history.native_ids().await.unwrap().contains(id), held, "{id}");
        held
    };
    let opencode = AgentKind::OpenCode.provider();
    save(&store, "ses_kuvo", AgentKind::Claude.provider(), json!({"claudeSession":"ses_child"})).await;
    assert!(!held("ses_child").await, "another agent's slot isn't OpenCode's");
    save(&store, "ses_kuvo", opencode, json!({"opencodeSession":"ses_child"})).await;
    assert!(held("ses_child").await);
    // A conversation under another ID doesn't become OpenCode's own by holding one.
    assert!(!history.owns_native("ses_kuvo").await.unwrap());
    // Its slot moves to another native conversation.
    save(&store, "ses_kuvo", opencode, json!({"opencodeSession":"ses_next"})).await;
    assert!(!held("ses_child").await);
    assert!(history.owns_native("ses_next").await.unwrap());
    // Another conversation takes it up, then lets go of it.
    save(&store, "ses_other", opencode, json!({"opencodeSession":"ses_child"})).await;
    assert!(held("ses_child").await);
    save(&store, "ses_other", opencode, json!({"opencodeSession":"ses_third"})).await;
    assert!(!held("ses_child").await);
    // Written or removed by another program, with nothing told to this store.
    let record = home.path().join("agents/sessions/ses_kuvo/agent.json");
    std::fs::write(&record, json!({"threads":{opencode:{"state":{"acpSession":"ses_child"}}}}).to_string()).unwrap();
    assert!(held("ses_child").await);
    std::fs::remove_file(&record).unwrap();
    assert!(!held("ses_child").await);
    // Its conversation goes.
    save(&store, "ses_kuvo", opencode, json!({"opencodeSession":"ses_child"})).await;
    assert!(held("ses_child").await);
    assert!(store.retire_moved("ses_kuvo").await.unwrap());
    assert!(!held("ses_child").await);
    assert!(held("ses_old").await, "the journal's own stay");
}

/// One let go of by a fresh start is no longer ours to read, whoever was last seen holding it, but
/// another conversation that had it before still keeps it from being let go of for good.
#[tokio::test]
async fn one_had_before_is_looked_up_fresh_and_kept_while_another_conversation_lists_it() {
    let (home, store, history) = moved_home();
    let opencode = AgentKind::OpenCode.provider();
    save(&store, "ses_kuvo", opencode, json!({"opencodeSession":"ses_child"})).await;
    assert!(history.native_ids().await.unwrap().contains("ses_child"));
    save(&store, "ses_kuvo", opencode, json!({"opencodeSession":"ses_old"})).await;
    assert!(!history.owns_native("ses_child").await.unwrap());
    assert!(history.header("ses_child").await.unwrap().is_none());
    // What it had before can't be read: what it has now still can, and nothing more becomes ours.
    let record = home.path().join("agents/sessions/ses_kuvo/agent.json");
    let mut agent: Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
    assert_eq!(agent["earlierThreads"], json!([{"provider":opencode,"id":"ses_child"}]));
    agent["earlierThreads"] = json!([{"provider":opencode}]);
    std::fs::write(&record, agent.to_string()).unwrap();
    assert!(history.owns_native("ses_old").await.unwrap());
    assert!(!history.owns_native("ses_child").await.unwrap());
    assert_eq!(history.native_ids().await.unwrap(), BTreeSet::from(["ses_old".to_owned()]));
    // The other one had `ses_old` before: it stays until that one goes too.
    for native in ["ses_old", "ses_next"] {
        save(&store, "ses_other", opencode, json!({"opencodeSession":native})).await;
    }
    for (id, stays) in [("ses_kuvo", true), ("ses_other", false)] {
        assert!(store.delete(id).await.unwrap());
        assert_eq!(history.owns_native("ses_old").await.unwrap(), stays, "{id}");
        assert_eq!(history.header("ses_old").await.unwrap().is_some(), stays, "{id}");
        assert_eq!(history.retention_transcript("ses_old").await.unwrap().is_some(), stays, "{id}");
    }
}

/// Both released Mac versions used the 50-migration database. Opening its
/// staged copy should not depend on starting an installed coding agent.
#[tokio::test]
async fn a_migrated_conversation_opens_even_if_the_installed_program_cannot_start() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("data/opencode");
    std::fs::create_dir_all(&path).unwrap();
    let db = Connection::open(path.join("opencode.db")).unwrap();
    db.execute_batch(include_str!("../../../../test/fixtures/rehome/engine-2.0.32.sql")).unwrap();
    db.execute_batch(include_str!("../../../kuvo_move/src/mac/engine_50_to_59.sql")).unwrap();
    let id: String = db.query_row("SELECT id FROM session_v2 WHERE title = 'git edit'", [], |row| row.get(0)).unwrap();
    let revert = json!({"messageID":"msg_demo", "files":[]});
    db.execute("UPDATE session_v2 SET revert = ?1 WHERE id = ?2", [&revert.to_string(), &id]).unwrap();
    let fork: String = db.query_row("SELECT id FROM session_v2 WHERE fork_session_id IS NOT NULL", [], |row| row.get(0)).unwrap();
    drop(db);
    let store = SessionStore::new(home.path().join("agents/sessions"));
    let history = history_with_unavailable_program(home.path(), store.clone());
    let before = history.transcript(&id).await.unwrap().unwrap();
    assert!(!before.is_empty());
    let (one, two) = tokio::join!(history.take(&id), history.take(&id));
    assert!(one.unwrap() && two.unwrap());
    let page = store.conversation_page(&id, None, 100, crate::session_store::MessageOrder::OldestFirst).await.unwrap().unwrap();
    assert_eq!(page.messages, before);
    assert_eq!(store.read(&id).await.unwrap().unwrap().shared_fields()["revert"], revert);
    assert!(history.take(&fork).await.unwrap());
    assert_eq!(store.read(&fork).await.unwrap().unwrap().shared_fields()["fork"], json!({
        "sessionID":"ses_e1f2902d8ffecmgtpdgKfSv9dT",
        "boundary":{"type":"before","messageID":"msg_00000000000000000000000002"}
    }));
}

#[tokio::test]
async fn moved_and_deleted_imports_stay_retired_across_native_migration() {
    let home = tempfile::tempdir().unwrap();
    let path = kuvo_store::home::legacy_opencode_database(home.path());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = Connection::open(&path).unwrap();
    db.execute_batch(include_str!("../../../../test/fixtures/rehome/engine-2.0.32.sql")).unwrap();
    db.execute_batch(include_str!("../../../kuvo_move/src/mac/engine_50_to_59.sql")).unwrap();
    let store = SessionStore::new(home.path().join("agents/sessions"));
    let history = OpenCodeHistory::new(home.path(), None, store.clone());
    let all = history.all().await.unwrap();
    let moved = all[0]["id"].as_str().unwrap();
    let deleted = all[1]["id"].as_str().unwrap();
    for id in [moved, deleted] {
        assert!(history.take(id).await.unwrap());
    }
    assert!(store.retire_moved(moved).await.unwrap());
    assert!(store.delete(deleted).await.unwrap());
    for complete in [false, true] {
        if complete {
            std::fs::write(home.path().join("data/opencode-native-migration.json"), json!({
                "version":1, "complete":true, "database":path, "sessions":[moved, deleted]
            }).to_string()).unwrap();
        }
        for id in [moved, deleted] {
            assert!(history.header(id).await.unwrap().is_none());
            assert!(history.all().await.unwrap().iter().all(|row| row["id"] != id));
            assert!(history.retention_headers().await.unwrap().iter().all(|row| row["id"] != id));
        }
    }
    assert_eq!(db.query_row("SELECT count(*) FROM session_v2", [], |row| row.get::<_,i64>(0)).unwrap(), 5);
}

/// An export waiting for the coding agent must not hold up Chief or a
/// project conversation already kept here.
#[tokio::test]
async fn a_saved_conversation_opens_while_another_waits_for_export() {
    let home = home_with_two();
    let store = SessionStore::new(home.path().join("agents/sessions"));
    store.create(json!({"id":"ses_chief"}).as_object().unwrap().clone()).await.unwrap();
    let history = history_with_unavailable_program(home.path(), store);
    let server = history.0.server.as_ref().unwrap();

    // Hold the export program for the duration of the read. Poll the
    // old conversation first so its import is in flight before Chief.
    server.with_export_program(|_| async {
        tokio::select! {
            biased;
            result = history.take("ses_old") => panic!("export should still be waiting: {result:?}"),
            result = tokio::time::timeout(Duration::from_secs(5), history.take("ses_chief")) => {
                assert!(result.unwrap().unwrap());
            }
        }
        Ok(())
    }).await.unwrap().unwrap();
}

fn history_with_unavailable_program(home: &Path, store: SessionStore) -> OpenCodeHistory {
    let executable = home.join("unavailable");
    std::fs::write(&executable, b"").unwrap();
    let program = OpenCodeProgram { executable, env: Default::default() };
    let server = crate::opencode::Server::legacy_private(home, program.clone());
    OpenCodeHistory::new(home, Some(program), store).with_server(Some(server))
}
