//! A conversation's groups of tool steps, read a page at a time and as its steps are heard: every
//! page, and every step heard before one, says the same group, counted whole. The conversation's
//! rows are a stand-in's, read as the box's store gives them; the engine is the real one.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};

use serde_json::{Value, json};

use crate::{AgentCall, AgentSessionRead, AgentSessionSource, Engine};

/// Conversations' rows, oldest first, and how many were read.
#[derive(Default)]
struct Rows {
    sessions: Mutex<std::collections::HashMap<String, Vec<Value>>>,
    read: AtomicUsize,
    rewrites: AtomicU64,
    /// A change saved just after the next look back was read.
    meanwhile: Mutex<Option<Vec<Value>>>,
}

impl Rows {
    fn give(&self, rows: Vec<Value>) -> Vec<Value> {
        self.read.fetch_add(rows.len(), Ordering::SeqCst);
        rows
    }

    fn of(&self, session: &str) -> Vec<Value> {
        self.sessions.lock().unwrap().get(session).cloned().unwrap_or_default()
    }

    /// Its turn going on: a row added, or a step under way ended.
    fn set(&self, session: &str, rows: Vec<Value>) {
        self.sessions.lock().unwrap().insert(session.to_owned(), rows);
    }

    /// Rows saved earlier changed, as the store counts it (`rewrites`). No one is told.
    fn rewrite(&self, session: &str, rows: Vec<Value>) {
        self.set(session, rows);
        self.rewrites.fetch_add(1, Ordering::SeqCst);
    }

    fn read(&self) -> usize {
        self.read.swap(0, Ordering::SeqCst)
    }
}

fn at(rows: &[Value], id: &str) -> usize {
    rows.iter().position(|row| row["id"] == id).expect("a row of the conversation")
}

impl AgentSessionSource for Rows {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn message<'a>(&'a self, id: &'a str, message: &'a str) -> AgentCall<'a, Option<Value>> {
        Box::pin(async move {
            self.read.fetch_add(1, Ordering::SeqCst);
            Ok(self.sessions.lock().unwrap()[id].iter().find(|row| row["id"] == message).cloned())
        })
    }
    fn before<'a>(&'a self, id: &'a str, message: &'a str, limit: u32) -> AgentCall<'a, Option<Vec<Value>>> {
        Box::pin(async move {
            let rows = self.of(id);
            let at = at(&rows, message);
            let read = self.give(rows[..at].iter().rev().take(limit as usize).cloned().collect());
            if let Some(changed) = self.meanwhile.lock().unwrap().take() {
                self.rewrite(id, changed);
            }
            Ok(Some(read))
        })
    }
    fn after<'a>(&'a self, id: &'a str, message: &'a str, limit: u32) -> AgentCall<'a, Vec<Value>> {
        Box::pin(async move {
            let rows = self.of(id);
            let at = at(&rows, message);
            Ok(self.give(rows[at + 1..].iter().take(limit as usize).cloned().collect()))
        })
    }
    fn rewrites(&self, _id: &str) -> Option<u64> {
        Some(self.rewrites.load(Ordering::SeqCst))
    }
}

const SESSION: &str = "ses_run";

fn conversation(rows: Vec<Value>) -> (tempfile::TempDir, Engine, Arc<Rows>) {
    let home = tempfile::tempdir().unwrap();
    let source = Arc::new(Rows::default());
    source.set(SESSION, rows);
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(source.clone());
    (home, engine, source)
}

fn user(n: usize) -> Value {
    json!({ "type": "user", "id": format!("u{n:04}"), "time": { "created": n }, "text": "Go on" })
}
fn row(n: usize, content: Vec<Value>) -> Value {
    json!({ "type": "assistant", "id": format!("a{n:04}"), "time": { "created": n }, "content": content })
}
fn shell(status: &str) -> Value {
    json!({ "type": "tool", "id": "t", "name": "shell", "state": { "status": status, "input": { "command": "make" } } })
}
fn text(words: &str) -> Value {
    json!({ "type": "text", "text": words })
}
/// Your message, then a run of commands with no words between them, one a row.
fn run(commands: usize) -> Vec<Value> {
    std::iter::once(user(0)).chain((1..=commands).map(|n| row(n, vec![shell("completed")]))).collect()
}

/// A page as its route serves it, newest first: its rows `from..to` (oldest first).
async fn page(engine: &Engine, source: &Rows, session: &str, rows: std::ops::Range<usize>) -> Vec<Value> {
    let page = source.of(session)[rows].iter().rev().cloned().collect();
    engine.shown_page(session, page).await
}

fn groups(row: &Value) -> Vec<Value> {
    row["metadata"]["kuvo"]["stepGroups"].as_array().cloned().unwrap_or_default()
}
/// Each group's key and line on the page, as its rows say it, one for all the rows that agree.
fn said(page: &[Value]) -> Vec<(String, Value, bool)> {
    let mut said: Vec<_> = page
        .iter()
        .flat_map(groups)
        .map(|group| (group["key"].as_str().unwrap().to_owned(), group["line"].clone(), group["partial"] == true))
        .collect();
    said.dedup();
    said
}

// Twelve commands in a row, read four rows at a time: each page says the one group, from its first
// command, with all twelve, and each step is in it once.
#[tokio::test]
async fn a_group_cut_by_pages_is_the_same_whole_group_on_each() {
    let (_home, engine, source) = conversation(run(12));
    let whole = vec![("a0001".to_owned(), json!("Ran 12 commands"), false)];
    let mut steps = Vec::new();
    for rows in [9..13, 5..9, 1..5] {
        let page = page(&engine, &source, SESSION, rows).await;
        assert_eq!(said(&page), whole);
        steps.extend(page.iter().flat_map(|row| groups(row).into_iter().map(|group| (row["id"].clone(), group["parts"].clone()))));
    }
    let every: Vec<_> = (1..=12).rev().map(|n| (json!(format!("a{n:04}")), json!([0]))).collect();
    assert_eq!(steps, every);
}

// By the time the event is worded the agent has finished this tool and many more.
// Call IDs repeat across rows. Neither the later commands nor the result belong in the start.
#[tokio::test]
async fn a_fast_writer_leaves_the_label_on_the_step_that_ran() {
    let mut rows = run(120);
    let tool = &mut rows[2]["content"][0];
    tool["time"] = json!({"created":2, "completed":3});
    tool["state"]["input"]["command"] = json!("make test");
    tool["state"]["content"] = json!([{"type":"text", "text":"passed"}]);
    let result = tool["state"].clone();
    let running = json!({"status":"running", "input":result["input"]});
    let (_home, engine, source) = conversation(rows);
    let (groups, start) = engine.live_step(SESSION, "a0002", Some(("t", &running))).await;
    let start = start.expect("the call on the second row");
    assert_eq!(start["state"], running);
    assert_eq!(start["time"], json!({"created":2}));
    assert_eq!(groups.unwrap()[0]["line"], "Ran 2 commands");
    let (_, done) = engine.live_step(SESSION, "a0002", Some(("t", &result))).await;
    assert!(source.read() <= 8, "read through later commands for a label");
    let shown = page(&engine, &source, SESSION, 2..3).await;
    assert_eq!(done.unwrap(), shown[0]["content"][0]);
}

// A step heard before its page is read is in the group the page then says, and while the run goes
// on neither goes back over the whole of it again.
#[tokio::test]
async fn a_step_heard_live_is_in_the_group_its_page_then_says_without_reading_the_run_again() {
    let (_home, engine, source) = conversation(run(300));
    page(&engine, &source, SESSION, 201..301).await;
    engine.live_step_groups(SESSION, "a0300").await.unwrap();
    for n in 301..=305 {
        let mut rows = source.of(SESSION);
        rows.push(row(n, vec![shell("running")]));
        source.set(SESSION, rows.clone());
        source.read();
        let id = format!("a{n:04}");
        let heard = engine.live_step_groups(SESSION, &id).await.unwrap();
        assert_eq!(heard, json!([{ "key": "a0001", "parts": [0], "line": format!("Ran {n} commands"), "done": format!("Ran {} commands", n - 1) }]));
        let read = page(&engine, &source, SESSION, n - 99..n + 1).await;
        assert_eq!(json!(groups(&read[0])), heard);
        assert!(source.read() <= 40, "the run was read again for one step");
        rows[n] = row(n, vec![shell("completed")]);
        source.set(SESSION, rows);
    }
}

// What ends a group ends it across pages too: words, a message sent, a turn's end that shows
// nothing. And a group never goes on from another conversation's.
#[tokio::test]
async fn a_group_stops_at_words_a_message_sent_a_turns_end_and_its_own_conversation() {
    let sent = json!({ "type": "tool", "id": "s", "name": "kuvo_send_message", "state": { "status": "completed", "input": { "to": "Mira", "text": "Hi" } } });
    let ends = [
        row(4, vec![text("Found it.")]),
        row(4, vec![sent]),
        json!({ "type": "idle", "id": "a0004", "time": { "created": 4 }, "outcome": "succeeded" }),
    ];
    for end in ends {
        let mut rows = run(8);
        rows[4] = end;
        let (_home, engine, source) = conversation(rows);
        let newest = page(&engine, &source, SESSION, 7..9).await;
        assert_eq!(said(&newest), [("a0005".to_owned(), json!("Ran 4 commands"), false)]);
        let older = page(&engine, &source, SESSION, 1..3).await;
        assert_eq!(said(&older), [("a0001".to_owned(), json!("Ran 3 commands"), false)]);
        // (The same rows' ids in another conversation, with words just before the page.)
        let mut other = run(8);
        other[6] = row(6, vec![text("Here.")]);
        source.set("ses_other", other);
        let newest = page(&engine, &source, "ses_other", 7..9).await;
        assert_eq!(said(&newest), [("a0007".to_owned(), json!("Ran 2 commands"), false)]);
    }
}

// A command left running before the page is counted done once it ends, and failures in a row are
// one run from the first, whichever page it's on.
#[tokio::test]
async fn what_changes_before_the_page_is_counted_as_it_is_now() {
    let mut rows = run(8);
    rows[2] = row(2, vec![shell("running")]);
    rows.splice(4..8, (4..8).map(|n| row(n, vec![shell("error")])));
    let (_home, engine, source) = conversation(rows.clone());
    let first = page(&engine, &source, SESSION, 6..9).await;
    assert_eq!(groups(&first[0])[0]["done"], "Ran 7 commands");
    assert_eq!(groups(&first[1])[0]["failed"], json!([{ "key": "a0004", "line": "Ran 4 commands", "parts": [0] }]));
    rows[2] = row(2, vec![shell("completed")]);
    source.set(SESSION, rows.clone());
    let second = page(&engine, &source, SESSION, 6..9).await;
    assert_eq!(groups(&second[0])[0]["done"], "Ran 8 commands");
    // A step written anew, with no one following the conversation: counted from what's there now.
    rows[5] = row(5, vec![text("This time I looked first.")]);
    source.rewrite(SESSION, rows);
    let third = page(&engine, &source, SESSION, 6..9).await;
    assert_eq!(said(&third), [("a0006".to_owned(), json!("Ran 3 commands"), false)]);
}

// A change saved while the steps before a page are being read: what was read of them before it is
// never what the next page is told by.
#[tokio::test]
async fn what_was_read_before_a_change_is_not_kept_after_it() {
    let (_home, engine, source) = conversation(run(20));
    let mut changed = source.of(SESSION);
    changed[10] = row(10, vec![text("Here.")]);
    *source.meanwhile.lock().unwrap() = Some(changed);
    page(&engine, &source, SESSION, 17..21).await;
    assert_eq!(source.rewrites.load(Ordering::SeqCst), 1);
    let next = page(&engine, &source, SESSION, 17..21).await;
    assert_eq!(said(&next), [("a0011".to_owned(), json!("Ran 10 commands"), false)]);
}

// A run longer than is ever followed past a page says so, rather than a count that isn't the whole.
#[tokio::test]
async fn a_group_too_long_to_follow_says_it_may_hold_more() {
    let (_home, engine, source) = conversation(run(super::MOST + 200));
    let last = source.of(SESSION).len();
    let newest = page(&engine, &source, SESSION, last - 4..last).await;
    assert_eq!(said(&newest).iter().map(|(_, _, partial)| *partial).collect::<Vec<_>>(), [true]);
    assert!(source.read() <= super::MOST + super::MORE as usize + super::FIRST as usize);
}
