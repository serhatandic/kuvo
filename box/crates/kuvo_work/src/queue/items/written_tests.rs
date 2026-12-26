//! What a change of an item writes in `queue.db`, counted by the database itself: each row written,
//! and its bytes. A real queue and its real routes and tools; the items are made up.

use super::{served::served, *};
use crate::queue::{copies::files::{MainMark, Row}, saved::Place};
use kuvo_engine::ActiveTool;
use kuvo_server::{Caller, DispatchRequest, Dispatcher, LineTiming};
use std::collections::BTreeMap;

const BUSY: &str = "wqi_00000000000000000001";
const OTHER: &str = "wqi_00000000000000000002";

fn agent() -> ActiveTool {
    ActiveTool {
        call: None, root: "ses_owner".into(), session: "ses_owner".into(),
        group: None, seat: false, directory: None, name: Some("Owner".into()),
    }
}

/// An item as months of work leave it: `notes` notes, half of them naming another item, `events`
/// lines of history, and as many sessions, files and links as it has tens of notes.
fn item(id: &str, number: usize, notes: usize, events: usize) -> Value {
    let user = json!({"user":true});
    let by = json!({"session":"ses_owner","name":"Owner"});
    let words = "What was found, what was changed because of it and what's left. ";
    let stamp = json!({"at":1_000,"by":user});
    let ranges = |n: usize| if n % 2 == 0 { json!([{"start":4,"end":6,"number":2,"item":OTHER}]) } else { json!([]) };
    let many = |what: &dyn Fn(usize) -> Value| (0..notes / 10).map(what).collect::<Vec<_>>();
    json!({
        "id":id,"number":number,"owner":"usr_you","title":format!("Item {number}"),"body":words.repeat(notes),"status":"todo",
        "order":number,"labels":[],"created":stamp,"updated":stamp,"noteSequence":notes,
        "notes":(0..notes).map(|n| json!({"id":format!("note{n}"),"number":n + 1,"at":2_000 + n,"by":by,
            "text":format!("See {} {}", if n % 2 == 0 { "#2" } else { "it" }, words.repeat(7))})).collect::<Vec<_>>(),
        "events":(0..events).map(|n| json!({"at":2_000 + n,"by":by,"kind":"moved","from":"todo","to":"in-progress"})).collect::<Vec<_>>(),
        "mentionIndex":{"body":[],"notes":(0..notes).map(ranges).collect::<Vec<_>>(),"targets":if notes > 0 { json!([OTHER]) } else { json!([]) }},
        "sessions":many(&|n| json!({"session":format!("ses_worker{n}"),"since":n,"computer":"Studio"})),
        "links":many(&|n| json!({"url":format!("https://example.com/changes/{n}")})),
        "files":many(&|n| json!({"name":format!("shot-{n}.png"),"size":n + 1,"type":"image/png"})),
    })
}

/// The same with an offline client's history of it: whole copies of what it said.
fn with_offline_history(mut item: Value, versions: usize) -> Value {
    let mut fields = json!({"title":item["title"],"body":item["body"],"status":"todo","priority":null,"labels":[],"assignee":null,"due":null,
        "order":{"position":item["order"],"status":"todo"}});
    for note in item["notes"].as_array().unwrap() {
        fields[format!("note:{}", note["id"].as_str().unwrap())] = note["text"].clone();
    }
    let versions: Vec<_> = (0..versions).map(|n| {
        let mut fields = fields.clone();
        if n + 1 < versions { fields["title"] = format!("Earlier title {n}").into(); }
        json!({"revision":format!("revision{n}"),"fields":fields,"deleted":false})
    }).collect();
    item["offlineEdits"] = json!({"versions":versions,"choices":[],"receipts":[],"additions":{}});
    item
}

struct Counted(rusqlite::Connection);

impl Counted {
    /// Has the database itself note each row that's written from now on.
    fn of(home: &Path) -> Self {
        let db = rusqlite::Connection::open(home.join("run/work-queue/queue.db")).unwrap();
        db.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
        db.execute_batch("CREATE TABLE counted (name TEXT NOT NULL, bytes INTEGER NOT NULL)").unwrap();
        let names: Vec<String> = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name != 'counted' AND name NOT LIKE 'sqlite_%'").unwrap()
            .query_map([], |row| row.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
        for name in names {
            let columns: Vec<String> = db.prepare(&format!("SELECT name FROM pragma_table_info('{name}')")).unwrap()
                .query_map([], |row| row.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
            let bytes = columns.iter().map(|column| format!("coalesce(length(CAST(NEW.{column} AS BLOB)), 0)")).collect::<Vec<_>>().join(" + ");
            for (how, bytes) in [("INSERT", bytes.as_str()), ("UPDATE", &bytes), ("DELETE", "0")] {
                db.execute_batch(&format!("CREATE TRIGGER counts_{name}_{how} AFTER {how} ON {name} BEGIN INSERT INTO counted VALUES ('{name}', {bytes}); END")).unwrap();
            }
        }
        Self(db)
    }

    /// The rows written since the last time, and their bytes, by table.
    fn take(&self) -> BTreeMap<String, (usize, usize)> {
        let taken = self.0.prepare("SELECT name, count(*), sum(bytes) FROM counted GROUP BY name").unwrap()
            .query_map([], |row| Ok((row.get(0)?, (row.get::<_, i64>(1)? as usize, row.get::<_, i64>(2)? as usize)))).unwrap()
            .collect::<Result<_, _>>().unwrap();
        self.0.execute("DELETE FROM counted", []).unwrap();
        taken
    }

    /// The bytes of the log beside the database: whole pages, as they go to the disk.
    fn log(&self, home: &Path) -> usize {
        std::fs::metadata(home.join("run/work-queue/queue.db-wal")).map_or(0, |log| log.len() as usize)
    }

    fn empty_log(&self) {
        self.0.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())).unwrap();
    }
}

/// A main with these items, others following it.
async fn queue(home: &Path, items: Vec<Value>) -> (crate::queue::Runtime, Dispatcher, impl Sized + use<>) {
    let store = Store::new(home);
    let rows = items.into_iter().map(|item| Row::new("usr_you", item)).collect();
    store.save_items(Place::Own, rows, Vec::new()).unwrap();
    let (queue, routes, kept) = served(home).await;
    while !crate::queue::copies::files::read_main(&store).is_some_and(|main: MainMark| main.ready) {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    (queue, routes.build(LineTiming::default()), kept)
}

const CHANGES: [&str; 8] = ["note", "reply", "edit note", "delete note", "status", "title", "progress", "working"];

/// What each kind of change writes to an item with so much on it: rows and bytes by table, and pages.
async fn written(item: Value) -> Vec<(&'static str, BTreeMap<String, (usize, usize)>, usize)> {
    let folder = tempfile::tempdir().unwrap();
    let home = folder.path();
    let (queue, _routes, _kept) = queue(home, vec![item, self::item(OTHER, 2, 0, 0)]).await;
    let link = queue.start_link();
    let writer = &link.0;
    let counted = Counted::of(home);
    let mut all = Vec::new();
    for change in CHANGES {
        let args = match change {
            "note" => json!({"item":"#1","note":"Found it: the whole row was written."}),
            "reply" => json!({"item":"#1","note":"So only its own is now.","reply_to":2}),
            "edit note" => json!({"item":"#1","note":"Said better.","edit_note":2}),
            "delete note" => json!({"item":"#1","delete_note":1}),
            "status" => json!({"item":"#1","status":"In review"}),
            "title" => json!({"item":"#1","title":"Another title"}),
            "progress" => json!({"item":"#1","progress":0.5,"progress_note":"Half of it"}),
            "working" => json!({"item":"#1","working":true}),
            _ => unreachable!(),
        };
        counted.empty_log();
        counted.take();
        let answer = writer.run_tool("queue_update", args, agent(), None, &writer.engine, false).await
            .unwrap_or_else(|error| panic!("{change}: {}", error.status()));
        assert_eq!(answer["isError"], false, "{change}: {answer}");
        let log = counted.log(home);
        all.push((change, counted.take(), log));
    }
    all
}

fn bytes(tables: &BTreeMap<String, (usize, usize)>) -> usize {
    tables.values().map(|(_, bytes)| bytes).sum()
}

/// The rule: a change writes what it changes. So it writes the same to an item with 190 notes as to
/// one with 3, whichever change it is, and with an offline client's history of it too.
#[tokio::test]
async fn a_change_writes_the_same_however_much_the_item_has() {
    let mut wrong = Vec::new();
    for (what, few, many) in [
        ("plain", item(BUSY, 1, 3, 3), item(BUSY, 1, 190, 45)),
        ("with offline history", with_offline_history(item(BUSY, 1, 3, 3), 2), with_offline_history(item(BUSY, 1, 190, 45), 2)),
    ] {
        let size = many.to_string().len();
        let (few, many) = (written(few).await, written(many).await);
        for ((change, few, _), (_, many, pages)) in few.iter().zip(&many) {
            eprintln!("{what}, {size} bytes, {change}: {} bytes in {} rows, {pages} in the log {many:?}", bytes(many), many.values().map(|(rows, _)| rows).sum::<usize>());
            // (A longer number, a longer place in a patch.)
            if bytes(many) > bytes(few) + 100 { wrong.push(format!("{what}, {change}: {} bytes, and {} where there's little {many:?}", bytes(many), bytes(few))); }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Items deleted a month ago go for good, and none of their text is written again for it.
#[tokio::test]
async fn an_item_that_goes_for_good_isnt_written_once_more() {
    let folder = tempfile::tempdir().unwrap();
    let home = folder.path();
    let mut old = with_offline_history(item(BUSY, 1, 190, 45), 2);
    let now = kuvo_store::now_ms();
    old["removed"] = json!({"at":now,"by":{"user":true}});
    let (queue, _routes, _kept) = queue(home, vec![old, item(OTHER, 2, 0, 0)]).await;
    let link = queue.start_link();
    let counted = Counted::of(home);
    assert!(link.0.expire_deleted(now + 31 * 24 * 60 * 60 * 1_000).is_ok());
    let written = counted.take();
    assert!(written.contains_key("step"), "{written:?}");
    assert!(bytes(&written) < 2_000, "{written:?}");
}

/// A new note is one row, a change of status one line of history, and the notes and history that were
/// there aren't written again.
#[tokio::test]
async fn a_note_is_a_row_and_a_change_is_a_line_of_history() {
    let all = written(item(BUSY, 1, 190, 45)).await;
    let rows = |change: &str, table: &str| all.iter().find(|(name, ..)| *name == change).unwrap().1.get(table).map_or(0, |(rows, _)| *rows);
    for (change, notes, events) in [("note", 1, 0), ("reply", 1, 0), ("edit note", 1, 1), ("delete note", 1, 1), ("status", 0, 1), ("title", 0, 1)] {
        assert_eq!((rows(change, "note"), rows(change, "event"), rows(change, "item")), (notes, events, 1), "{change}");
    }
}

/// The list, the board and an item's page are answered from what the box holds: nothing is read from
/// the database for them. (Its rows are taken out under it here.)
#[tokio::test]
async fn opening_the_list_and_a_page_reads_nothing_from_the_database() {
    let folder = tempfile::tempdir().unwrap();
    let home = folder.path();
    let (_queue, routes, _kept) = queue(home, vec![item(BUSY, 1, 30, 20), item(OTHER, 2, 0, 0)]).await;
    let ask = async |path: &str| {
        let caller = Caller::Local(kuvo_server::Transport::Http { origin: kuvo_server::LocalOrigin::App, internal: false });
        let request = DispatchRequest { method: http::Method::GET, path: path.into(), headers: Default::default(), body: Default::default(), caller };
        let reply = routes.dispatch(request, Default::default()).await;
        assert_eq!(reply.status, StatusCode::OK, "{path}");
        serde_json::from_slice::<Value>(&http_body_util::BodyExt::collect(reply.body).await.unwrap().to_bytes()).unwrap()
    };
    let paths = ["kuvo/work-queue?owner=all&counts=1", "kuvo/work-queue?owner=all&statuses=todo", "kuvo/work-queue/items/%231"];
    let mut before = Vec::new();
    for path in paths { before.push(ask(path).await); }
    let db = rusqlite::Connection::open(home.join("run/work-queue/queue.db")).unwrap();
    let tables: Vec<String> = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name != 'state'").unwrap()
        .query_map([], |row| row.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    for table in tables { db.execute_batch(&format!("DELETE FROM {table}")).unwrap(); }
    for (path, before) in paths.iter().zip(before) { assert_eq!(ask(path).await, before, "{path}"); }
    let list = ask(paths[0]).await;
    let row = list["items"].as_array().unwrap().iter().find(|row| row["id"] == BUSY).unwrap().clone();
    assert_eq!(row["noteCount"], 30);
    assert!(row.get("notes").is_none() && row.get("events").is_none(), "the list says neither notes nor history");
}
