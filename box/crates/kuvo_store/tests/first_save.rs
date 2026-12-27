//! Kuvo is stopped while it saves the first thing in one of its databases, before every single write
//! and removal SQLite makes: its journal can stay beside the file. The databases, what reads them
//! and SQLite are real. Only the stops are made: a copy of the home at each of them.
#![cfg(all(unix, debug_assertions))]

use std::{fs, path::{Path, PathBuf}, time::{Duration, Instant}};

use kuvo_store::{attachment_changes, format, link, messages::{self, Messages, line}, session_seed, settings_store, sqlite, test_cuts::Cuts,
    vault_list::{self, At, VaultList}, vault_rows::{self, Change, Kind, Next, VaultRows}, wakes, work, work_queue};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use tempfile::TempDir;

const BUSY: Duration = Duration::from_secs(3);

fn put(file: &Path, text: &str) {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

fn journal(file: &Path) -> PathBuf {
    format!("{}-journal", file.display()).into()
}

fn version(file: &Path, flags: OpenFlags) -> rusqlite::Result<i64> {
    Connection::open_with_flags(file, flags)?.pragma_query_value(None, "user_version", |row| row.get(0))
}

/// Whether SQLite has to put it right with the journal beside it before anyone can read it.
fn cut_short(file: &Path) -> bool {
    version(file, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .is_err_and(|error| error.sqlite_error().is_some_and(|error| error.extended_code == rusqlite::ffi::SQLITE_READONLY_ROLLBACK))
}

fn cuts(home: &Path, save: impl FnOnce(&Path)) -> Vec<TempDir> {
    let cuts = Cuts::of(home);
    save(home);
    cuts.ended()
}

/// One of Kuvo's databases: how the first thing is saved in it, and whether it's there. `look` is
/// what reads it without the Kuvo that saves there, where something does.
struct Kept {
    file: fn(&Path) -> PathBuf,
    save: fn(&Path),
    look: Option<fn(&Path) -> bool>,
    has: fn(&Path) -> bool,
}

fn mentions(home: &Path, text: &str) -> bool {
    let mut found = false;
    attachment_changes::saved_payloads(home, |saved| found |= saved.contains(text)).unwrap();
    found
}

fn listed(home: &Path) -> bool {
    session_seed::read_authoritative(&home.join("run"), Some).unwrap().is_some_and(|list: Value| list["sessions"]["ses_a"].is_object())
}

const LINK: &str = r#"{"formatVersion":1,"keyNow":"key","setup":{"primary":"here"},"shared":{"names":{"sequence":1}}}"#;
const NOTE: &str = "kuvo-attachment:attachments/ab/first.png";

const EACH: &[(&str, Kept)] = &[
    ("setup", Kept {
        file: |home| home.join("run/setup.db"),
        save: |home| {
            let path = home.join(link::PATH);
            if !path.exists() {
                put(&path, LINK);
            }
            link::prepare(home).unwrap();
        },
        // (Its earlier file is complete, and counts until the database does.)
        look: Some(|home| {
            assert_eq!(link::read::<Value>(&home.join(link::PATH)).unwrap().unwrap(), serde_json::from_str::<Value>(LINK).unwrap());
            home.join("run/setup.head").exists()
        }),
        has: |home| home.join("run/setup.head").exists(),
    }),
    ("work queue", Kept {
        file: |home| home.join(work_queue::FILE),
        save: |home| work_queue::Database::of(home).write::<_, sqlite::Error>(|tables| tables.put_state("labels", &json!([NOTE]))).unwrap(),
        look: Some(|home| {
            mentions(home, NOTE);
            work_queue::read::<_, sqlite::Error>(home, |tables| tables.state("labels")).unwrap().flatten().is_some()
        }),
        has: |home| work_queue::Database::of(home).read::<_, sqlite::Error>(|tables| tables.state("labels")).unwrap().is_some(),
    }),
    ("wake-ups", Kept {
        file: |home| home.join(wakes::FILE),
        save: |home| wakes::Database::of(home).write::<_, sqlite::Error>(|tables| tables.put_state("first", "1")).unwrap(),
        look: Some(|home| {
            wakes::from_files::saved(home).unwrap();
            wakes::Database::saved::<_, sqlite::Error>(home, |tables| tables.state("first")).unwrap().flatten().is_some()
        }),
        has: |home| wakes::Database::of(home).read::<_, sqlite::Error>(|tables| tables.state("first")).unwrap().is_some(),
    }),
    ("messages", Kept {
        file: |home| home.join(messages::FOLDER).join(messages::FILE),
        save: |home| Messages::of(home).change_blocking(|db| line::set_whole(db, line::Of::Queue, "ses_a", Some("{}"))).unwrap(),
        look: Some(|home| {
            messages::read_in(home, line::any).unwrap();
            messages::read_in(home, |db| line::whole(db, line::Of::Queue, "ses_a")).unwrap().flatten().is_some()
        }),
        has: |home| Messages::of(home).read_blocking(|db| line::whole(db, line::Of::Queue, "ses_a")).unwrap().is_some(),
    }),
    ("session list", Kept {
        file: |home| home.join("run/lists/sessions-v2.sqlite"),
        save: |home| session_seed::Writer::open(&home.join("run")).unwrap()
            .update(&json!({}), [("ses_a".into(), Some("{}".into()))], true).unwrap(),
        look: Some(listed),
        has: listed,
    }),
    ("work", Kept {
        file: |home| home.join("run").join(work::FILE),
        save: |home| work::TOLD.change::<_, sqlite::Error>(&home.join("run"), |told| { *told = Some(json!({"ses_a": 1})); Ok(()) }).unwrap(),
        look: Some(|home| work::TOLD.read(&home.join("run")).unwrap().is_some()),
        has: |home| work::TOLD.read(&home.join("run")).unwrap().is_some(),
    }),
    ("group chats", Kept {
        file: |home| home.join("group_chats/group_chats-1.sqlite"),
        save: |home| {
            let file = home.join("group_chats/group_chats-1.sqlite");
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            let db = sqlite::open_wal(&file, BUSY, "group chats", &[|db| db.execute_batch(
                "CREATE TABLE chats(body TEXT); CREATE TABLE rows(body TEXT); CREATE TABLE mail(body TEXT)")]).unwrap();
            db.execute("INSERT INTO rows VALUES (?1)", [NOTE]).unwrap();
        },
        look: Some(|home| mentions(home, NOTE)),
        has: |home| mentions(home, NOTE),
    }),
    ("conversation", Kept {
        file: |home| home.join("agents/sessions/ses_a/messages-v1.sqlite"),
        save: |home| {
            let file = home.join("agents/sessions/ses_a/messages-v1.sqlite");
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            let db = sqlite::open_wal(&file, BUSY, "transcript", &[|db| db.execute_batch("CREATE TABLE message(body TEXT)")]).unwrap();
            db.execute("INSERT INTO message VALUES ('first')", []).unwrap();
        },
        look: Some(|home| {
            let file = home.join("agents/sessions/ses_a/messages-v1.sqlite");
            file.exists() && {
                let db = sqlite::open_agent_index(&file, BUSY).unwrap();
                let made: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0)).unwrap();
                made == 1 && db.prepare("SELECT 1 FROM message").unwrap().exists([]).unwrap()
            }
        }),
        has: |home| sqlite::open_agent_index(&home.join("agents/sessions/ses_a/messages-v1.sqlite"), BUSY).unwrap()
            .prepare("SELECT 1 FROM message").unwrap().exists([]).unwrap(),
    }),
    ("settings", Kept {
        file: |home| home.join(settings_store::FILE),
        save: |home| settings_store::change(home, settings_store::WORK, |work| Ok(work.insert("first".into(), json!(1)))).map(drop).unwrap(),
        look: None,
        has: |home| settings_store::read(home, settings_store::WORK).unwrap().contains_key("first"),
    }),
    ("vault", Kept {
        file: |home| home.join(vault_rows::FILE),
        save: |home| {
            let rows = VaultRows::of(home);
            if rows.head(Kind::Items).unwrap().is_none() {
                let change = Change::between(&[], vec![("v_1".into(), "{}".into())]);
                rows.commit(&[Next { kind: Kind::Items, before: None, number: 1, change: &change }], None, |_, _, _| "signed".into()).unwrap();
            }
        },
        look: None,
        has: |home| VaultRows::of(home).read(Kind::Items).unwrap().is_some_and(|kept| kept.rows.len() == 1),
    }),
    ("vault list", Kept {
        file: |home| vault_list::file(home, "setup"),
        save: |home| {
            let row = vault_list::Row { id: "v_1".into(), json: "{}".into() };
            fs::create_dir_all(home.join(vault_list::FOLDER)).unwrap();
            VaultList::open(home, "setup").unwrap().stage(&vault_list::Change { rows: vec![row], gone: vec![] }, At(1, 1)).unwrap();
        },
        look: None,
        has: |home| {
            fs::create_dir_all(home.join(vault_list::FOLDER)).unwrap();
            VaultList::open(home, "setup").unwrap().staged_rows().unwrap().len() == 1
        },
    }),
];

#[test]
fn stopped_anywhere_in_its_first_save_each_database_opens_and_goes_on() {
    for (name, kept) in EACH {
        let home = tempfile::tempdir().unwrap();
        let cuts = cuts(home.path(), kept.save);
        assert!((kept.has)(home.path()), "{name}");
        let mut half_way = 0;
        for (at, cut) in cuts.iter().enumerate() {
            let (cut, file) = (cut.path(), (kept.file)(cut.path()));
            half_way += usize::from(cut_short(&file));
            let there = kept.look.map(|look| look(cut));
            if let Some(there) = there {
                assert_eq!((kept.look.unwrap())(cut), there, "{name}, stop {at}: looked at again");
                assert!(!cut_short(&file), "{name}, stop {at}");
            }
            (kept.save)(cut);
            assert!((kept.has)(cut), "{name}, stop {at}: saved after it");
            assert!(!journal(&file).exists(), "{name}, stop {at}");
        }
        assert!(half_way > 0, "{name}: none of the {} stops left a journal to put right", cuts.len());
    }
}

/// A file as a newer Kuvo has it, stopped at each step of a change it made before SQLite's log was on.
fn newer(home: &Path) -> Vec<TempDir> {
    let file = home.join(work_queue::FILE);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let db = Connection::open(&file).unwrap();
    db.execute_batch("CREATE TABLE later(name TEXT); INSERT INTO later VALUES ('before'); PRAGMA user_version=99").unwrap();
    cuts(home, |_| db.execute_batch("BEGIN; UPDATE later SET name='after'; CREATE TABLE more(name TEXT); COMMIT").unwrap())
}

#[test]
fn a_newer_kuvos_file_is_refused_and_keeps_all_that_one_saved() {
    let home = tempfile::tempdir().unwrap();
    let cuts = newer(home.path());
    let mut half_way = 0;
    for cut in &cuts {
        let file = cut.path().join(work_queue::FILE);
        let was_cut = cut_short(&file);
        half_way += usize::from(was_cut);
        let before = fs::read(&file).unwrap();
        let refused = |error: sqlite::Error| assert!(matches!(error, sqlite::Error::Format(format::Error::Unsupported { .. })), "{error}");
        refused(work_queue::read(cut.path(), |tables| tables.state("labels")).unwrap_err());
        let put_right = fs::read(&file).unwrap();
        assert!(was_cut || put_right == before, "only what was cut short is put right");
        refused(work_queue::Database::of(cut.path()).read(|tables| tables.state("labels")).unwrap_err());
        assert_eq!(fs::read(&file).unwrap(), put_right);
        assert!(!journal(&file).exists() || !was_cut);
        let db = Connection::open(&file).unwrap();
        let name: String = db.query_row("SELECT name FROM later", [], |row| row.get(0)).unwrap();
        let more: bool = db.prepare("SELECT 1 FROM sqlite_master WHERE name='more'").unwrap().exists([]).unwrap();
        assert!(matches!((name.as_str(), more), ("before", false) | ("after", true)), "{name} {more}");
        assert_eq!(version(&file, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap(), 99);
    }
    assert!(half_way > 0);
}

/// (An account that may do anything can write any file: there's no such program there.)
#[test]
fn a_program_that_may_only_read_says_so_at_once_and_writes_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let cuts = cuts(home.path(), |home| work_queue::Database::of(home).write::<_, sqlite::Error>(|tables| tables.put_state("labels", &json!([]))).unwrap());
    for cut in cuts.iter().filter(|cut| cut_short(&cut.path().join(work_queue::FILE))) {
        let file = cut.path().join(work_queue::FILE);
        for file in [&file, &journal(&file)] {
            fs::set_permissions(file, fs::Permissions::from_mode(0o400)).unwrap();
        }
        if fs::OpenOptions::new().write(true).open(&file).is_ok() {
            return;
        }
        let before = (fs::read(&file).unwrap(), fs::read(journal(&file)).unwrap());
        let began = Instant::now();
        let error = work_queue::read::<_, sqlite::Error>(cut.path(), |tables| tables.state("labels")).unwrap_err();
        assert!(began.elapsed() < BUSY, "it waited for nothing");
        assert!(matches!(&error, sqlite::Error::Sql(error) if error.sqlite_error_code() == Some(rusqlite::ErrorCode::ReadOnly)), "{error}");
        assert_eq!((fs::read(&file).unwrap(), fs::read(journal(&file)).unwrap()), before);
    }
}

#[test]
fn what_another_is_still_saving_is_left_to_it() {
    let home = tempfile::tempdir().unwrap();
    // (Nothing here uses SQLite before its calls are watched.)
    let _watched = Cuts::of(home.path());
    let file = home.path().join(work_queue::FILE);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let making = Connection::open(&file).unwrap();
    // (With no room to keep them, its pages go to the file before it's saved.)
    making.execute_batch("CREATE TABLE before(name TEXT); PRAGMA cache_size=1; PRAGMA cache_spill=1; BEGIN IMMEDIATE; CREATE TABLE more(name TEXT)").unwrap();
    assert!(journal(&file).exists());
    let before = fs::read(journal(&file)).unwrap();
    assert!(work_queue::read::<_, sqlite::Error>(home.path(), |tables| tables.state("labels")).unwrap().is_none());
    assert_eq!(fs::read(journal(&file)).unwrap(), before);
    making.execute_batch("COMMIT").unwrap();
    assert!(making.prepare("SELECT 1 FROM more").is_ok());
}
