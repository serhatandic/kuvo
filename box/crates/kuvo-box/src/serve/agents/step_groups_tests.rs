//! A conversation's pages while no client follows the agents' feed: the real store, its source and
//! the engine. Each page's groups of steps are counted from what's saved now.

use super::sessions::Inventory;
use kuvo_agents::session_store::{MessageOrder, SessionStore};
use kuvo_engine::{AgentCall, AgentSessionRead, AgentSessionSource, Engine};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

/// The box's own source, with the rows it reads past a page counted.
struct Counted(Inventory, AtomicUsize);

impl AgentSessionSource for Counted {
    fn inventory(&self) -> AgentSessionRead<'_> {
        self.0.inventory()
    }
    fn before<'a>(&'a self, id: &'a str, message: &'a str, limit: u32) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async move {
            let rows = self.0.before(id, message, limit).await?;
            self.1.fetch_add(rows.as_ref().map_or(0, Vec::len), Ordering::SeqCst);
            Ok(rows)
        })
    }
    fn after<'a>(&'a self, id: &'a str, message: &'a str, limit: u32) -> AgentCall<'a, Vec<Value>> {
        Box::pin(async move {
            let rows = self.0.after(id, message, limit).await?;
            self.1.fetch_add(rows.len(), Ordering::SeqCst);
            Ok(rows)
        })
    }
    fn rewrites(&self, id: &str) -> Option<u64> {
        self.0.rewrites(id)
    }
}

const SESSION: &str = "ses_run";

fn command(n: usize) -> Value {
    json!({ "type": "assistant", "id": format!("msg_{n:04}"), "time": { "created": n }, "content": [
        { "type": "tool", "id": "t", "name": "shell", "state": { "status": "completed", "input": { "command": "make" } } },
    ] })
}

/// The newest page's one group (its key and line), and how many rows past the page were read for it.
async fn newest(engine: &Engine, store: &SessionStore, source: &Counted) -> (String, String, usize) {
    source.1.store(0, Ordering::SeqCst);
    let page = store.message_page(SESSION, None, 20, MessageOrder::NewestFirst).await.unwrap().unwrap();
    let rows = engine.shown_page(SESSION, page.messages).await;
    let groups = &rows[0]["metadata"]["kuvo"]["stepGroups"];
    assert_eq!(groups.as_array().map(Vec::len), Some(1), "{groups}");
    assert_eq!(groups[0]["partial"], Value::Null, "{groups}");
    let said = |key: &str| groups[0][key].as_str().unwrap().to_owned();
    (said("key"), said("line"), source.1.load(Ordering::SeqCst))
}

// Nobody follows the feed, so nothing but the saved change itself can say the count is old: an
// earlier step written anew and a mark on one are in the next page. The run going on after each
// still reads only the rows since the last page.
#[tokio::test]
async fn a_saved_change_before_the_page_is_in_the_next_page_with_no_one_following() {
    let home = tempfile::tempdir().unwrap();
    let store = SessionStore::new(home.path().join("agents/sessions"));
    let header = json!({ "id": SESSION, "title": "Run", "location": { "directory": home.path() }, "time": { "created": 0, "updated": 0 } });
    store.create(header.as_object().unwrap().clone()).await.unwrap();
    store.write_messages(SESSION, (1..=300).map(command).collect()).await.unwrap();
    let source = Arc::new(Counted(
        Inventory {
            store: store.clone(),
            running: None,
            home: home.path().to_owned(),
            agents: None,
            opencode: None,
            events: Default::default(),
        },
        AtomicUsize::new(0),
    ));
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(source.clone());
    let (key, line, _) = newest(&engine, &store, &source).await;
    assert_eq!((key.as_str(), line.as_str()), ("msg_0001", "Ran 300 commands"));

    // Its words now, where a command was.
    let mut words = command(150);
    words["content"] = json!([{ "type": "text", "text": "The first half is built." }]);
    store.write_messages(SESSION, vec![words]).await.unwrap();
    let (key, line, _) = newest(&engine, &store, &source).await;
    assert_eq!((key.as_str(), line.as_str()), ("msg_0151", "Ran 150 commands"));
    for n in 301..=303 {
        store.write_messages(SESSION, vec![command(n)]).await.unwrap();
        let (key, line, read) = newest(&engine, &store, &source).await;
        assert_eq!((key, line), ("msg_0151".to_owned(), format!("Ran {} commands", n - 150)));
        assert!(read <= 16, "the run was read again for one step: {read} rows");
    }

    // Marked as posted to a group chat, its words are the group's: the steps around it are one group.
    store.mark_row(SESSION, "msg_0150", "posted", json!({ "group": "grp_team", "title": "Team" })).await.unwrap();
    let (key, line, _) = newest(&engine, &store, &source).await;
    assert_eq!((key.as_str(), line.as_str()), ("msg_0001", "Ran 302 commands"));
    let (_, _, read) = newest(&engine, &store, &source).await;
    assert!(read <= 16, "an unchanged conversation was read again: {read} rows");
}
