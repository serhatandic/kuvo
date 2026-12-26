use super::super::{COPY, Database, OWN, STEPS};
use super::*;
use rusqlite::Connection;

const ID: &str = "wqi_a";

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % sides
    }

    fn odd(&mut self) -> Value {
        [json!(null), json!({}), json!([]), json!(1), json!(true), json!(""), json!([[]]), json!([1]), json!({"a":[]}), json!({"body":[],"notes":[],"targets":[]})]
            [self.roll(10) as usize].clone()
    }

    fn words(&mut self) -> String {
        (0..self.roll(4)).map(|_| ["Sow ", "é", "#2 ", "\n"][self.roll(4) as usize]).collect()
    }

    fn ranges(&mut self) -> Value {
        (0..self.roll(3)).map(|at| if self.roll(3) == 0 { json!({"start":at,"end":at + 2,"number":2}) } else { json!({"start":at,"end":at + 2,"number":2,"item":format!("wqi_{}", self.roll(3))}) }).collect()
    }

    fn list(&mut self, was: Option<&Value>, mut entry: impl FnMut(&mut Self) -> Value) -> Value {
        let mut all = was.and_then(Value::as_array).cloned().unwrap_or_default();
        for _ in 0..self.roll(4) {
            let at = self.roll(all.len() as u64 + 1) as usize;
            match self.roll(8) {
                0 if at < all.len() => drop(all.remove(at)),
                1 if at < all.len() => all[at] = entry(self),
                2 => all.insert(at, entry(self)),
                3 if !all.is_empty() => drop(all.remove(0)),
                4 => all.reverse(),
                5 => all.clear(),
                _ => all.push(entry(self)),
            }
        }
        all.into()
    }

    fn map(&mut self, was: Option<&Value>) -> Value {
        let mut all = was.and_then(Value::as_object).cloned().unwrap_or_default();
        for _ in 0..self.roll(3) {
            let key = format!("k{}", self.roll(4));
            if self.roll(3) == 0 { all.shift_remove(&key); } else { all.insert(key, json!([self.roll(9), self.words()])); }
        }
        all.into()
    }

    fn mentions(&mut self, notes: &Value) -> Value {
        let body = self.ranges();
        let notes: Vec<_> = notes.as_array().into_iter().flatten().map(|_| self.ranges()).collect();
        let targets = targets(std::iter::once(&body).chain(&notes));
        json!({"body":body,"notes":notes,"targets":targets})
    }

    fn versions(&mut self, was: Option<&Value>) -> Value {
        let mut all = was.and_then(Value::as_array).cloned().unwrap_or_default();
        for _ in 0..self.roll(3) {
            let mut fields = all.last().map_or(json!({}), |last| last["fields"].clone());
            for _ in 0..self.roll(3) {
                let field = ["title", "body", "note:a", "note:b"][self.roll(4) as usize];
                match self.roll(4) {
                    0 => _ = fields.as_object_mut().unwrap().shift_remove(field),
                    1 => fields[field] = Value::Null,
                    _ => fields[field] = self.words().into(),
                }
            }
            all.push(json!({"revision":format!("r{}", self.roll(1_000)),"fields":fields,"deleted":self.roll(5) == 0}));
        }
        while all.len() > 4 || (all.len() > 1 && self.roll(6) == 0) { all.remove(0); }
        if self.roll(12) == 0 && all.len() > 2 { all.remove(1); }
        all.into()
    }

    /// The item with some of it changed: mostly as Kuvo changes one, sometimes into what no one writes.
    fn changed(&mut self, was: &Value) -> Value {
        let mut now = was.clone();
        for _ in 0..=self.roll(3) {
            let field = ["title", "body", "notes", "events", "files", "links", "sessions", "handed", "relations", "revisions", "mentionIndex", "offlineEdits", "zebra"]
                [self.roll(13) as usize];
            let value = match (self.roll(12), field) {
                (0, _) => { now.as_object_mut().unwrap().shift_remove(field); continue }
                (1, _) => self.odd(),
                (_, "title" | "body" | "zebra") => self.words().into(),
                (_, "revisions") => self.map(now.get(field)),
                (_, "mentionIndex") => self.mentions(&now["notes"]),
                (_, "offlineEdits") => {
                    let was = &now["offlineEdits"];
                    json!({"versions":self.versions(was.get("versions")),"choices":self.list(was.get("choices"), |dice| dice.words().into()),
                        "receipts":self.list(was.get("receipts"), |dice| json!({"digest":dice.words()})),"additions":self.map(was.get("additions"))})
                }
                _ => self.list(now.get(field), |dice| json!({"at":dice.roll(5),"text":dice.words()})),
            };
            now[field] = value;
        }
        now
    }
}

fn fields(item: &Value) -> &Fields {
    item.as_object().unwrap()
}

fn kept(tables: &Tables<'_>, place: &str) -> Vec<Value> {
    tables.items(place).unwrap().into_iter().map(|item| item.json).collect()
}

fn written(tables: &Tables<'_>, item: &Value) -> u64 {
    let before = tables.0.total_changes();
    tables.put_item(OWN, "usr_you", fields(item)).unwrap();
    tables.0.total_changes() - before
}

/// Whatever is changed in an item, and also where a computer sends one that no version writes, it's
/// read as it was saved: another computer compares its digest. And what's there already isn't written.
#[test]
fn any_item_is_read_as_it_was_saved() {
    let home = tempfile::tempdir().unwrap();
    let database = Database::of(home.path());
    let mut dice = Dice(7);
    let still = json!({"id":"wqi_still","title":"Still","notes":[{"at":1}],"body":"Words"});
    database.write(|tables| {
        tables.put_item(OWN, "usr_you", fields(&still))?;
        tables.put_item(COPY, "usr_you", fields(&json!({"id":ID,"title":"The main's","notes":[{"at":2}]})))?;
        for _ in 0..60 {
            let mut item = json!({"id":ID,"title":"Sow"});
            for _ in 0..60 {
                item = dice.changed(&item);
                written(tables, &item);
                assert_eq!(kept(tables, OWN), [item.clone(), still.clone()]);
                assert_eq!(written(tables, &item), 0, "{item}");
            }
            tables.remove_item(OWN, ID)?;
            for table in OF_AN_ITEM {
                let left: i64 = tables.0.query_row(&format!("SELECT count(*) FROM {table} WHERE place = 'own' AND item = ?1"), [ID], |row| row.get(0))?;
                assert_eq!(left, 0, "{table}");
            }
        }
        assert_eq!(kept(tables, COPY), [json!({"id":ID,"title":"The main's","notes":[{"at":2}]})]);
        Ok::<_, Error>(())
    }).unwrap();
}

/// An entry is a row, also where a list is full and lets its first go, and where one comes in between.
#[test]
fn a_change_writes_the_entries_it_changes() {
    let home = tempfile::tempdir().unwrap();
    let note = |n: usize| json!({"id":format!("n{n}"),"number":n,"text":format!("Note {n}")});
    let mut fields: Value = (0..200).map(|n| (format!("note:n{n}"), json!(format!("Note {n}")))).collect::<Fields>().into();
    fields["body"] = "Words".into();
    let mut item = json!({"id":ID,"title":"Sow","body":"Words","notes":(0..200).map(note).collect::<Vec<_>>(),
        "events":(0..50).map(|n| json!({"at":n})).collect::<Vec<_>>(),
        "mentionIndex":{"body":[],"notes":vec![json!([]); 200],"targets":[]},
        "revisions":(0..200).map(|n| (format!("n:n{n}"), json!([n, "a"]))).collect::<Fields>(),
        "offlineEdits":{"versions":[{"revision":"r0","fields":fields,"deleted":false}],"choices":[],"receipts":[],"additions":{}}});
    Database::of(home.path()).write(|tables| {
        written(tables, &item);
        let list = |item: &mut Value, field: &str| std::mem::take(item[field].as_array_mut().unwrap());
        // One more in full lists: the first goes, the new one comes.
        let mut notes = list(&mut item, "notes");
        notes.remove(0);
        notes.push(note(200));
        item["notes"] = notes.into();
        assert_eq!(written(tables, &item), 2);
        let mut events = list(&mut item, "events");
        events.remove(0);
        events.push(json!({"at":50}));
        item["events"] = events.into();
        assert_eq!(written(tables, &item), 2);
        // An edited one, one that's deleted, and two from another computer among them.
        item["notes"][40]["text"] = "Said better".into();
        assert_eq!(written(tables, &item), 1);
        item["notes"].as_array_mut().unwrap().remove(90);
        item["mentionIndex"]["notes"].as_array_mut().unwrap().remove(90);
        assert_eq!(written(tables, &item), 1);
        for (at, n) in [(20, 300), (21, 301)] {
            item["notes"].as_array_mut().unwrap().insert(at, note(n));
            item["mentionIndex"]["notes"].as_array_mut().unwrap().insert(at, json!([]));
        }
        assert_eq!(written(tables, &item), 2);
        item["mentionIndex"]["notes"][30] = json!([{"start":0,"end":2,"number":2,"item":"wqi_b"}]);
        item["mentionIndex"]["targets"] = json!(["wqi_b"]);
        assert_eq!(written(tables, &item), 1);
        item["revisions"]["title"] = json!([9, "a"]);
        assert_eq!(written(tables, &item), 1);
        item["status"] = "done".into();
        assert_eq!(written(tables, &item), 1);
        item["body"] = "Other words".into();
        assert_eq!(written(tables, &item), 1);
        // An offline client's next version: what's said anew in it. The oldest that goes leaves what it
        // said to the next.
        let versions = item["offlineEdits"]["versions"].as_array_mut().unwrap();
        let mut next = versions[0].clone();
        (next["revision"], next["fields"]["body"]) = ("r1".into(), "Other words".into());
        next["fields"].as_object_mut().unwrap().shift_remove("note:n0");
        versions.push(next);
        assert_eq!(written(tables, &item), 3);
        item["offlineEdits"]["versions"].as_array_mut().unwrap().remove(0);
        assert_eq!(written(tables, &item), 4, "the version, the earlier words and a deleted note's two rows");
        assert_eq!(kept(tables, OWN), [item.clone()]);
        Ok::<_, Error>(())
    }).unwrap();
}

/// So many in the same gap that there's no place left: the list is put afresh, in order.
#[test]
fn entries_between_two_others_never_run_out_of_places() {
    let (mut was, mut now) = (Vec::new(), vec!["first".to_owned(), "last".to_owned()]);
    for n in 0..60 {
        let done = arranged(&was, &now);
        assert!(done.places.is_sorted_by(|a, b| a < b) && done.places[0] > 0 && done.places.len() == now.len());
        was = done.places.into_iter().zip(now.clone()).collect();
        now.insert(1, format!("Between {n}"));
    }
}

/// A queue as version 1 has it: each item one text.
fn first_version(path: &std::path::Path, items: &[(&str, String)]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = Connection::open(path).unwrap();
    db.pragma_update(None, "journal_mode", "WAL").unwrap();
    STEPS[0](&db).unwrap();
    db.pragma_update(None, "user_version", 1).unwrap();
    for (at, (place, json)) in items.iter().enumerate() {
        db.execute("INSERT INTO item (place, id, owner, number, status, removed, json) VALUES (?1, ?2, 'usr_you', ?3, 'todo', 0, ?4)",
            params![place, format!("wqi_{at:03}"), at as i64 + 1, json]).unwrap();
    }
    db.execute("INSERT INTO state (name, json) VALUES ('opened', '{\"at\":1}')", []).unwrap();
}

fn as_it_was(path: &std::path::Path, items: &[(&str, String)]) {
    let db = Connection::open(path).unwrap();
    let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0)).unwrap();
    let kept: Vec<String> = db.prepare("SELECT json FROM item ORDER BY id").unwrap().query_map([], |row| row.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
    assert_eq!((version, kept), (1, items.iter().map(|(_, json)| json.clone()).collect()));
    assert!(db.prepare("SELECT 1 FROM note").is_err());
}

fn earlier_items() -> Vec<(&'static str, String)> {
    let mut dice = Dice(11);
    (0..80).map(|at| {
        let mut item = json!({"id":format!("wqi_{at:03}"),"title":"Sow"});
        for _ in 0..12 { item = dice.changed(&item); }
        ([OWN, COPY, "merge:lab"][at % 3], item.to_string())
    }).collect()
}

/// Items a version before this kept each as one text are the same after it.
#[test]
fn the_items_of_an_earlier_version_are_all_there() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join(super::super::FILE);
    let mut items = earlier_items();
    items.push(("copy", "7".into()));
    first_version(&path, &items);
    let naming = |text: &mut Vec<String>| attachment_changes::saved_payloads(home.path(), |found| text.push(found.into())).unwrap();
    naming(&mut Vec::new());
    assert_eq!(super::super::read(home.path(), |tables| tables.highest_number()).unwrap(), Some(79), "setup reads it without taking it on");
    let database = Database::of(home.path());
    for place in [OWN, COPY, "merge:lab"] {
        let before: Vec<Value> = items.iter().filter(|(of, _)| *of == place).map(|(_, json)| serde_json::from_str(json).unwrap()).collect();
        assert_eq!(database.read(|tables| Ok::<_, Error>(kept(tables, place))).unwrap(), before);
    }
    assert_eq!(database.read(|tables| tables.state("opened")).unwrap(), Some(json!({"at":1})));
    naming(&mut Vec::new());
    drop(database);
    let version: i64 = Connection::open(&path).unwrap().pragma_query_value(None, "user_version", |row| row.get(0)).unwrap();
    assert_eq!(version, 2);
}

/// One that can't be read stops it before anything is changed: it's not left out, and the queue says
/// it can't be read, each time.
#[test]
fn an_earlier_queue_with_an_unreadable_item_stays_as_it_was() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join(super::super::FILE);
    let mut items = earlier_items();
    items[60].1.truncate(9);
    first_version(&path, &items);
    for _ in 0..2 {
        let error = Database::of(home.path()).read(|tables| tables.items(OWN)).unwrap_err();
        assert!(error.to_string().contains("unreadable item"), "{error}");
    }
    as_it_was(&path, &items);
}

/// Without room for it on the disk nothing is changed, and it's done once there is.
#[test]
fn an_earlier_queue_stays_as_it_was_on_a_full_disk() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join(super::super::FILE);
    let items = earlier_items();
    first_version(&path, &items);
    let mut pages = Connection::open(&path).unwrap().pragma_query_value(None, "page_count", |row| row.get::<_, i64>(0)).unwrap();
    let mut refused = 0;
    loop {
        let mut db = Connection::open(&path).unwrap();
        db.pragma_update(None, "max_page_count", pages).unwrap();
        let step = db.transaction().unwrap();
        match STEPS[1](&step) {
            Ok(()) => break,
            Err(error) => assert_eq!(error.sqlite_error_code(), Some(rusqlite::ErrorCode::DiskFull), "{error}"),
        }
        drop(step);
        drop(db);
        as_it_was(&path, &items);
        (pages, refused) = (pages + 1, refused + 1);
    }
    assert!(refused > 3, "{refused}");
    assert_eq!(Database::of(home.path()).read(|tables| Ok::<_, Error>(kept(tables, OWN).len())).unwrap(), 27);
}

/// Takes a queue on to this version, and calls `at` every few steps of the database's own.
fn taken_on(path: &std::path::Path, at: impl FnMut() -> bool + Send + 'static) {
    let mut db = Connection::open(path).unwrap();
    // (So little of it in memory that it goes to the log before it's all done.)
    db.pragma_update(None, "cache_size", 4).unwrap();
    db.progress_handler(100, Some(at)).unwrap();
    let step = db.transaction().unwrap();
    STEPS[1](&step).unwrap();
    step.pragma_update(None, "user_version", 2).unwrap();
    step.commit().unwrap();
}

/// Killed at any point of it, the queue is as it was, and the next start does all of it.
#[test]
fn an_earlier_queue_stays_as_it_was_where_kuvo_is_killed() {
    use std::sync::{Arc, atomic::{AtomicU64, Ordering}};
    if let Some(home) = std::env::var_os("KUVO_TEST_QUEUE_KILLED") {
        let mut left: u64 = std::env::var("KUVO_TEST_QUEUE_KILLED_AT").unwrap().parse().unwrap();
        taken_on(&std::path::Path::new(&home).join(super::super::FILE), move || {
            left -= 1;
            if left == 0 { std::process::abort() }
            false
        });
        return;
    }
    let items = earlier_items();
    let whole = tempfile::tempdir().unwrap();
    first_version(&whole.path().join(super::super::FILE), &items);
    let steps = Arc::new(AtomicU64::new(0));
    let count = steps.clone();
    taken_on(&whole.path().join(super::super::FILE), move || { count.fetch_add(1, Ordering::Relaxed); false });
    let steps = steps.load(Ordering::Relaxed);
    assert!(steps > 50, "{steps}");
    for part in 0..8 {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join(super::super::FILE);
        first_version(&path, &items);
        let killed = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "work_queue::rows::tests::an_earlier_queue_stays_as_it_was_where_kuvo_is_killed"])
            .env("KUVO_TEST_QUEUE_KILLED", home.path()).env("KUVO_TEST_QUEUE_KILLED_AT", (1 + part * steps / 8).to_string()).output().unwrap();
        assert!(!killed.status.success() && killed.status.code() != Some(101), "{killed:?}");
        as_it_was(&path, &items);
        let all = Database::of(home.path()).read(|tables| Ok::<_, Error>([OWN, COPY, "merge:lab"].map(|place| kept(tables, place)))).unwrap();
        let before = [OWN, COPY, "merge:lab"].map(|place| items.iter().filter(|(of, _)| *of == place).map(|(_, json)| serde_json::from_str::<Value>(json).unwrap()).collect::<Vec<_>>());
        assert_eq!(all, before);
    }
}
