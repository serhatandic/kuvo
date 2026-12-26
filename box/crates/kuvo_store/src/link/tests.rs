use super::*;
use crate::files;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use serde_json::json;
#[cfg(debug_assertions)]
use std::process::Command;
use std::{env, fs};

fn change(n: usize) -> Value {
    json!({
        "formatVersion": 1, "keyNow": format!("key{n}"),
        "setup":{"primary":format!("computer{n}")},
        "leadership":{n.to_string():{"proof":n}},
        "shared":{"names":{"sequence":n},"future":{"unread":true}},
        "sharedOutcomes":{"first":{"future":n}},
        "later":[1,2,3]
    })
}

fn fixture(trial: bool) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let home = root.path();
    fs::create_dir(home.join("run")).unwrap();
    if trial {
        fs::write(home.join("run/test-storage-trial"), []).unwrap();
    }
    fs::write(home.join(PATH), change(1).to_string()).unwrap();
    prepare(home).unwrap();
    root
}

pub(super) fn cut(point: &str) {
    if env::var("KUVO_LINK_CUT").as_deref() == Ok(point) {
        std::process::exit(91);
    }
}

#[cfg(debug_assertions)]
#[test]
fn a_killed_writer_leaves_one_whole_setup() {
    if let Some(home) = env::var_os("KUVO_TEST_LINK_WRITER") {
        write(&Path::new(&home).join(PATH), &change(2)).unwrap();
        panic!("the writer missed the cut");
    }
    for trial in [false, true] {
        let steps: &[&str] = if trial {
            &["earlier", "before-commit", "after-commit"]
        } else {
            &["before-commit", "after-commit", "receipt", "projection"]
        };
        for step in steps {
            let root = fixture(trial);
            let home = root.path();
            let result = Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "link::tests::a_killed_writer_leaves_one_whole_setup",
                ])
                .env("KUVO_TEST_LINK_WRITER", home)
                .env("KUVO_LINK_CUT", step)
                .env("KUVO_TEST_DATABASE_STOP", format!("setup.db:{step}:0"))
                .output()
                .unwrap();
            if step.ends_with("commit") {
                #[cfg(unix)]
                assert!(
                    std::os::unix::process::ExitStatusExt::signal(&result.status).is_some(),
                    "{result:?}"
                );
                #[cfg(not(unix))]
                assert!(
                    !result.status.success() && result.status.code() != Some(101),
                    "{result:?}"
                );
            } else {
                assert_eq!(result.status.code(), Some(91), "{result:?}");
            }
            let expected = change(if !trial && *step == "before-commit" {
                1
            } else {
                2
            });
            prepare(home).unwrap();
            assert_eq!(
                read::<Value>(&home.join(PATH)).unwrap().unwrap(),
                expected,
                "{trial} {step}"
            );
            let small: Value = files::read_json(&home.join(PATH)).unwrap().unwrap();
            assert_eq!(small["keyNow"], expected["keyNow"]);
            assert_eq!(small["formatVersion"], if trial { 1 } else { 2 });
        }
    }
}

#[test]
fn a_full_disk_leaves_the_database_or_the_trial_file_in_charge() {
    for trial in [false, true] {
        let root = fixture(trial);
        let home = root.path();
        let db = Database::of(home);
        db.read::<_, crate::sqlite::Error>(|db| {
            let pages: i64 = db.query_row("PRAGMA page_count", [], |r| r.get(0))?;
            db.pragma_update(None, "max_page_count", pages)?;
            Ok(())
        })
        .unwrap();
        let mut next = change(2);
        next["shared"]["more"] = json!("w".repeat(500_000));
        let result = write(&home.join(PATH), &next);
        if trial {
            result.unwrap();
        } else {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::StorageFull);
        }
        drop(db);
        prepare(home).unwrap();
        let got = read::<Value>(&home.join(PATH)).unwrap().unwrap();
        assert!(got == if trial { next } else { change(1) });
    }
}

#[test]
fn a_new_signature_reuses_every_unchanged_signed_piece() {
    let root = fixture(false);
    let home = root.path();
    let path = home.join(PATH);
    let mut next = change(1);
    let replica = |n| json!({"d":BASE64.encode(format!(r#"{{ "v":1, "n":{n}, "body":{{ "replica":{{"a":{{ "n":{n} }}, "b":42}}, "outcomes":{{"x": "kept", "y":null}} }} }}"#)), "s":format!("signature{n}")});
    let pieces = || {
        Database::saved::<_, crate::sqlite::Error>(home, |db| {
            let mut query = db.prepare("SELECT id FROM piece ORDER BY id")?;
            Ok(query
                .query_map([], |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .unwrap()
        .unwrap()
    };
    next["setupReplica"] = replica(1);
    write(&path, &next).unwrap();
    let first = pieces();
    assert_eq!(first.len(), 6);
    let small = files::file_stamp(&path).unwrap();
    next["setupReplica"] = replica(2);
    write(&path, &next).unwrap();
    let second = pieces();
    assert_eq!(first[2..], second[..4]);
    assert_eq!(second.len(), 6);
    assert_eq!(small, files::file_stamp(&path).unwrap());
    assert_eq!(read::<Value>(&path).unwrap().unwrap(), next);
    let db = rusqlite::Connection::open(home.join(FILE)).unwrap();
    db.execute("DELETE FROM piece WHERE id=?1", [second[0]])
        .unwrap();
    next.as_object_mut().unwrap().shift_remove("setupReplica");
    assert_eq!(read::<Value>(&path).unwrap().unwrap(), next);
}

#[cfg(unix)]
#[test]
fn losing_power_between_saved_names_or_in_any_wal_frame_never_splits_a_setup() {
    for trial in [false, true] {
        let root = fixture(trial);
        let home = root.path().canonicalize().unwrap();
        let before = fs::read(home.join(PATH)).unwrap();
        let head = fs::read(home.join(RECEIPT)).ok();
        let writer = Database::of(&home);
        let steps = files::power::record(|| write(&home.join(PATH), &change(2)).unwrap());
        for (file, old) in [(PATH, Some(before.clone())), (RECEIPT, head.clone())] {
            let path = home.join(file);
            let after = fs::read(&path).ok();
            if after != old {
                files::power::check(&steps, &path, old.as_deref(), after.as_deref()).unwrap();
            }
        }
        let wal = fs::read(home.join(format!("{FILE}-wal"))).unwrap();
        let size = u32::from_be_bytes(wal[8..12].try_into().unwrap()) as usize + 24;
        assert!(wal.len() > 32 + size);
        for at in (32..=wal.len())
            .step_by(size)
            .flat_map(|end| [end - 1, end])
        {
            let cut = tempfile::tempdir().unwrap();
            let to = cut.path();
            fs::create_dir(to.join("run")).unwrap();
            if trial {
                fs::write(to.join("run/test-storage-trial"), []).unwrap();
                fs::copy(home.join(PATH), to.join(PATH)).unwrap();
            } else {
                fs::write(to.join(PATH), &before).unwrap();
                fs::write(to.join(RECEIPT), head.as_ref().unwrap()).unwrap();
            }
            fs::copy(home.join(FILE), to.join(FILE)).unwrap();
            fs::write(to.join(format!("{FILE}-wal")), &wal[..at]).unwrap();
            prepare(to).unwrap();
            let expected = if trial || at == wal.len() { 2 } else { 1 };
            assert_eq!(
                read::<Value>(&to.join(PATH)).unwrap().unwrap(),
                change(expected),
                "{trial} {at}"
            );
        }
        drop(writer);
    }
}

#[test]
fn a_partly_restored_home_isnt_an_empty_home() {
    for name in [FILE, RECEIPT, "run/setup.db-wal", "run/setup.db-shm"] {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        fs::create_dir(home.join("run")).unwrap();
        fs::write(home.join(name), []).unwrap();
        assert!(read::<Value>(&home.join(PATH)).is_err(), "{name}");
        assert!(write(&home.join(PATH), &change(1)).is_err(), "{name}");
        assert!(!home.join(PATH).exists());
    }
}

#[test]
fn a_failed_publication_is_repaired_before_another_change_is_saved() {
    let root = fixture(false);
    let home = root.path();
    let path = home.join(PATH);
    // A full or unavailable volume can let the commit through, but fail
    // when the selection file is replaced. Leave the committed keys alone.
    let original = fs::read(&path).unwrap();
    let next = change(2);
    let kept = Database::of(home);
    let db = home.join(RECEIPT);
    let old = fs::read(&db).unwrap();
    write(&path, &next).unwrap();
    fs::write(&db, old).unwrap();
    fs::write(&path, original).unwrap();
    assert_eq!(read::<Value>(&path).unwrap().unwrap(), next);
    repair(home).unwrap();
    let small: Value = files::read_json(&path).unwrap().unwrap();
    assert_eq!(small["keyNow"], next["keyNow"]);
    write(&path, &change(3)).unwrap();
    drop(kept);
    assert_eq!(read::<Value>(&path).unwrap().unwrap(), change(3));
}

#[test]
fn a_full_disk_at_each_file_publication_keeps_the_whole_authoritative_change() {
    for (trial, file) in [(true, PATH), (false, RECEIPT), (false, PATH)] {
        for step in ["file", "rename"] {
            let root = fixture(trial);
            let home = root.path();
            files::fail_next(step, &home.join(file), io::ErrorKind::StorageFull);
            let result = merge(&home.join(PATH), &change(1), &change(2), false, |_| {});
            if trial {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::StorageFull);
            } else {
                let saved = result.unwrap();
                assert_eq!(saved, change(2));
                assert_eq!(
                    merge(&home.join(PATH), &saved, &change(3), false, |_| {}).unwrap(),
                    change(3)
                );
            }
            let expected = change(if trial { 1 } else { 3 });
            prepare(home).unwrap();
            assert_eq!(read::<Value>(&home.join(PATH)).unwrap().unwrap(), expected);
            let small: Value = files::read_json(&home.join(PATH)).unwrap().unwrap();
            assert_eq!(small["keyNow"], expected["keyNow"]);
        }
    }
}

#[test]
fn rebuilding_a_damaged_mirror_requires_the_earlier_file_and_no_confirmation() {
    for trial in [true, false] {
        let root = fixture(trial);
        let home = root.path();
        let path = home.join(PATH);
        let full = change(1).to_string();
        let db = rusqlite::Connection::open(home.join(FILE)).unwrap();
        db.execute("DELETE FROM shared", []).unwrap();
        for bad in ["{}", r#"{"formatVersion":2}"#] {
            fs::write(&path, bad).unwrap();
            assert!(prepare(home).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), bad);
        }
        fs::write(&path, &full).unwrap();
        if trial {
            prepare(home).unwrap();
            assert_eq!(read::<Value>(&path).unwrap().unwrap(), change(1));
        } else {
            assert!(prepare(home).is_err());
            assert!(read::<Value>(&path).is_err());
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), full);
    }
}
