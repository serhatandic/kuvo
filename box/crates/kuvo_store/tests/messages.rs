//! The messages' database, in real files.

use kuvo_store::{
    messages::{FILE, FOLDER, Messages, damaged, done::{self, Claim, Made, Row}, set_state, state},
    age,
    sqlite::Error,
};
use rusqlite::Connection;
use serde_json::json;
use std::{io, path::{Path, PathBuf}, time::Duration};

fn put(db: &Connection, id: &str, words: &str) -> Result<(), Error> {
    db.execute("INSERT INTO message (session, id, state, place, input, at) VALUES ('ses_a', ?1, 'waiting', 1, ?2, 1)", [id, words])?;
    Ok(())
}

fn ids(db: &Connection) -> Result<Vec<String>, Error> {
    let mut query = db.prepare("SELECT id FROM message ORDER BY id")?;
    Ok(query.query_map([], |row| row.get(0))?.collect::<Result<_, _>>()?)
}

/// Lets go of the home's database, and waits until its thread closed it.
fn close(messages: std::sync::Arc<Messages>, home: &Path) -> PathBuf {
    drop(messages);
    let path = home.join(FOLDER).join(FILE);
    let log = path.with_file_name(format!("{FILE}-wal"));
    for _ in 0..500 {
        if !log.exists() {
            return path;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("It's still open.");
}

fn beside(home: &Path) -> Vec<String> {
    let mut names = std::fs::read_dir(home.join("run")).unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name != "messages").collect::<Vec<_>>();
    names.sort();
    names
}

#[tokio::test]
async fn a_change_is_all_there_or_not_at_all() {
    let home = tempfile::tempdir().unwrap();
    let messages = Messages::of(home.path());
    messages.change(|db| put(db, "a", "First")).await.unwrap();
    let failed = messages.change(|db| {
        put(db, "b", "Second")?;
        Err::<(), _>(io::Error::from(io::ErrorKind::NotFound).into())
    }).await;
    assert_eq!(failed.unwrap_err().kind(), io::ErrorKind::NotFound);
    let cut = messages.change(|db| {
        put(db, "c", "Third")?;
        if db.is_autocommit() { return Ok(()) }
        panic!("a bug in what was asked")
    }).await;
    assert!(cut.is_err());
    // (Nobody waits for this one's answer.)
    drop(tokio::spawn({
        let messages = messages.clone();
        async move { messages.change(|db| put(db, "d", "Fourth")).await }
    }));
    tokio::task::yield_now().await;
    assert_eq!(messages.read(ids).await.unwrap(), ["a", "d"]);
}

#[tokio::test]
async fn changes_asked_at_once_are_done_one_after_another() {
    let home = tempfile::tempdir().unwrap();
    let all = (0..40).map(|_| {
        let messages = Messages::of(home.path());
        tokio::spawn(async move { messages.change(|db| done::claim(db, "tool", "same", Some("asked"), Made::Lately)).await.unwrap() })
    }).collect::<Vec<_>>();
    let mut new = 0;
    for claim in all {
        new += usize::from(claim.await.unwrap() == Claim::New);
    }
    assert_eq!(new, 1);
}

#[test]
fn a_full_disk_refuses_the_change_and_keeps_the_rest() {
    let home = tempfile::tempdir().unwrap();
    let messages = Messages::of(home.path());
    messages.change_blocking(|db| put(db, "before", "Kept")).unwrap();
    let full = messages.change_blocking(|db| {
        put(db, "small", "Goes with it")?;
        let pages: i64 = db.pragma_query_value(None, "page_count", |row| row.get(0))?;
        db.pragma_update_and_check(None, "max_page_count", pages + 2, |_| Ok(()))?;
        put(db, "large", &"x".repeat(100_000))
    });
    assert_eq!(full.unwrap_err().kind(), io::ErrorKind::StorageFull);
    assert_eq!(messages.read_blocking(ids).unwrap(), ["before"]);
    close(messages, home.path());
    let messages = Messages::of(home.path());
    messages.change_blocking(|db| put(db, "large", &"x".repeat(100_000))).unwrap();
    assert_eq!(messages.read_blocking(ids).unwrap(), ["before", "large"]);
    assert_eq!(beside(home.path()), [""; 0], "a full disk isn't damage");
}

#[test]
fn a_damaged_database_goes_on_with_what_can_still_be_read() {
    let home = tempfile::tempdir().unwrap();
    let messages = Messages::of(home.path());
    messages.change_blocking(|db| {
        for number in 0..400 {
            put(db, &format!("m{number:03}"), &"words ".repeat(100))?;
        }
        done::answer(db, "tool", "a", Some("asked"), &json!("Done."), 5, Made::Lately)
    }).unwrap();
    assert_eq!(messages.read_blocking(damaged).unwrap(), None);
    let path = close(messages, home.path());
    let whole = std::fs::read(&path).unwrap();
    // One page in the middle of the messages: those around it are still there.
    let mut bytes = whole.clone();
    let at = whole.windows(11).position(|some| some == b"m200waiting").unwrap() / 4096 * 4096;
    bytes[at..at + 4096].fill(7);
    std::fs::write(&path, &bytes).unwrap();

    let messages = Messages::of(home.path());
    let kept = messages.read_blocking(ids).unwrap();
    assert!(kept.len() > 380 && kept.len() < 400, "{} of 400", kept.len());
    assert_eq!((kept.first().unwrap().as_str(), kept.last().unwrap().as_str()), ("m000", "m399"));
    let answered = messages.read_blocking(|db| done::find(db, "tool", "a")).unwrap().unwrap();
    assert_eq!(answered.answer, Some(json!("Done.")));
    assert!(messages.read_blocking(damaged).unwrap().is_some(), "it says that something may be missing");
    let aside = beside(home.path());
    assert_eq!(aside.len(), 1);
    assert_eq!(std::fs::read(home.path().join("run").join(&aside[0]).join(FILE)).unwrap(), bytes);

    // Nothing of it can be read: it's still kept, in the earlier one's place, and it still says so.
    let path = close(messages, home.path());
    std::fs::write(&path, [7u8; 9000]).unwrap();
    let messages = Messages::of(home.path());
    messages.change_blocking(|db| put(db, "after", "Goes on")).unwrap();
    assert_eq!(messages.read_blocking(ids).unwrap(), ["after"]);
    assert!(messages.read_blocking(damaged).unwrap().is_some());
    let last = beside(home.path());
    assert_eq!(last.len(), 1);
    assert_ne!(last, aside);
}

#[test]
fn a_mended_one_takes_its_place_also_after_a_stop_in_between() {
    let home = tempfile::tempdir().unwrap();
    let messages = Messages::of(home.path());
    messages.change_blocking(|db| put(db, "a", "First")).unwrap();
    let folder = close(messages, home.path()).parent().unwrap().to_owned();
    std::fs::rename(&folder, folder.with_file_name("messages-mended")).unwrap();
    assert_eq!(Messages::of(home.path()).read_blocking(ids).unwrap(), ["a"]);
}

#[test]
fn a_newer_kuvos_database_is_left_as_it_is() {
    let home = tempfile::tempdir().unwrap();
    let messages = Messages::of(home.path());
    messages.change_blocking(|db| put(db, "a", "First")).unwrap();
    let path = close(messages, home.path());
    Connection::open(&path).unwrap().pragma_update(None, "user_version", 99).unwrap();
    let before = std::fs::read(&path).unwrap();
    let messages = Messages::of(home.path());
    assert!(messages.change_blocking(|db| put(db, "b", "Second")).is_err());
    assert!(messages.read_blocking(ids).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(beside(home.path()).is_empty());
}

#[test]
fn a_thing_is_begun_once_and_keeps_its_answer_across_a_restart() {
    let home = tempfile::tempdir().unwrap();
    let messages = Messages::of(home.path());
    let claim = |messages: &Messages, kind: &'static str, digest: &'static str| {
        messages.change_blocking(move |db| done::claim(db, kind, "a", Some(digest), Made::Lately)).unwrap()
    };
    assert_eq!(claim(&messages, "tool", "asked"), Claim::New);
    messages.change_blocking(|db| done::progress(db, "tool", "a", &json!({ "making": "w1" }))).unwrap();
    close(messages, home.path());

    let messages = Messages::of(home.path());
    let begun = Row { digest: Some("asked".into()), progress: Some(json!({ "making": "w1" })), ..Row::default() };
    assert_eq!(claim(&messages, "tool", "asked"), Claim::Known(begun));
    assert_eq!(claim(&messages, "tool", "something else"), Claim::Other);
    assert_eq!(claim(&messages, "answer", "asked"), Claim::New, "another kind's ID is its own");
    messages.change_blocking(|db| {
        done::answer(db, "tool", "a", Some("asked"), &json!("Done."), 5, Made::Lately)?;
        done::progress(db, "tool", "a", &json!("too late"))
    }).unwrap();
    let answered = Row { digest: Some("asked".into()), answer: Some(json!("Done.")), at: Some(5), ..Row::default() };
    assert_eq!(claim(&messages, "tool", "asked"), Claim::Known(answered.clone()));

    messages.change_blocking(|db| done::let_answer_go(db, "tool", "a")).unwrap();
    assert_eq!(claim(&messages, "tool", "asked"), Claim::Known(Row { answer: None, ..answered }));
    assert_eq!(claim(&messages, "tool", "something else"), Claim::Other);
    messages.change_blocking(|db| {
        done::answer(db, "tool", "b", None, &json!("Kept."), 7, Made::Lately)?;
        done::answer(db, "tool", "c", None, &json!("Gone."), 7, Made::Lately)?;
        done::claim(db, "tool", "d", None, Made::Lately)?;
        done::let_answer_go(db, "tool", "c")
    }).unwrap();
    assert_eq!(messages.read_blocking(|db| done::answers(db, "tool")).unwrap(), [("b".to_owned(), json!("Kept."))]);
    assert_eq!(messages.read_blocking(|db| done::find(db, "tool", "c")).unwrap(), Some(Row { at: Some(7), ..Row::default() }));
    messages.change_blocking(|db| done::forget(db, "tool", "a")).unwrap();
    assert_eq!(claim(&messages, "tool", "asked"), Claim::New);
}

const DAY: i64 = 86_400_000;
const HOUR: i64 = 3_600_000;

/// A row of each kind goes a month after it was begun, or answered where that was later. What it
/// was for is refused by its age from then on, so it's never done again.
#[test]
fn what_was_done_is_forgotten_only_once_its_too_old_to_be_done_again() {
    let home = tempfile::tempdir().unwrap();
    let messages = Messages::of(home.path());
    let now = kuvo_store::now_ms();
    let claim = |made: Made| messages.change_blocking(move |db| done::claim(db, "tool", "again", Some("asked"), made)).unwrap();
    assert_eq!(claim(Made::At(now - 31 * DAY)), Claim::Refused(age::TOO_OLD));
    assert_eq!(claim(Made::At(now + 2 * DAY)), Claim::Refused(age::AHEAD));
    assert_eq!(messages.read_blocking(|db| done::find(db, "tool", "again")).unwrap(), None, "nothing is begun");
    assert_eq!(claim(Made::At(now - 29 * DAY)), Claim::New);
    assert!(matches!(claim(Made::At(now - 31 * DAY)), Claim::Known(_)), "one that's still known gets its answer");

    messages.change_blocking(move |db| {
        for kind in ALL {
            assert_eq!(done::claim(db, kind, "begun", Some("asked"), Made::At(now))?, Claim::New);
            done::claim(db, kind, "answered late", Some("asked"), Made::At(now))?;
            done::answer(db, kind, "answered late", Some("asked"), &json!("Done."), now + 5 * DAY, Made::Lately)?;
            // (As ones from a beta's files are.)
            db.execute("INSERT INTO done (kind, id, digest, answer, at) VALUES (?1, 'old', 'asked', '1', ?2)", (kind, now - 40 * DAY))?;
        }
        db.execute("INSERT INTO done (kind, id, digest) VALUES ('tool', 'old and cut short', 'asked')", [])?;
        Ok(())
    }).unwrap();
    let left = |after: i64| messages.change_blocking(move |db| {
        done::end(db, now + after)?;
        Ok(db.query_row("SELECT count(*) FROM done", [], |row| row.get::<_, usize>(0))?)
    }).unwrap();
    // The IDs of these don't say when they were made, so they'd be taken as new.
    let stay = [done::TOOL, done::OWNER, done::VAULT];
    let for_good = stay.len() + 1;
    assert_eq!(left(0), 2 * ALL.len() + 1 + for_good, "a call from 40 days ago goes");
    assert_eq!(left(31 * DAY - 60_000), 2 * ALL.len() + 1 + for_good);
    assert_eq!(left(31 * DAY + 60_000), ALL.len() + for_good, "those answered later stay");
    assert_eq!(left(36 * DAY + 60_000), for_good);
    assert_eq!(left(4000 * DAY), for_good);
    for kind in stay {
        let old = messages.change_blocking(move |db| done::claim(db, kind, "old", Some("asked"), Made::Unknown)).unwrap();
        assert!(matches!(old, Claim::Known(Row { answer: None, at: Some(_), .. })), "{kind}: only its words went: {old:?}");
    }
}

const ALL: [&str; 8] = [done::TOOL, done::CALL, done::ANSWERED, done::TOLD, done::OWNER, done::VAULT, done::DRAFT, done::SEND];

fn mark(messages: &Messages, name: &'static str) -> i64 {
    messages.read_blocking(move |db| state(db, name)).unwrap().unwrap().parse().unwrap()
}

/// By a clock that runs ahead all looks old, and goes. What was done isn't done again once it's right.
#[test]
fn what_a_clock_that_ran_ahead_forgot_is_not_done_again_once_its_right() {
    let home = tempfile::tempdir().unwrap();
    let messages = Messages::of(home.path());
    let now = kuvo_store::now_ms();
    let claim = |kind: &'static str, id: &'static str, made: i64| {
        messages.change_blocking(move |db| done::claim(db, kind, id, Some("asked"), Made::At(made))).unwrap()
    };
    // In ordinary use, what a sweep forgets makes nothing be refused that isn't too old.
    messages.change_blocking(move |db| {
        db.execute("INSERT INTO done (kind, id, digest, ends) VALUES ('tool', 'a month ago', 'asked', ?1)", [now - 1])?;
        assert_eq!(done::end(db, now)?, 1);
        Ok(())
    }).unwrap();
    assert_eq!(claim("tool", "waited for long", now - 30 * DAY + 60_000), Claim::New);

    for kind in ALL {
        assert_eq!(claim(kind, "done", now - 5 * DAY), Claim::New);
    }
    messages.change_blocking(move |db| done::end(db, now + 40 * DAY)).unwrap();
    for kind in ALL {
        assert_eq!(messages.read_blocking(move |db| done::find(db, kind, "done")).unwrap(), None);
        assert_eq!(claim(kind, "done", now - 5 * DAY), Claim::Refused(age::LOST), "{kind}");
        assert_eq!(claim(kind, "asked since", kuvo_store::now_ms() + 1000), Claim::New, "{kind}");
    }
    assert!(mark(&messages, "forgotten") <= kuvo_store::now_ms());
}

/// An ID that doesn't say when it was made, like an earlier Kuvo's, is taken as new where it isn't
/// known, so its row never goes: however late it comes again, it isn't done twice.
#[test]
fn an_id_without_a_time_is_taken_as_new_once_and_known_for_good() {
    let home = tempfile::tempdir().unwrap();
    let messages = Messages::of(home.path());
    for id in ["0191e2f0-1c2d-4abc-8def-0123456789ab", "op-1"] {
        assert_eq!(Made::of(id), Made::Unknown);
        let claim = |asked: &'static str| messages.change_blocking(move |db| done::claim(db, "tool", id, Some(asked), Made::of(id))).unwrap();
        assert_eq!(claim("asked"), Claim::New);
        messages.change_blocking(move |db| {
            done::answer(db, "tool", id, Some("asked"), &json!("Done."), kuvo_store::now_ms(), Made::of(id))?;
            done::end(db, kuvo_store::now_ms() + 400 * DAY)
        }).unwrap();
        assert!(matches!(claim("asked"), Claim::Known(Row { answer: None, at: Some(_), .. })), "only its words went");
        assert_eq!(claim("something else"), Claim::Other);
    }
}

/// What a repair may have lost isn't done again: what was asked for before it. What doesn't say when
/// isn't either, for as long as it may still be asked again.
#[test]
fn after_a_repair_only_what_was_asked_for_since_is_new() {
    let home = tempfile::tempdir().unwrap();
    let messages = Messages::of(home.path());
    messages.change_blocking(|db| done::claim(db, "vault", "kept", Some("asked"), Made::Unknown)).unwrap();
    let path = close(messages, home.path());
    std::fs::write(&path, [7u8; 9000]).unwrap();
    let messages = Messages::of(home.path());
    let repaired = messages.read_blocking(damaged).unwrap().unwrap();
    let claim = |kind: &'static str, id: &'static str, made: Made| {
        messages.change_blocking(move |db| done::claim(db, kind, id, Some("asked"), made)).unwrap()
    };
    let repaired_ago = |ago: i64| messages.change_blocking(move |db| set_state(db, "damaged", &(kuvo_store::now_ms() - ago).to_string())).unwrap();
    for (kind, untimed) in [(done::TOOL, age::LOST_FOR_NOW), (done::VAULT, age::LOST_FOR_NOW), (done::OWNER, age::LOST)] {
        assert_eq!(claim(kind, "kept", Made::Unknown), Claim::Refused(untimed));
        assert_eq!(claim(kind, "kept", Made::At(repaired - DAY)), Claim::Refused(age::LOST));
        assert_eq!(claim(kind, "kept", Made::At(repaired - 31 * DAY)), Claim::Refused(age::TOO_OLD));
        assert_eq!(claim(kind, "kept", Made::At(repaired + 1)), Claim::New);
    }
    // An agent that runs since before an update goes on with its tools.
    repaired_ago(HOUR - 60_000);
    assert_eq!(claim(done::TOOL, "from before", Made::Unknown), Claim::Refused(age::LOST_FOR_NOW));
    repaired_ago(HOUR);
    for kind in [done::TOOL, done::VAULT] {
        assert_eq!(claim(kind, "from before", Made::Unknown), Claim::New);
    }
    assert_eq!(claim(done::OWNER, "from before", Made::Unknown), Claim::Refused(age::LOST));
    repaired_ago(31 * DAY);
    assert_eq!(claim(done::OWNER, "from before", Made::Unknown), Claim::New);
}

/// Repaired while the clock ran ahead: once it's right, what's asked for from then on is new.
#[test]
fn a_repair_by_a_clock_that_ran_ahead_holds_up_nothing_new() {
    let home = tempfile::tempdir().unwrap();
    let messages = Messages::of(home.path());
    let now = kuvo_store::now_ms();
    messages.change_blocking(move |db| set_state(db, "damaged", &(now + 60 * DAY).to_string())).unwrap();
    let claim = |id: &'static str, made: i64| messages.change_blocking(move |db| done::claim(db, "tool", id, Some("asked"), Made::At(made))).unwrap();
    assert_eq!(claim("before", now - DAY), Claim::Refused(age::LOST));
    assert_eq!(claim("since", kuvo_store::now_ms() + 1000), Claim::New);
    assert!((now..=kuvo_store::now_ms()).contains(&mark(&messages, "damaged")));
}

/// The marks of what the betas' files brought along aren't something done.
#[test]
fn a_database_from_before_rows_had_an_end_gets_it() {
    let home = tempfile::tempdir().unwrap();
    let messages = Messages::of(home.path());
    messages.change_blocking(|db| {
        done::answer(db, "tool", "a", Some("asked"), &json!("Done."), 5, Made::Lately)?;
        done::answer(db, "call", "b", Some("asked"), &json!("Done."), 5, Made::Lately)?;
        Ok(db.execute("INSERT INTO done (kind, id, at) VALUES ('old-files', 'run', 5)", []).map(drop)?)
    }).unwrap();
    let path = close(messages, home.path());
    Connection::open(&path).unwrap().execute_batch("ALTER TABLE done DROP COLUMN ends").unwrap();
    let messages = Messages::of(home.path());
    let known = messages.read_blocking(|db| done::find(db, "tool", "a")).unwrap().unwrap();
    assert_eq!(known.answer, Some(json!("Done.")));
    assert_eq!(messages.change_blocking(|db| done::end(db, kuvo_store::now_ms())).unwrap(), 1, "the call");
    let known = messages.read_blocking(|db| done::find(db, "tool", "a")).unwrap().unwrap();
    assert_eq!(known, Row { digest: Some("asked".into()), at: Some(5), ..Row::default() }, "its ID doesn't say when it was made");
    assert!(messages.read_blocking(|db| done::find(db, "old-files", "run")).unwrap().is_some());
}
