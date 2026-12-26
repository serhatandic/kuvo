//! The receipts an earlier Kuvo kept in a file each, among the decisions forwarded between computers.

use kuvo_store::messages::{Messages, done::{self, Claim, Made, OWNER, Row, VAULT, old_receipts}};
use serde_json::{Value, json};
use std::{fs, path::{Path, PathBuf}, time::{Duration, Instant}};

fn path(home: &Path, id: &str) -> PathBuf {
    home.join("run/owned-data/mutations").join(format!("{id}.json"))
}

fn write(home: &Path, id: &str, record: &Value) {
    fs::create_dir_all(path(home, id).parent().unwrap()).unwrap();
    fs::write(path(home, id), record.to_string()).unwrap();
}

fn read(home: &Path, id: &str) -> Option<Value> {
    serde_json::from_slice(&fs::read(path(home, id)).ok()?).ok()
}

fn names(home: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(home.join("run/owned-data/mutations")).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

fn answered(digest: &str) -> Value {
    json!({ "formatVersion": 1, "digest": digest, "answer": { "status": 200, "value": { "of": digest } }, "at": 5 })
}

fn vault() -> Value {
    json!({ "formatVersion": 1, "digest": "v1", "answer": { "status": 200, "value": { "text": "[hidden]", "isError": false } }, "at": 5 })
}

fn earlier(home: &Path) {
    write(home, "answered", &answered("d1"));
    // (As the first of them had it.)
    write(home, "oldest", &json!({ "digest": "d2", "answer": { "status": 200, "value": 2 }, "at": 5 }));
    write(home, "vault", &vault());
    write(home, "begun", &json!({ "formatVersion": 1, "digest": "d3" }));
    write(home, "fence", &json!({ "formatVersion": 1, "digest": "scoped:x", "draftReplayFence": { "id": "msg_1" } }));
    write(home, "message", &json!({ "digest": "scoped:y" }));
    write(home, "forwarded", &json!({ "formatVersion": 1, "digest": "d4", "forward": { "kind": "x" }, "answer": { "status": 200 }, "at": 5 }));
    fs::write(path(home, "broken"), "{").unwrap();
    fs::create_dir_all(home.join("run/owned-data/receipt-index-v1")).unwrap();
}

fn claim(home: &Path, id: &'static str, digest: &'static str) -> Claim {
    claim_as(home, OWNER, id, digest)
}

fn claim_as(home: &Path, kind: &'static str, id: &'static str, digest: &'static str) -> Claim {
    Messages::of(home).change_blocking(move |db| done::claim(db, kind, id, Some(digest), Made::Lately)).unwrap()
}

fn rows(home: &Path, id: &'static str) -> Vec<String> {
    Messages::of(home).read_blocking(move |db| {
        Ok(db.prepare("SELECT kind FROM done WHERE id = ?1 ORDER BY kind")?.query_map([id], |row| row.get(0))?.collect::<Result<_, _>>()?)
    }).unwrap()
}

fn trial(home: &Path, on: bool) {
    let mark = home.join("run/previous");
    if on { fs::create_dir_all(mark.parent().unwrap()).unwrap(); fs::write(mark, "versions/old/bin").unwrap() } else { fs::remove_file(mark).unwrap() }
}

const ONE: fn() -> Claim = || Claim::Known(Row { digest: Some("d1".into()), progress: None, answer: Some(json!({ "status": 200, "value": { "of": "d1" } })), at: Some(5) });

#[test]
fn one_asked_for_before_all_are_in_is_known() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    earlier(home);
    assert_eq!(claim(home, "answered", "d1"), ONE());
    assert_eq!(claim(home, "answered", "another"), Claim::Other);
    assert!(matches!(claim(home, "begun", "d3"), Claim::Known(Row { answer: None, at: None, .. })));
    assert!(matches!(claim_as(home, VAULT, "vault", "v1"), Claim::Known(Row { answer: Some(_), .. })));
    assert!(matches!(claim_as(home, VAULT, "begun", "d3"), Claim::Known(Row { answer: None, at: None, .. })));
    assert_eq!(claim(home, "new", "d9"), Claim::New);
    assert!(Messages::of(home).change_blocking(|db| done::claim(db, OWNER, "broken", Some("d"), Made::Lately)).is_err());
}

#[test]
fn only_answered_receipts_leave_the_folder_once_the_update_stays() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    earlier(home);
    (0..2500).for_each(|n| write(home, &format!("many-{n}"), &answered("d")));
    trial(home, true);
    let before = names(home);
    old_receipts::start(home);
    let messages = Messages::of(home);
    let all_in = || messages.read_blocking(|db| Ok(db.query_row("SELECT count(*) FROM done WHERE kind = 'old-receipts'", [], |row| row.get::<_, i64>(0))?)).unwrap() == 1;
    let late = Instant::now() + Duration::from_secs(40);
    while !all_in() {
        assert!(Instant::now() < late, "they never came in");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(names(home), before);
    trial(home, false);
    while names(home).len() > 5 || home.join("run/owned-data/receipt-index-v1").exists() {
        assert!(Instant::now() < late, "their files never went");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(names(home), ["begun.json", "broken.json", "fence.json", "forwarded.json", "message.json"]);
    assert_eq!(claim(home, "answered", "d1"), ONE());
    assert!(matches!(claim(home, "oldest", "d2"), Claim::Known(Row { answer: Some(_), .. })));
    assert!(matches!(claim(home, "many-2499", "d"), Claim::Known(Row { answer: Some(_), .. })));
    assert!(matches!(claim(home, "begun", "d3"), Claim::Known(Row { answer: None, .. })));
    assert!(matches!(claim_as(home, VAULT, "vault", "v1"), Claim::Known(Row { answer: Some(_), at: Some(5), .. })));
    assert_eq!((rows(home, "vault"), rows(home, "answered")), (vec![VAULT.to_owned()], vec![OWNER.to_owned()]));
    // Neither is done again where nobody can tell whose it was, or what.
    for kind in [OWNER, VAULT] {
        assert!(matches!(claim_as(home, kind, "begun", "d3"), Claim::Known(Row { answer: None, at: None, .. })));
        assert!(matches!(claim_as(home, kind, "broken", "d"), Claim::Known(Row { answer: None, at: Some(_), .. })));
    }
    assert_eq!(claim(home, "new", "d9"), Claim::New);
    assert!(!path(home, "new").exists());
}

#[test]
fn an_update_that_goes_back_finds_them_and_the_next_one_what_was_answered_meanwhile() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    earlier(home);
    trial(home, true);
    old_receipts::bring(home).unwrap();
    assert_eq!(claim(home, "begun-on-trial", "d5"), Claim::New);
    assert_eq!(claim(home, "done-on-trial", "d6"), Claim::New);
    let messages = Messages::of(home);
    messages.change_blocking(|db| done::answer(db, OWNER, "done-on-trial", Some("d6"), &json!({ "status": 200, "value": 6 }), 7, Made::Lately)).unwrap();
    assert_eq!(claim_as(home, VAULT, "vault-on-trial", "v2"), Claim::New);
    messages.change_blocking(|db| done::answer(db, VAULT, "vault-on-trial", Some("v2"), &vault()["answer"], 8, Made::Lately)).unwrap();
    // As the Kuvo before reads them.
    assert_eq!(read(home, "vault"), Some(vault()));
    assert_eq!(read(home, "vault-on-trial"), Some(json!({ "formatVersion": 1, "digest": "v2", "answer": vault()["answer"], "at": 8 })));
    assert_eq!(read(home, "answered"), Some(answered("d1")));
    assert_eq!(read(home, "begun-on-trial"), Some(json!({ "formatVersion": 1, "digest": "d5" })));
    assert_eq!(read(home, "done-on-trial"), Some(json!({ "formatVersion": 1, "digest": "d6", "answer": { "status": 200, "value": 6 }, "at": 7 })));
    // It answers one and does another. Then it's updated again.
    write(home, "begun-on-trial", &answered("d5"));
    write(home, "between", &answered("d7"));
    messages.change_blocking(|db| Ok(db.execute("DELETE FROM done WHERE kind = 'old-receipts'", [])?)).unwrap();
    for all in [false, true] {
        if all { old_receipts::bring(home).unwrap(); }
        assert!(matches!(claim(home, "begun-on-trial", "d5"), Claim::Known(Row { answer: Some(_), at: Some(5), .. })));
        assert!(matches!(claim(home, "between", "d7"), Claim::Known(Row { answer: Some(_), .. })));
        assert!(matches!(claim(home, "done-on-trial", "d6"), Claim::Known(Row { at: Some(7), .. })));
        assert!(matches!(claim_as(home, VAULT, "vault-on-trial", "v2"), Claim::Known(Row { at: Some(8), .. })));
    }
}

/// A file that can't be read just then holds up no other, and isn't read over and over. Until it can
/// be, what it's of counts as done.
#[test]
fn one_that_cant_be_read_just_then_holds_up_no_other_and_comes_in_once_it_can() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    write(home, "one", &answered("d1"));
    write(home, "two", &answered("d2"));
    let file = path(home, "one");
    let aside = home.join("aside");
    fs::rename(&file, &aside).unwrap();
    // (Opened, a folder gives an I/O error.)
    fs::create_dir(&file).unwrap();
    assert_eq!(old_receipts::bring(home).unwrap(), ["one"]);
    assert!(matches!(claim(home, "two", "d2"), Claim::Known(Row { answer: Some(_), .. })));
    assert_eq!(claim(home, "new", "d9"), Claim::New);
    for kind in [OWNER, VAULT] {
        assert!(matches!(claim_as(home, kind, "one", "d1"), Claim::Known(Row { answer: None, at: Some(_), .. })), "{kind}");
    }
    assert!(old_receipts::bring(home).unwrap().is_empty(), "all are in");
    let one = ["one".to_owned()];
    assert_eq!(old_receipts::again(home, &one).unwrap(), one);
    fs::remove_dir(&file).unwrap();
    fs::rename(&aside, &file).unwrap();
    assert!(old_receipts::again(home, &one).unwrap().is_empty());
    fs::remove_file(&file).unwrap();
    assert_eq!(claim(home, "one", "d1"), ONE());
    assert_eq!(claim(home, "one", "another"), Claim::Other);
}

/// Run by hand, with `--ignored --nocapture`.
#[test]
#[ignore = "a measurement"]
fn seventeen_thousand_receipts() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    for n in 0..17_000 {
        write(home, &format!("{n:043}"), &json!({ "formatVersion": 1, "digest": format!("{n:043}"), "answer": { "status": 200, "value": { "text": "x".repeat(400), "isError": false } }, "at": 5 }));
    }
    let began = Instant::now();
    old_receipts::bring(home).unwrap();
    println!("17,000 receipts brought along in {:?}", began.elapsed());
    let began = Instant::now();
    old_receipts::start(home);
    while !names(home).is_empty() { std::thread::sleep(Duration::from_millis(1)); }
    println!("and deleted in {:?}", began.elapsed());
    println!("the database has {} bytes", fs::metadata(home.join("run/messages/messages.db")).unwrap().len());
}
