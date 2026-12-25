//! Words found in a conversation: the real store, its source and the engine.

use std::sync::Arc;

use kuvo_agents::session_store::{MessageOrder, SessionStore};
use kuvo_engine::{Engine, Finding, Found};
use kuvo_words::{find::Words, shown};
use serde_json::{Value, json};

use super::sessions::Inventory;

const SESSION: &str = "ses_found";

struct Conversation {
    _home: tempfile::TempDir,
    store: SessionStore,
    engine: Engine,
    bot: bool,
}

async fn conversation(bot: bool, rows: Vec<Value>) -> Conversation {
    let home = tempfile::tempdir().unwrap();
    let store = SessionStore::new(home.path().join("agents/sessions"));
    let kuvo = if bot { json!({ "bot": "bot_finder" }) } else { json!({}) };
    let header = json!({ "id": SESSION, "title": "Found", "location": { "directory": home.path() }, "time": { "created": 0, "updated": 0 }, "metadata": { "kuvo": kuvo } });
    store.create(header.as_object().unwrap().clone()).await.unwrap();
    let source = Inventory {
        store: store.clone(), running: None, home: home.path().to_owned(), agents: None, opencode: None, events: Default::default(),
    };
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(Arc::new(source));
    let conversation = Conversation { _home: home, store, engine, bot };
    conversation.write(rows).await;
    conversation
}

impl Conversation {
    async fn write(&self, rows: Vec<Value>) {
        assert!(self.store.write_messages(SESSION, rows).await.unwrap());
    }

    async fn find(&self, words: &str) -> Found {
        self.engine.find_in(SESSION, Words::new(words).unwrap(), Finding::default()).await.unwrap().unwrap()
    }

    /// Where `words` are, each message with its count, newest first. The same as its pages say, read
    /// whole.
    async fn places(&self, words: &str) -> Vec<(String, usize)> {
        let found = self.find(words).await;
        let places: Vec<_> = found.places.iter().map(|place| (place.id.to_string(), place.count)).collect();
        assert_eq!((found.messages, found.matches), (places.len(), places.iter().map(|(_, count)| count).sum()));
        let page = self.store.conversation_page(SESSION, None, 1000, MessageOrder::NewestFirst).await.unwrap().unwrap();
        let wanted = Words::new(words).unwrap();
        let shown: Vec<_> = self.engine.shown_page(SESSION, page.messages).await.iter().filter_map(|row| {
            let count = shown::words(row, self.bot).iter().map(|text| wanted.count(text)).sum();
            (count > 0).then(|| (row["id"].as_str().unwrap().to_owned(), count))
        }).collect();
        assert_eq!(places, shown, "“{words}”: what's found isn't what its pages say");
        places
    }
}

fn place(n: usize, count: usize) -> (String, usize) {
    (format!("msg_{n:04}"), count)
}

fn row(n: usize, kind: &str, more: Value) -> Value {
    let mut row = json!({ "type": kind, "id": format!("msg_{n:04}"), "time": { "created": n, "completed": n } });
    row.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    row
}

fn yours(n: usize, text: &str) -> Value {
    row(n, "user", json!({ "text": text, "metadata": { "kuvo": { "person": true, "parts": { "words": text } } } }))
}

fn says(n: usize, text: &str) -> Value {
    row(n, "assistant", json!({ "finish": "stop", "content": [{ "type": "text", "text": text }] }))
}

fn runs(n: usize, name: &str, input: Value, printed: &str) -> Value {
    row(n, "assistant", json!({ "finish": "tool-calls", "content": [
        { "type": "tool", "id": format!("call_{n}"), "name": name, "state": { "status": "completed", "input": input, "content": [{ "type": "text", "text": printed }] } }
    ] }))
}

fn ends(n: usize) -> Value {
    row(n, "idle", json!({ "outcome": "succeeded" }))
}

#[tokio::test]
async fn words_are_found_as_the_conversation_shows_them() {
    let pasted = "Look:\nActivity Monitor log\nthanks";
    let mut paste = yours(1, pasted);
    paste["metadata"]["kuvo"]["parts"]["pasted"] = json!([{ "start": 6, "end": 26 }]);
    let old = row(2, "user", json!({ "text": format!("activity monitor, from before parts were kept\n\n<attached-files>\n{}\n/tmp/activity monitor.txt\n</attached-files>", kuvo_store::message_files::ATTACHED_HEADINGS[1]) }));
    let failed = row(12, "assistant", json!({ "error": { "message": "Activity Monitor quit." }, "content": [] }));
    let found = conversation(false, vec![
        paste, old,
        says(3, "Open **Activ**ity *Monitor*, then `activity monitor`."),
        says(4, "| Áctivity\u{a0}Monitor | x |\n|---|---|\n| ACTIVITY MONITOR | y |\n\n[Activity Monitor](https://example.test/activity-monitor)"),
        runs(5, "shell", json!({ "command": "open 'Activity Monitor'" }), "\u{1b}[31mActiv\u{1b}[0mity Monitor\nopened"),
        runs(6, "read", json!({ "filePath": "/activity monitor" }), "Activity Monitor"),
        runs(7, "mcp__kuvo__queue_update", json!({ "item": 4, "note": "The activity monitor is done" }), "Updated #4"),
        runs(8, "kuvo_send_message", json!({ "to": "ses_other", "text": "See the **activity** monitor" }), "Sent to Mira."),
        row(9, "assistant", json!({ "content": [{ "type": "reasoning", "text": "the activity monitor?" }] })),
        row(10, "user", json!({ "text": "[Session finished] \"Fix\" (address ses_a), after 3 min:\nActivity monitor fixed", "metadata": { "kuvo": { "note": { "line": "Its sessions", "from": "Its sessions" } } } })),
        row(11, "user", json!({ "text": "activity monitor, for the agent", "metadata": { "kuvo": { "note": { "line": "x" } } } })),
        failed, ends(13),
    ]).await;
    let all = [place(12, 1), place(10, 1), place(9, 1), place(8, 1), place(7, 1), place(5, 2), place(4, 3), place(3, 2), place(2, 2), place(1, 1)];
    assert_eq!(found.places("activity mon").await, all);
    // One more letter, one fewer, other words, and the first again.
    assert_eq!(found.places("activity moni").await, all);
    assert_eq!(found.places("ACTIVITY MO").await, all);
    assert_eq!(found.places("stopped").await, [place(12, 1)]);
    assert_eq!(found.places("for the agent").await, []);
    assert_eq!(found.places("example.test").await, []);
    assert_eq!(found.places("$ open").await, [place(5, 1)]);
    assert_eq!(found.places("activity mon").await, all);
}

#[tokio::test]
async fn whats_new_changed_or_marked_since_is_found_as_it_is_now() {
    let found = conversation(false, vec![yours(1, "pelican"), says(2, "one pelican"), ends(3), yours(4, "and?"), says(5, "a pel")]).await;
    assert_eq!(found.places("pelican").await, [place(2, 1), place(1, 1)]);
    // The message under way goes on, and another comes.
    found.write(vec![says(5, "a pelican and a pelican"), says(6, "Pelicans"), ends(7)]).await;
    assert_eq!(found.places("pelican").await, [place(6, 1), place(5, 2), place(2, 1), place(1, 1)]);
    // An earlier one is another by now.
    found.write(vec![says(2, "a heron")]).await;
    assert_eq!(found.places("pelicans").await, [place(6, 1)]);
    assert_eq!(found.places("pelican").await, [place(6, 1), place(5, 2), place(1, 1)]);
    // The end of it taken back, as an edited message does.
    found.store.remove_messages(SESSION, vec!["msg_0005".into(), "msg_0006".into(), "msg_0007".into()]).await.unwrap();
    assert_eq!(found.places("pelican").await, [place(1, 1)]);
}

#[tokio::test]
async fn a_bots_chat_is_searched_for_what_it_shows() {
    let wake = |n| row(n, "user", json!({ "text": "[Wake-up] look at the pelican", "metadata": { "kuvo": { "person": false, "note": { "line": "Woke up" }, "wake": { "for": "bot", "summary": "Look" } } } }));
    let found = conversation(true, vec![
        yours(1, "Count the pelicans"), runs(2, "shell", json!({ "command": "pelican" }), "pelican"), says(3, "Counting the pelicans."), runs(4, "shell", json!({ "command": "ls" }), ""), says(5, "Three pelicans."), ends(6),
        wake(7), runs(8, "shell", json!({ "command": "pelican" }), "pelican"), says(9, "Nothing new of the pelican."), ends(10),
        wake(11), says(12, "Still looking at the pelican."), says(13, "[for you] A fourth pelican came."), ends(14),
        row(15, "user", json!({ "text": "[Group chat] pelican", "metadata": { "kuvo": { "person": false, "groupTurn": { "groupChat": { "id": "grp_a", "host": "here" }, "name": "Birds" } } } })),
        says(16, "To the group: a pelican."), ends(17),
        yours(18, "Thanks"), says(19, "Any time, pelican friend."),
    ]).await;
    let mut places = Vec::new();
    for place in found.find("pelican").await.places {
        places.push((place.id.to_string(), place.count));
    }
    assert_eq!(places, [place(19, 1), place(13, 1), place(5, 1), place(3, 1), place(1, 1)]);
    assert_eq!(found.find("fourth pelican").await.matches, 1);
    assert_eq!(found.find("nothing new").await.matches, 0);
}

#[tokio::test]
async fn what_a_bot_wrote_along_the_way_is_found_as_its_chat_shows_it() {
    let both = |n, text: &str| row(n, "assistant", json!({ "finish": "tool-calls", "content": [
        { "type": "text", "text": text },
        { "type": "tool", "id": format!("call_{n}"), "name": "shell", "state": { "status": "completed", "input": { "command": "pelican" }, "content": [{ "type": "text", "text": "pelican" }] } }
    ] }));
    let summary = |n, reason: &str| row(n, "compaction", json!({ "reason": reason, "status": "completed", "summary": "A pelican so far." }));
    let wake = row(11, "user", json!({ "text": "[Wake-up] look at the pelican", "metadata": { "kuvo": { "person": false, "note": { "line": "Woke up" }, "wake": { "for": "bot", "summary": "Look" } } } }));
    let mut rows = vec![
        yours(1, "Count the birds"), both(2, "First the pelican."), summary(3, "auto"), both(4, "The **pel**ican again, then another pelican."), says(5, "Two."), ends(6),
        yours(7, "And now?"), both(8, "Off to the pelican."), summary(9, "manual"), ends(10),
        wake, both(12, "To myself: a pelican."), both(13, "[for you] The pelican left."), says(14, "Back to the pelican."), ends(15),
        yours(16, "Go on"), runs(20, "write", json!({ "row": { "type": "idle" } }), "ok"), both(17, "Looking for a pelican."),
    ];
    let found = conversation(true, rows.clone()).await;
    let all = [place(17, 1), place(13, 1), place(8, 1), place(4, 2), place(2, 1)];
    assert_eq!(found.places("pelican").await, all);
    // The turn under way goes on.
    rows = vec![says(18, "A pelican at last."), ends(19)];
    found.write(rows).await;
    assert_eq!(found.places("pelican").await, [&[place(18, 1)][..], &all].concat());
}

#[tokio::test]
async fn new_words_stop_the_search_before_them() {
    let rows = (1..=4000).map(|n| says(n, &format!("{n} of many words to read, one after another"))).collect();
    let found = conversation(false, rows).await;
    let look = |words: &str| {
        let (engine, words) = (found.engine.clone(), Words::new(words).unwrap());
        tokio::spawn(async move { engine.find_in(SESSION, words, Finding { by: Some("a".into()), from: 0 }).await })
    };
    let (first, second) = (look("many"), look("another"));
    let (first, second) = (first.await.unwrap(), second.await.unwrap().unwrap().unwrap());
    assert_eq!(second.matches, 4000);
    // (Done already, or stopped: never another's answer.)
    match first {
        Ok(found) => assert_eq!(found.unwrap().matches, 4000),
        Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::Interrupted),
    }
}

/// More finds at once than the box's shared threads could hold, each with more to put in words than
/// waits at a time: none waits for another's threads.
#[test]
fn many_windows_look_at_once() {
    const WINDOWS: usize = 12;
    let runtime = kuvo_os::threads::runtime().unwrap();
    runtime.block_on(async {
        let rows = (1..=6000).map(|n| yours(n, &format!("Look for the pelican of day {n}"))).collect();
        let found = conversation(false, rows).await;
        let mut looks = tokio::task::JoinSet::new();
        for window in 0..WINDOWS {
            let (engine, words) = (found.engine.clone(), Words::new("pelican").unwrap());
            looks.spawn(async move { engine.find_in(SESSION, words, Finding { by: Some(format!("window {window}")), from: 0 }).await });
        }
        for _ in 0..WINDOWS {
            let done = tokio::time::timeout(std::time::Duration::from_secs(30), looks.join_next()).await.expect("never came: a find's end");
            assert_eq!(done.unwrap().unwrap().unwrap().unwrap().matches, 6000);
        }
    });
}
