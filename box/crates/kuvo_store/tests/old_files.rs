//! What an earlier Kuvo kept of what it did, a file each: brought along whole, kept as it was for
//! an update that goes back, and gone once the update stays.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use kuvo_store::messages::{Messages, done::{self, ANSWERED, CALL, Claim, Made, Row, TOOL, old_files}};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, io, path::Path, time::{Duration, Instant}};

const LEAD: &str = "ses_lead";

fn write(home: &Path, file: &str, record: &Value) {
    let path = home.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, record.to_string()).unwrap();
}

fn read(home: &Path, file: &str) -> Option<Value> {
    serde_json::from_slice(&fs::read(home.join(file)).ok()?).ok()
}

fn row(home: &Path, kind: &'static str, id: &'static str) -> Option<Row> {
    Messages::of(home).read_blocking(move |db| done::find(db, kind, id)).unwrap()
}

fn trial(home: &Path, on: bool) {
    let mark = home.join("run/previous");
    if on { write(home, "run/previous", &json!("versions/old/bin")) } else { fs::remove_file(mark).unwrap() }
}

fn between() -> String {
    format!("{} {LEAD}", URL_SAFE_NO_PAD.encode([7; 32]))
}

fn result(acknowledged: bool) -> Value {
    let mut result = json!({ "at": 5, "acknowledged": acknowledged, "sender": vec![7; 32], "lead": LEAD, "tool": "stop_session", "session": "ses_a" });
    if !acknowledged { result["answer"] = json!({ "text": "Stopped.", "refused": false }); }
    result
}

fn earlier(home: &Path) {
    write(home, "run/tool-calls/answered.receipt.json", &json!({ "digest": "d1", "answer": { "text": "Sent." }, "at": 5 }));
    write(home, "run/tool-calls/cut.receipt.json", &json!({ "digest": "d2" }));
    write(home, "run/tool-calls/cut.json", &json!({ "message": "msg_1" }));
    write(home, "run/tool-commands/answered.json", &json!({ "pid": 1, "result": { "output": "Done.", "code": 0 } }));
    write(home, "run/tool-commands/alone.json", &json!({ "pid": 1 }));
    write(home, "run/tool-commands/typed.json", &json!({ "pid": 1, "result": { "output": "Scheduled.", "code": 0 } }));
    write(home, "run/work/call-results/cal_waits.json", &result(false));
    write(home, "run/work/call-results/cal_had.json", &result(true));
    write(home, "run/work/call-answers/cal_mine.json", &json!({ "key": vec![7; 32], "lead": LEAD, "at": 5 }));
    let sender = URL_SAFE_NO_PAD.encode([7; 32]);
    let start = |more: Value| {
        let mut start = json!({ "sender": sender, "from": LEAD, "made": 1, "at": 5 });
        start.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        start
    };
    write(home, "run/calls/cal_begun.json", &start(json!({})));
    write(home, "run/calls/cal_made.json", &start(json!({ "making": { "session": "ses_b" }, "session": "ses_b" })));
    write(home, "run/calls/cal_started.json", &start(json!({ "done": { "text": "Started.", "refused": false } })));
}

fn files(home: &Path) -> BTreeMap<String, Vec<u8>> {
    ["run/tool-calls", "run/tool-commands", "run/work/call-results", "run/work/call-answers", "run/calls"].into_iter()
        .flat_map(|folder| fs::read_dir(home.join(folder)).into_iter().flatten())
        .map(|entry| entry.unwrap().path())
        // (One can go between the two.)
        .filter_map(|path| Some((path.to_string_lossy().into_owned(), fs::read(&path).ok()?)))
        .collect()
}

#[test]
fn each_record_an_earlier_kuvo_kept_comes_along_and_its_files_stay_as_they_were() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    earlier(home);
    trial(home, true);
    let before = files(home);
    // Until they're in, nothing is said to be new.
    let early = Messages::of(home).change_blocking(|db| done::claim(db, TOOL, "answered", Some("d1"), Made::Lately)).unwrap_err();
    assert_eq!(early.kind(), io::ErrorKind::WouldBlock);
    // Only the kinds that were in them wait.
    assert_eq!(Messages::of(home).change_blocking(|db| done::claim(db, "send", "msg_1", None, Made::Lately)).unwrap(), Claim::New);
    old_files::bring(home).unwrap();
    old_files::bring(home).unwrap();
    assert_eq!(files(home), before);

    let at = Some(5);
    assert_eq!(row(home, TOOL, "answered"), Some(Row { digest: Some("d1".into()), progress: None, answer: Some(json!({ "text": "Sent." })), at }));
    assert_eq!(row(home, TOOL, "cut"), Some(Row { digest: Some("d2".into()), progress: Some(json!({ "message": "msg_1" })), ..Row::default() }));
    assert_eq!(row(home, TOOL, "alone"), Some(Row::default()));
    assert_eq!(row(home, TOOL, "typed").unwrap().answer, Some(json!({ "text": "Scheduled.", "isError": false })));
    let digest = Some(between());
    let waits = row(home, CALL, "cal_waits").unwrap();
    assert_eq!((&waits.digest, waits.at), (&digest, at));
    assert_eq!(waits.answer.unwrap()["answer"]["text"], "Stopped.");
    assert_eq!(row(home, CALL, "cal_had"), Some(Row { digest: digest.clone(), at, ..Row::default() }));
    assert_eq!(row(home, CALL, "cal_begun"), Some(Row { digest: digest.clone(), ..Row::default() }));
    assert_eq!(row(home, CALL, "cal_made").unwrap().progress, Some(json!({ "making": { "session": "ses_b" }, "prompted": false })));
    let started = row(home, CALL, "cal_started").unwrap();
    assert_eq!((started.at, &started.answer.unwrap()["answer"]["text"]), (at, &json!("Started.")));
    assert_eq!(row(home, ANSWERED, "cal_mine"), Some(Row { digest, at, ..Row::default() }));
}

#[test]
fn a_record_that_cant_be_read_isnt_done_again_and_holds_up_no_other() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    earlier(home);
    // Cut off, and one that can't be read at all.
    for file in ["run/tool-calls/broken.receipt.json", "run/tool-commands/broken2.json", "run/work/call-results/cal_broken.json", "run/calls/cal_broken2.json", "run/work/call-answers/cal_broken3.json"] {
        fs::write(home.join(file), "").unwrap();
    }
    fs::create_dir(home.join("run/tool-calls/folder.receipt.json")).unwrap();
    write(home, "run/tool-calls/lost.receipt.json", &json!({ "digest": "d5" }));
    fs::write(home.join("run/tool-calls/lost.json"), "{").unwrap();
    write(home, "run/tool-commands/quiet.json", &json!({ "result": { "output": " ", "code": 0, "timedOut": false } }));
    write(home, "run/tool-commands/late.json", &json!({ "result": { "output": "", "code": 0, "timedOut": true } }));
    old_files::bring(home).unwrap();

    for id in ["broken", "folder", "lost"] {
        let row = row(home, TOOL, id).unwrap();
        assert!(row.at.is_some() && row.answer.is_none() && row.progress.is_none(), "{id}: {row:?}");
    }
    assert_eq!(row(home, TOOL, "broken2"), Some(Row::default()));
    for id in ["cal_broken", "cal_broken2"] {
        assert_eq!(row(home, CALL, id), Some(Row { progress: Some(json!({ "begun": true })), ..Row::default() }));
    }
    assert!(row(home, ANSWERED, "cal_broken3").unwrap().at.is_some());
    assert_eq!(row(home, TOOL, "quiet").unwrap().answer, Some(json!({ "text": "Done.", "isError": false })));
    assert_eq!(row(home, TOOL, "late").unwrap().answer, Some(json!({ "text": "That didn't work.", "isError": true })));
    assert_eq!(row(home, TOOL, "answered").unwrap().at, Some(5));
}

/// One that can't be read just then counts as done or begun until it can be. Then it says what it did.
#[test]
fn a_record_that_cant_be_read_just_then_comes_in_once_it_can() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    earlier(home);
    let all = |home: &Path| [(TOOL, "answered"), (TOOL, "cut"), (TOOL, "typed"), (CALL, "cal_waits"), (CALL, "cal_made"), (ANSWERED, "cal_mine")]
        .map(|(kind, id)| row(home, kind, id));
    let whole = tempfile::tempdir().unwrap();
    earlier(whole.path());
    old_files::bring(whole.path()).unwrap();

    let files = ["run/tool-calls/answered.receipt.json", "run/tool-calls/cut.json", "run/work/call-results/cal_waits.json", "run/calls/cal_made.json", "run/work/call-answers/cal_mine.json"];
    let aside = |file: &str| home.join(file.replace('/', "-"));
    for file in files {
        fs::rename(home.join(file), aside(file)).unwrap();
        // (Opened, a folder gives an I/O error.)
        fs::create_dir(home.join(file)).unwrap();
    }
    let left = old_files::bring(home).unwrap();
    assert_eq!(left, ["answered", "cal_made", "cal_mine", "cal_waits", "cut"]);
    for id in ["answered", "cut"] {
        let row = row(home, TOOL, id).unwrap();
        assert!(row.at.is_some() && row.answer.is_none() && row.progress.is_none(), "{id}: {row:?}");
    }
    for id in ["cal_waits", "cal_made"] {
        assert_eq!(row(home, CALL, id).unwrap().progress, Some(json!({ "begun": true })), "{id}");
    }
    assert!(row(home, TOOL, "typed").unwrap().answer.is_some());
    assert_eq!(old_files::again(home, &left).unwrap(), left);
    for file in files {
        fs::remove_dir(home.join(file)).unwrap();
        fs::rename(aside(file), home.join(file)).unwrap();
    }
    assert!(old_files::again(home, &left).unwrap().is_empty());
    let known = all(home);
    for (row, of) in known.iter().zip(all(whole.path())) {
        // (What's typed has no time of its own.)
        assert_eq!(row.as_ref().map(|row| (&row.digest, &row.progress, &row.answer, row.at.is_some())),
            of.as_ref().map(|row| (&row.digest, &row.progress, &row.answer, row.at.is_some())));
    }
}

#[test]
fn an_update_that_goes_back_leaves_what_was_done_meanwhile_and_takes_it_up_again() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    earlier(home);
    trial(home, true);
    old_files::bring(home).unwrap();
    let messages = Messages::of(home);
    messages.change_blocking(|db| {
        assert_eq!(done::claim(db, TOOL, "new", Some("d3"), Made::Lately)?, Claim::New);
        done::progress(db, TOOL, "new", &json!({ "message": "msg_2" }))?;
        done::answer(db, TOOL, "cut", Some("d2"), &json!({ "text": "Went on." }), 9, Made::Lately)?;
        let who = between();
        done::claim(db, CALL, "cal_new", Some(&who), Made::Lately)?;
        done::progress(db, CALL, "cal_new", &json!({ "making": { "session": "ses_c" } }))?;
        done::let_answer_go(db, CALL, "cal_waits")?;
        done::claim(db, ANSWERED, "cal_mine2", Some(&who), Made::Lately).map(drop)
    }).unwrap();
    // As the Kuvo before reads them.
    assert_eq!(read(home, "run/tool-calls/new.receipt.json"), Some(json!({ "digest": "d3" })));
    assert_eq!(read(home, "run/tool-calls/new.json"), Some(json!({ "message": "msg_2" })));
    assert_eq!(read(home, "run/tool-calls/cut.receipt.json"), Some(json!({ "digest": "d2", "answer": { "text": "Went on." }, "at": 9 })));
    assert_eq!(read(home, "run/tool-commands/new.json"), Some(json!({})));
    assert_eq!(read(home, "run/tool-commands/cut.json"), Some(json!({ "result": { "output": "Went on.", "code": 0 } })));
    let start = read(home, "run/calls/cal_new.json").unwrap();
    assert_eq!((&start["session"], &start["from"], &start["prompted"]), (&json!("ses_c"), &json!(LEAD), &json!(false)));
    assert_eq!(read(home, "run/work/call-results/cal_waits.json"), Some(result(true)));
    assert_eq!(read(home, "run/work/call-answers/cal_mine2.json").unwrap()["key"], json!(vec![7; 32]));

    // It goes back, and that Kuvo answers one and does another. Then it's updated again.
    write(home, "run/tool-calls/new.receipt.json", &json!({ "digest": "d3", "answer": { "text": "Sent there." }, "at": 12 }));
    write(home, "run/tool-calls/between.receipt.json", &json!({ "digest": "d4", "answer": { "text": "Done there." }, "at": 12 }));
    messages.change_blocking(|db| Ok(db.execute("DELETE FROM done WHERE kind = 'old-files'", [])?)).unwrap();
    old_files::bring(home).unwrap();
    assert_eq!(row(home, TOOL, "new").unwrap().answer, Some(json!({ "text": "Sent there." })));
    assert_eq!(row(home, TOOL, "between").unwrap().answer, Some(json!({ "text": "Done there." })));
    assert_eq!(row(home, TOOL, "cut").unwrap().answer, Some(json!({ "text": "Went on." })));
}

#[test]
fn the_files_go_once_the_update_stays_and_what_they_said_is_still_known() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    earlier(home);
    old_files::start(home);
    let late = Instant::now() + Duration::from_secs(20);
    while !files(home).is_empty() || home.join("run/calls").exists() {
        assert!(Instant::now() < late, "the old files never went");
        std::thread::sleep(Duration::from_millis(10));
    }
    let known = Messages::of(home).change_blocking(|db| done::claim(db, TOOL, "answered", Some("d1"), Made::Lately)).unwrap();
    assert!(matches!(known, Claim::Known(Row { answer: Some(_), .. })));
    assert_eq!(Messages::of(home).change_blocking(|db| done::claim(db, TOOL, "new", Some("d"), Made::Lately)).unwrap(), Claim::New);
    // No update is on trial: nothing is written for the Kuvo before.
    assert!(files(home).is_empty());
}

#[test]
fn the_kuvo_that_runs_as_the_next_update_begins_goes_on_with_its_records() {
    let home = tempfile::tempdir().unwrap();
    goes_on_with_its_records(home.path());
}

/// SQLite tells the database's real path, which isn't the one Kuvo was given.
#[cfg(unix)]
#[test]
fn it_does_where_its_folder_is_reached_through_a_link() {
    let folder = tempfile::tempdir().unwrap();
    fs::create_dir(folder.path().join("real")).unwrap();
    let home = folder.path().join("linked");
    std::os::unix::fs::symlink("real", &home).unwrap();
    goes_on_with_its_records(&home);
}

fn goes_on_with_its_records(home: &Path) {
    // An ordinary start: nothing to bring along.
    old_files::start(home);
    let messages = Messages::of(home);
    let marked = || messages.read_blocking(|db| Ok(db.query_row("SELECT count(*) FROM done WHERE kind = 'old-files'", [], |row| row.get::<_, i64>(0))?)).unwrap();
    let late = Instant::now() + Duration::from_secs(20);
    while marked() == 0 {
        assert!(Instant::now() < late, "it was never marked");
        std::thread::sleep(Duration::from_millis(10));
    }
    let claim = |id: &'static str| messages.change_blocking(move |db| done::claim(db, TOOL, id, Some("d"), Made::Lately)).unwrap();
    assert_eq!(claim("before"), Claim::New);
    trial(home, true);
    assert_eq!(claim("one"), Claim::New);
    assert_eq!(claim("two"), Claim::New);
    messages.change_blocking(|db| done::answer(db, TOOL, "one", Some("d"), &json!({ "text": "Done." }), 5, Made::Lately)).unwrap();
    assert_eq!(row(home, TOOL, "one").unwrap().at, Some(5));
    // The Kuvo that trial may go back to is this one, which has them in its database.
    assert!(files(home).is_empty());
}

#[test]
fn what_cant_be_written_for_the_kuvo_before_isnt_begun() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    trial(home, true);
    old_files::bring(home).unwrap();
    fs::write(home.join("run/tool-calls"), "in the way").unwrap();
    assert!(Messages::of(home).change_blocking(|db| done::claim(db, TOOL, "one", Some("d"), Made::Lately)).is_err());
    assert_eq!(row(home, TOOL, "one"), None);
}

/// Run by hand, with `--ignored --nocapture`: how long ten thousand files take.
#[test]
#[ignore = "a measurement"]
fn ten_thousand_files() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    for n in 0..5000 {
        write(home, &format!("run/tool-calls/{n:043}.receipt.json"), &json!({ "digest": format!("{n:043}"), "answer": { "text": "x".repeat(400), "isError": false }, "at": 5 }));
        write(home, &format!("run/tool-commands/{n:043}.json"), &json!({ "pid": 1, "result": { "output": "x".repeat(400), "code": 0 } }));
    }
    let began = Instant::now();
    old_files::bring(home).unwrap();
    println!("10,000 files brought along in {:?}", began.elapsed());
    let began = Instant::now();
    old_files::start(home);
    while home.join("run/tool-commands").exists() || home.join("run/tool-calls").exists() { std::thread::sleep(Duration::from_millis(1)); }
    println!("and deleted in {:?}", began.elapsed());
}
