//! A find whose reads go wrong ends, and lets go of the threads that read for it. The rows are a
//! stand-in's, read on threads as the box's store does; the engine is the real one.

use std::{io, sync::{Arc, atomic::{AtomicUsize, Ordering}}, time::Duration};

use kuvo_words::find::Words;
use serde_json::{Map, Value, json};

use super::{Finding, Found};
use crate::{AgentCall, AgentSessionRead, AgentSessionRow, AgentSessionSource, Engine, MessageScan, Scanned};

const CHAT: &str = "ses_long";
/// More than wait to be put in words at a time.
const ROWS: i64 = 2_000;
const THREADS: i64 = 4;

/// A conversation whose every message may say its turn reached a limit: what's after it says so.
struct Rows {
    /// How what's after a message is read: not at all (an error), or never answered.
    fails: bool,
    asked: AtomicUsize,
    reading: Arc<AtomicUsize>,
}

struct Reading(Arc<AtomicUsize>);

impl Drop for Reading {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn header() -> Map<String, Value> {
    json!({ "id": CHAT, "time": { "updated": 1 } }).as_object().cloned().unwrap()
}

impl AgentSessionSource for Rows {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async { Ok(vec![AgentSessionRow { header: header(), running: false }]) })
    }
    fn session<'a>(&'a self, _id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async { Ok(Some(header())) })
    }
    fn after<'a>(&'a self, _id: &'a str, _message: &'a str, _limit: u32) -> AgentCall<'a, Vec<Value>> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            if !self.fails {
                std::future::pending::<()>().await;
            }
            Err(io::Error::other("The disk is gone."))
        })
    }
    fn scan_messages<'a>(&'a self, _id: &'a str, _scanned: Scanned, scan: Arc<dyn MessageScan>) -> AgentCall<'a, Option<()>> {
        Box::pin(async move {
            let mut threads = tokio::task::JoinSet::new();
            for thread in 0..THREADS {
                self.reading.fetch_add(1, Ordering::SeqCst);
                let (scan, reading) = (scan.clone(), Reading(self.reading.clone()));
                threads.spawn_blocking(move || {
                    let _reading = reading;
                    for position in (thread..ROWS).step_by(THREADS as usize).take_while(|_| !scan.stopped()) {
                        let row = json!({ "type": "assistant", "id": format!("msg_{position}"), "content": [{ "type": "text", "text": "You've hit your rate limit" }] });
                        if scan.wants(position, row.to_string().as_bytes()) {
                            scan.take(position, row);
                        }
                    }
                });
            }
            while threads.join_next().await.is_some() {}
            Ok(Some(()))
        })
    }
}

fn conversation(fails: bool) -> (tempfile::TempDir, Engine, Arc<Rows>) {
    let home = tempfile::tempdir().unwrap();
    let source = Arc::new(Rows { fails, asked: AtomicUsize::new(0), reading: Arc::default() });
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(source.clone());
    (home, engine, source)
}

async fn find(engine: Engine, words: &str) -> io::Result<Option<Found>> {
    engine.find_in(CHAT, Words::new(words).unwrap(), Finding { by: Some("a window".into()), from: 0 }).await
}

async fn soon<T>(what: &str, done: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), done).await.unwrap_or_else(|_| panic!("never came: {what}"))
}

async fn until(what: &str, is: impl Fn() -> bool) {
    soon(what, async { while !is() { tokio::time::sleep(Duration::from_millis(5)).await } }).await;
}

#[tokio::test]
async fn one_whose_rows_cant_be_put_in_words_says_so() {
    let (_home, engine, source) = conversation(true);
    let error = soon("the find's end", find(engine, "limit")).await.unwrap_err();
    assert_eq!(error.to_string(), "The disk is gone.");
    until("its threads' end", || source.reading.load(Ordering::SeqCst) == 0).await;
}

#[tokio::test]
async fn one_that_waits_for_a_read_ends_with_new_words_or_its_window() {
    let (_home, engine, source) = conversation(false);
    let first = tokio::spawn(find(engine.clone(), "limit"));
    until("its reads", || source.asked.load(Ordering::SeqCst) > 0).await;
    let second = tokio::spawn(find(engine, "rate"));
    let error = soon("the first one's end", first).await.unwrap().unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    let asked = source.asked.load(Ordering::SeqCst);
    until("the second one's reads", || source.asked.load(Ordering::SeqCst) > asked || source.reading.load(Ordering::SeqCst) == THREADS as usize).await;
    second.abort();
    until("their threads' end", || source.reading.load(Ordering::SeqCst) == 0).await;
}
