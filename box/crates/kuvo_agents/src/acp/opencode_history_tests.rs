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
