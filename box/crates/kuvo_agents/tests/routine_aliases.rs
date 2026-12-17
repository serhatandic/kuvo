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
