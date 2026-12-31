//! What an open list costs for each change of the queue.

use super::*;
use crate::queue::{
    copies::{files as copies, waiting},
    items::served::{main_away, served},
    saved::Place,
    store::QueueLock,
    view::made,
};
use http_body_util::BodyExt;
use kuvo_server::{DispatchRequest, Dispatcher, LineTiming, Reply};
use tokio_util::sync::CancellationToken;

const ITEMS: usize = 300;
/// How far down the client lists each status.
const ROWS: usize = 20;

fn id(n: usize) -> String {
    format!("wqi_{n:020}")
}

fn item(n: usize) -> Value {
    let stamp = json!({"at": 1_000 + n, "by": {"user": true}});
    json!({"id": id(n), "number": n + 1, "order": n, "title": format!("Item {n}"), "created": stamp, "updated": stamp,
        "status": if n % 5 == 0 { "todo" } else { "done" }})
}

fn seed(store: &Store, rows: Vec<Value>) {
    let rows = rows.into_iter().map(|item| copies::Row::new("usr_you", item)).collect();
    store.save_items(Place::Own, rows, Vec::new()).unwrap();
}

pub(super) async fn ask(routes: &Dispatcher, method: http::Method, path: &str, body: Value) -> Reply {
    let caller = Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false });
    let body = if body.is_null() { Default::default() } else { body.to_string().into() };
    let request = DispatchRequest { method, path: path.into(), headers: Default::default(), body, caller };
    let reply = routes.dispatch(request, CancellationToken::new()).await;
    assert_eq!(reply.status, StatusCode::OK, "{path}");
    reply
}

/// The app's Work Queue, open.
struct List {
    reply: Reply,
    read: Vec<u8>,
}

impl List {
    async fn open(routes: &Dispatcher) -> Self {
        let path = format!("kuvo/work-queue/events?owner=all&counts=1&rows={ROWS}");
        Self { reply: ask(routes, http::Method::GET, &path, Value::Null).await, read: Vec::new() }
    }

    async fn next(&mut self) -> Value {
        loop {
            if let Some(end) = self.read.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = self.read.drain(..=end).collect();
                if line.len() > 1 {
                    return serde_json::from_slice(&line).unwrap();
                }
                continue;
            }
            let frame = tokio::time::timeout(Duration::from_secs(20), self.reply.body.frame()).await
                .expect("the list was never told").expect("the line ended").unwrap();
            self.read.extend_from_slice(&frame.into_data().unwrap());
        }
    }

    /// Until it shows this item with this; then what it was built from is counted, once
    /// anything else the change could still wake it for has had its time.
    async fn shows(&mut self, store: &Store, n: usize, words: &str) -> (usize, usize) {
        while !self.next().await["items"].as_array().unwrap().iter()
            .any(|row| row["id"] == id(n) && (row["title"] == words || row["lastNote"]["text"] == words)) {}
        self.settled(store).await
    }

    /// What was built so far, once whatever a change can still wake the list for has had its time:
    /// a notice of a file comes a moment after it. (Read on meanwhile, as the app does: a line goes
    /// on only while it's read.)
    async fn settled(&mut self, store: &Store) -> (usize, usize) {
        let until = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::timeout_at(until, self.next()).await.is_ok() {}
        made(store, 0, 0)
    }
}

/// An open list is built once for a change, and only the rows
/// it sends are made: on the main, and on a computer that gets the main's changes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_open_list_is_built_once_for_a_change_and_only_what_it_sends() {
    for member in [false, true] {
        let folder = tempfile::tempdir().unwrap();
        let store = Store::new(folder.path());
        let rows: Vec<Value> = (0..ITEMS).map(item).collect();
        if !member {
            seed(&store, rows.clone());
        }
        let (_queue, routes, _kept) = served(folder.path()).await;
        let routes = routes.build(LineTiming::default());
        let mark = |seq| copies::Mark { setup: "set_test".into(), main: "main".into(), term: 1, seq, check: String::new() };
        let copied = |rows: Vec<Value>| rows.into_iter().map(|item| copies::Row::new("usr_you", item)).collect();
        if member {
            // (This computer is the main of its own setup, which puts a copy away as it takes over:
            // the copy comes after that.)
            tokio::time::timeout(Duration::from_secs(20), async {
                while !copies::read_main(&store).is_some_and(|main| main.ready) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }).await.expect("it never became the main");
            let _lock = QueueLock::take(&store.root).unwrap();
            copies::replace_marked(&store, mark(1), copied(rows)).unwrap();
        }
        let mut list = List::open(&routes).await;
        let first = list.next().await;
        assert_eq!(first["counts"]["statuses"], json!({"backlog":0,"canceled":0,"done":ITEMS * 4 / 5,"in-progress":0,
            "in-review":0,"needs-you":0,"todo":ITEMS / 5,"waiting":0}));
        assert_eq!(first["items"].as_array().unwrap().len(), 2 * ROWS);
        // A second reading of what was just sent must be silent. A change
        // outside the visible rows can still affect the counts on this list.
        let (_, sent) = changed_line(first.clone(), None).unwrap().unwrap();
        assert!(changed_line(first.clone(), Some(sent)).unwrap().is_none());
        let mut recounted = first;
        recounted["counts"]["statuses"]["done"] = json!(ITEMS);
        assert!(changed_line(recounted, Some(sent)).unwrap().is_some());
        let before = list.settled(&store).await;

        // Five items in one change.
        let after = if member {
            {
                let _lock = QueueLock::take(&store.root).unwrap();
                let changed = (0..5).map(|n| { let mut row = item(n * 5); row["title"] = format!("Changed {n}").into(); row }).collect();
                copies::apply_marked(&store, mark(2), copied(changed), &[]).unwrap();
            }
            list.shows(&store, 0, "Changed 0").await
        } else {
            ask(&routes, http::Method::PATCH, &format!("kuvo/work-queue/items/{}", id(0)), json!({"title":"Changed 0"})).await;
            list.shows(&store, 0, "Changed 0").await
        };
        assert_eq!(after.0 - before.0, 1, "lists built for one change (member: {member})");
        assert_eq!(after.1 - before.1, 2 * ROWS, "rows made for one change (member: {member})");

        // A write that shows in no list, as of a receipt, builds none.
        store.put_state(kuvo_store::work_queue::state::HANDED, &json!({"seen":true})).unwrap();
        assert_eq!(list.settled(&store).await, after, "lists built for nothing (member: {member})");
    }
}

/// What's told of more than once builds one list too: GitHub's answer (as it's kept, and as the read
/// ends), and a note that waits for the main.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_waiting_note_and_a_github_answer_each_build_an_open_list_once() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::new(folder.path());
    let mut rows: Vec<Value> = (0..ITEMS).map(item).collect();
    rows[0]["source"] = json!({"kind": "github", "ref": "gh:kuvo-test/app#7"});
    seed(&store, rows);
    let issue = |title: &str| json!({"kind": "github", "id": "I_7", "number": 7, "title": title, "state": "open",
        "url": "https://github.com/kuvo-test/app/issues/7"});
    let (queue, routes, _kept) = served(folder.path()).await;
    main_away(&queue);
    let github = queue.reads().github.clone();
    // (Read a moment ago: opening the list asks GitHub nothing.)
    github.answered("github.com/kuvo-test/app#7", issue("As first read"));
    let routes = routes.build(LineTiming::default());
    let mut list = List::open(&routes).await;
    let before = list.shows(&store, 0, "As first read").await;

    github.answered("github.com/kuvo-test/app#7", issue("As read again"));
    let read = list.shows(&store, 0, "As read again").await;
    assert_eq!(read.0 - before.0, 1, "lists built for GitHub's answer");

    let now = kuvo_store::now_ms();
    waiting::stage(&store, &waiting::Waiting {
        id: waiting::new_id(now).unwrap(), at: now, act: json!({}), session: None, main: "Studio".into(),
        shown: waiting::Shown { item: id(5), note: Some("Said offline".into()), by: json!({"user": true}), ..Default::default() },
    }).unwrap();
    let noted = list.shows(&store, 5, "Said offline").await;
    assert_eq!(noted.0 - read.0, 1, "lists built for a note that waits");

    // While it waits, a write that shows in no list still builds none.
    store.put_state(kuvo_store::work_queue::state::HANDED, &json!({"seen":true})).unwrap();
    assert_eq!(list.settled(&store).await, noted, "lists built for nothing while a note waits");
}

/// Word of a bot, a conversation or the setup builds an open list only where the list shows what
/// changed: they're told of often (a watch says so once as it starts, whenever that is), and a
/// list can be hundreds of items.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn word_of_a_bot_builds_an_open_list_only_for_what_it_shows() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::new(folder.path());
    let mut rows: Vec<Value> = (0..ITEMS).map(item).collect();
    rows[0]["assignee"] = json!({"kind": "bot", "id": "bot_a"});
    seed(&store, rows);
    let bot = folder.path().join("bots/bot_a");
    std::fs::create_dir_all(&bot).unwrap();
    std::fs::write(bot.join("session"), "ses_a").unwrap();
    let named = |name: &str, job: &str| kuvo_store::files::write_atomic(&bot.join("bot.json"),
        json!({"kuvo": 1, "id": "bot_a", "name": name, "job": job, "created": "2026-01-01"}).to_string().as_bytes()).unwrap();
    named("Ada", "Reviews");
    let (_queue, routes, _kept) = served(folder.path()).await;
    let routes = routes.build(LineTiming::default());
    let mut list = List::open(&routes).await;
    let opened = list.settled(&store).await;
    assert_eq!(opened.0, 1, "lists built to open one");

    named("Ada", "Reviews releases");
    assert_eq!(list.settled(&store).await, opened, "lists built for a bot's job, which none shows");

    named("Grace", "Reviews releases");
    while !list.next().await["items"].as_array().unwrap().iter().any(|row| row["assignee"]["name"] == "Grace") {}
    assert_eq!(list.settled(&store).await.0 - opened.0, 1, "lists built for a bot's new name");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_short_bot_page_counts_instead_of_building_every_item() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::new(folder.path());
    let bot = folder.path().join("bots/bot_a");
    std::fs::create_dir_all(&bot).unwrap();
    std::fs::write(bot.join("session"), "ses_a").unwrap();
    std::fs::write(bot.join("bot.json"), json!({"kuvo":1,"id":"bot_a","name":"Ada","created":"2026-01-01"}).to_string()).unwrap();
    seed(&store, (0..3000).map(|n| {
        let mut row = item(n);
        row["assignee"] = json!({"kind": "bot", "id": "bot_a"});
        row
    }).collect());
    let (_queue, routes, _kept) = served(folder.path()).await;
    let routes = routes.build(LineTiming::default());
    for short in [false, true] {
        let path = crate::queue::bot_page_path("bot_a", short);
        let before = made(&store, 0, 0).1;
        let start = std::time::Instant::now();
        let mut size = 0;
        for _ in 0..3 {
            let reply = ask(&routes, http::Method::GET, &path, Value::Null).await;
            let bytes = reply.body.collect().await.unwrap().to_bytes();
            size = bytes.len();
            let view: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(view["counts"]["open_matching"], 600);
        }
        let built = made(&store, 0, 0).1 - before;
        eprintln!("bot bytes {size}, {:?} per read, {built} rows in three reads, short={short}", start.elapsed() / 3);
        if short {
            assert_eq!(built, 0);
            assert!(size < 12_000);
        } else {
            assert_eq!(built, 9_000);
        }
    }
}
