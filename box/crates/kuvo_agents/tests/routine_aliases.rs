// Real transcript stores in temporary homes. Plain SQLite connections stand in for older writers.
use kuvo_agents::session_store::SessionStore;
use serde_json::json;

const ID: &str = "ses_aliases";

async fn store_with_session(root: &std::path::Path) -> SessionStore {
    let store = SessionStore::new(root.join("agents/sessions"));
    store
        .create(
            json!({
                "id": ID,
                "time": { "created": 1 },
                "location": { "directory": root },
            })
            .as_object()
            .unwrap()
            .clone(),
        )
        .await
        .unwrap();
    store
}

#[tokio::test]
async fn routine_aliases_are_indexed_through_insert_update_and_delete() {
    let scratch = tempfile::tempdir().unwrap();
    let store = store_with_session(scratch.path()).await;
    let aggregate = |aliases: &[&str], text: &str| {
        json!({
            "type": "user",
            "id": "msg_aggregate",
            "text": text,
            "time": { "created": 2 },
            "metadata": { "kuvo": { "routineAliases": aliases } },
        })
    };

    store
        .write_messages(ID, vec![aggregate(&["msg_first", "msg_second"], "one")])
        .await
        .unwrap();
    assert!(store.has_message(ID, "msg_aggregate").await.unwrap());
    assert!(store.has_message(ID, "msg_first").await.unwrap());
    assert!(store.has_message(ID, "msg_second").await.unwrap());
    assert!(!store.has_message(ID, "msg_missing").await.unwrap());

    store
        .write_messages(ID, vec![aggregate(&["msg_third"], "two")])
        .await
        .unwrap();
    assert!(!store.has_message(ID, "msg_first").await.unwrap());
    assert!(!store.has_message(ID, "msg_second").await.unwrap());
    assert!(store.has_message(ID, "msg_third").await.unwrap());

    let path = scratch.path().join("agents/sessions").join(ID).join("messages-v1.sqlite");
    let db = rusqlite::Connection::open(&path).unwrap();
    let aliases = || -> Vec<String> {
        let mut statement = db.prepare("SELECT alias FROM message_alias ORDER BY alias").unwrap();
        statement.query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect()
    };
    assert_eq!(aliases(), ["msg_third"]);
    db.execute("DELETE FROM message WHERE id = ?1", ["msg_aggregate"]).unwrap();
    assert!(aliases().is_empty());
    assert!(!store.has_message(ID, "msg_third").await.unwrap());
    assert!(!store.has_message(ID, "msg_aggregate").await.unwrap());
}

#[tokio::test]
async fn a_transcript_without_the_alias_index_reads_aliases_and_builds_it_on_the_next_write() {
    let scratch = tempfile::tempdir().unwrap();
    let store = store_with_session(scratch.path()).await;
    store
        .write_messages(
            ID,
            vec![json!({
                "type": "user",
                "id": "msg_aggregate",
                "text": "one",
                "time": { "created": 2 },
                "metadata": { "kuvo": { "routineAliases": ["msg_kept"] } },
            })],
        )
        .await
        .unwrap();
    // A transcript written before the alias table existed.
    let path = scratch.path().join("agents/sessions").join(ID).join("messages-v1.sqlite");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "DROP TRIGGER IF EXISTS message_alias_insert;
         DROP TRIGGER IF EXISTS message_alias_update;
         DROP TRIGGER IF EXISTS message_alias_delete;
         DROP TABLE IF EXISTS message_alias;",
    )
    .unwrap();
    drop(db);

    assert!(store.has_message(ID, "msg_kept").await.unwrap());

    store
        .write_messages(
            ID,
            vec![json!({
                "type": "assistant",
                "id": "msg_reply",
                "content": [{ "type": "text", "text": "done" }],
                "time": { "created": 3 },
            })],
        )
        .await
        .unwrap();
    assert!(store.has_message(ID, "msg_kept").await.unwrap());
    let db = rusqlite::Connection::open(&path).unwrap();
    let kept: i64 = db
        .query_row(
            "SELECT count(*) FROM message WHERE id = 'msg_reply' AND instr(body, 'routineAliases') = 0",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let indexed: i64 = db
        .query_row(
            "SELECT count(*) FROM message_alias WHERE alias = 'msg_kept' AND message = 'msg_aggregate'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!((kept, indexed), (1, 1));
}

#[tokio::test]
async fn a_pending_steer_matches_the_old_delivery_check() {
    let scratch = tempfile::tempdir().unwrap();
    let store = store_with_session(scratch.path()).await;
    store
        .write_messages(
            ID,
            vec![
                json!({
                    "type": "user",
                    "id": "msg_pending",
                    "text": "waiting for the agent",
                    "time": { "created": 2 },
                    "metadata": { "kuvo": {
                        "steerPending": true,
                        "routineAliases": ["msg_pending_alias"],
                    } },
                }),
                json!({
                    "type": "user",
                    "id": "msg_ready",
                    "text": "already taken",
                    "time": { "created": 3 },
                    "metadata": { "kuvo": { "routineAliases": ["msg_ready_alias"] } },
                }),
            ],
        )
        .await
        .unwrap();
    let path = scratch.path().join("agents/sessions").join(ID).join("messages-v1.sqlite");
    let db = rusqlite::Connection::open(&path).unwrap();
    let old = |message: &str| -> bool {
        let found: i64 = db
            .query_row(
                "SELECT CASE WHEN EXISTS(SELECT 1 FROM message WHERE id = ?1 AND COALESCE(json_extract(body, '$.metadata.kuvo.steerPending'), 0) <> 1) THEN 1 ELSE EXISTS(
                    SELECT 1 FROM message, json_each(message.body, '$.metadata.kuvo.routineAliases') alias WHERE alias.value = ?1) END",
                [message],
                |row| row.get(0),
            )
            .unwrap();
        found == 1
    };
    for (message, expected) in [
        ("msg_pending", false),
        ("msg_pending_alias", true),
        ("msg_ready", true),
        ("msg_ready_alias", true),
        ("msg_missing", false),
    ] {
        assert_eq!(old(message), expected, "the old body scan for {message}");
        assert_eq!(store.has_message(ID, message).await.unwrap(), old(message), "has_message for {message}");
    }
}

fn aggregate(id: &str, aliases: &[&str]) -> serde_json::Value {
    json!({"id":id, "type":"user", "text":"news", "metadata":{"kuvo":{"routineAliases":aliases}}})
}

#[tokio::test]
async fn rewriting_one_aggregate_keeps_delivery_through_the_other() {
    let scratch = tempfile::tempdir().unwrap();
    let store = store_with_session(scratch.path()).await;
    store
        .write_messages(
            ID,
            vec![
                aggregate("msg_first", &["shared", "first"]),
                aggregate("msg_second", &["shared", "second"]),
            ],
        )
        .await
        .unwrap();
    store
        .write_messages(ID, vec![aggregate("msg_first", &[])])
        .await
        .unwrap();
    assert!(store.has_message(ID, "shared").await.unwrap());
    assert!(!store.has_message(ID, "first").await.unwrap());
    store
        .write_messages(ID, vec![aggregate("msg_second", &[])])
        .await
        .unwrap();
    assert!(!store.has_message(ID, "shared").await.unwrap());
    store
        .write_messages(ID, vec![aggregate("msg_first", &["shared"])])
        .await
        .unwrap();
    assert!(store.has_message(ID, "shared").await.unwrap());
}

#[tokio::test]
async fn legacy_aliases_follow_positions_even_when_an_older_writer_replaces_rows() {
    let scratch = tempfile::tempdir().unwrap();
    let store = store_with_session(scratch.path()).await;
    let folder = scratch.path().join("agents/sessions").join(ID);
    let legacy = json!([
        aggregate("same", &["one", "both"]),
        aggregate("same", &["two", "both"]),
        {"type":"user", "metadata":{"kuvo":{"routineAliases":["unnamed", 42, null]}}}
    ]);
    std::fs::write(folder.join("messages.json"), legacy.to_string()).unwrap();
    store
        .write_messages(ID, vec![aggregate("new", &[])])
        .await
        .unwrap();
    for alias in ["one", "both", "two", "unnamed"] {
        assert!(store.has_message(ID, alias).await.unwrap(), "{alias}");
    }
    assert!(!store.has_message(ID, "42").await.unwrap());
    let db = rusqlite::Connection::open(folder.join("messages-v1.sqlite")).unwrap();
    db.execute_batch("PRAGMA trusted_schema=OFF; VACUUM;").unwrap();
    db.execute(
        "INSERT OR REPLACE INTO message(position,id,body) VALUES(0,'different',?1)",
        [aggregate("different", &["new_alias"]).to_string()],
    )
    .unwrap();
    assert!(!store.has_message(ID, "one").await.unwrap());
    assert!(store.has_message(ID, "both").await.unwrap());
    assert!(store.has_message(ID, "new_alias").await.unwrap());
    db.execute(
        "UPDATE message SET position=99, body=?1 WHERE position=1",
        [aggregate("same", &["moved"]).to_string()],
    )
    .unwrap();
    assert!(!store.has_message(ID, "both").await.unwrap());
    assert!(store.has_message(ID, "moved").await.unwrap());
    db.execute("DELETE FROM message WHERE position=99", []).unwrap();
    assert!(!store.has_message(ID, "moved").await.unwrap());
    assert_eq!(
        std::fs::read_to_string(folder.join("messages.json")).unwrap(),
        legacy.to_string()
    );
}

#[tokio::test]
async fn an_incomplete_old_index_is_ignored_until_the_rebuild_commits() {
    let scratch = tempfile::tempdir().unwrap();
    let store = store_with_session(scratch.path()).await;
    let prose = json!({"id":"plain", "type":"user", "text":"routineAliases"});
    store.write_messages(ID, vec![prose]).await.unwrap();
    assert!(!store.has_message(ID, "routineAliases").await.unwrap());
    let path = scratch
        .path()
        .join("agents/sessions")
        .join(ID)
        .join("messages-v1.sqlite");
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch(
        r#"
        DROP TRIGGER message_alias_insert;
        DROP TRIGGER message_alias_update;
        DROP TRIGGER message_alias_delete;
        DROP TABLE message_alias;
        CREATE TABLE message_alias(alias TEXT PRIMARY KEY, message TEXT NOT NULL);
        INSERT INTO message_alias VALUES ('stale','gone');
        INSERT INTO message(position,id,body) VALUES
          (5,'broken','{'),
          (7,'escaped','{"metadata":{"kuvo":{"routine\u0041liases":["kept"]}}}');
        BEGIN;
    "#,
    )
    .unwrap();
    // Hold a second reader across the writer's rebuild.
    let count = || {
        db.query_row(
            "SELECT count(*) FROM message_alias WHERE alias='stale'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    };
    assert_eq!(count(), 1);
    assert!(store.has_message(ID, "kept").await.unwrap());
    assert!(!store.has_message(ID, "stale").await.unwrap());
    store
        .write_messages(ID, vec![aggregate("next", &["added"])])
        .await
        .unwrap();
    assert_eq!(count(), 1);
    db.execute_batch("COMMIT").unwrap();
    assert_eq!(count(), 0);
    for alias in ["kept", "added"] {
        assert!(store.has_message(ID, alias).await.unwrap(), "{alias}");
    }
    assert!(!store.has_message(ID, "stale").await.unwrap());
}

#[tokio::test]
async fn older_writes_between_rebuild_pages_survive_a_restart() {
    let scratch = tempfile::tempdir().unwrap();
    let store = store_with_session(scratch.path()).await;
    store
        .write_messages(ID, vec![aggregate("first", &["old"])])
        .await
        .unwrap();
    let path = scratch
        .path()
        .join("agents/sessions")
        .join(ID)
        .join("messages-v1.sqlite");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "PRAGMA trusted_schema=OFF;
        DROP TRIGGER message_alias_insert;
        DROP TRIGGER message_alias_update;
        DROP TRIGGER message_alias_delete;
        DROP TABLE message_alias;
        WITH RECURSIVE ids(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM ids WHERE n<300)
        INSERT INTO message(position,id,body) SELECT n,'msg_'||n,'{}' FROM ids;",
    )
    .unwrap();
    db.execute(
        "UPDATE message SET body=?1 WHERE position=300",
        [aggregate("msg_300", &["last"]).to_string()],
    )
    .unwrap();
    store
        .write_messages(ID, vec![aggregate("append", &["new"])])
        .await
        .unwrap();
    // An older reader must never find a half-built index under the published name.
    let published = || {
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='message_alias')",
            [],
            |r| r.get::<_, bool>(0),
        )
        .unwrap()
    };
    assert!(!published());
    assert!(store.has_message(ID, "last").await.unwrap());
    db.execute(
        "UPDATE message SET body=?1 WHERE id='first'",
        [aggregate("first", &["changed"]).to_string()],
    )
    .unwrap();
    drop(store);
    let reopened = SessionStore::new(scratch.path().join("agents/sessions"));
    for i in 0..3 {
        reopened
            .write_messages(ID, vec![aggregate(&format!("next_{i}"), &[])])
            .await
            .unwrap();
    }
    assert!(published());
    for (alias, found) in [("old", false), ("changed", true), ("last", true), ("new", true)] {
        assert_eq!(reopened.has_message(ID, alias).await.unwrap(), found);
        // The older indexed reader's query still sees the same deliveries.
        let old: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM message_alias WHERE alias=?1)",
                [alias],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(old, found);
    }
}
