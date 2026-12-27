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

#[test]
fn a_changed_choice_keeps_the_other_choice_and_earlier_edits_in_place() {
    let root = fixture(false);
    let home = root.path();
    let file = home.join(PATH);
    let record = |n| {
        let mut link = change(1);
        let stable = json!({"value":"unchanged".repeat(500),"by":"A","at":3});
        let versions = (0..=n)
            .map(|i| {
                json!({
                    "revision":format!("revision-{i}"), "deleted":false,
                    "fields":{"stable":stable, "other":i}
                })
            })
            .collect::<Vec<_>>();
        let choices = json!({"sequence":n, "value":{"other":n,"stable":stable},
            "offlineEdits":{"versions":versions,"choices":[{"id":"unresolved","proposed":false}],
                "additions":{"legacy":{"keep":5}},"receipts":[{"answer":"saved"}],"unknown":4}});
        link["shared"]["setupChoices"] = choices.clone();
        let raw = format!(
            r#"{{ "body":{{ "replica":{{"setupChoices": {} }} }} }}"#,
            serde_json::to_string_pretty(&choices).unwrap()
        );
        link["setupReplica"] = json!({"d":BASE64.encode(raw),"s":n});
        link
    };
    let before = record(1);
    write(&file, &before).unwrap();
    let db = rusqlite::Connection::open(home.join(FILE)).unwrap();
    let contains = |table: &str, field: &str| {
        db.query_row(
            &format!(
                "SELECT count(*) FROM {table} WHERE instr(CAST({field} AS TEXT), 'unchanged')>0"
            ),
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
    };
    assert_eq!(
        contains("shared", "json"),
        0,
        "the changing header must not include the other choice"
    );
    assert_eq!(contains("choice", "json"), 1);
    assert_eq!(contains("edit", "json"), 0);
    // Fail the transaction if an unchanged row is even touched.
    for (table, field, kept) in [
        ("choice", "json", "unchanged"),
        ("edit", "json", "revision-0"),
        ("piece", "bytes", "revision-0"),
        ("piece", "bytes", "unchanged"),
    ] {
        for action in ["DELETE", "UPDATE"] {
            db.execute_batch(&format!("CREATE TRIGGER '{table}_{kept}_{action}' BEFORE {action} ON {table}
                WHEN instr(CAST(old.{field} AS TEXT), '{kept}')>0 BEGIN SELECT raise(ABORT,'rewrote unchanged data'); END;")).unwrap();
        }
    }
    let next = record(2);
    write(&file, &next).unwrap();
    let got = read::<Value>(&file).unwrap().unwrap();
    assert_eq!(got, next);
    assert_eq!(
        got["shared"]["setupChoices"].to_string(),
        next["shared"]["setupChoices"].to_string()
    );
}

#[test]
fn the_first_setup_schema_can_be_inspected_before_writing_a_choice() {
    let root = fixture(false);
    let home = root.path();
    let path = home.join(PATH);
    let db = rusqlite::Connection::open(home.join(FILE)).unwrap();
    db.execute_batch(
        "DROP TABLE choice; DROP TABLE edit; DROP TABLE separated; PRAGMA user_version=1",
    )
    .unwrap();
    assert_eq!(read::<Value>(&path).unwrap().unwrap(), change(1));
    let schema = || {
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap()
    };
    assert_eq!(schema(), 1);
    let mut next = change(2);
    next["shared"]["setupChoices"] = json!({"sequence":1,"value":{"feature":{"value":"yes"}}});
    write(&path, &next).unwrap();
    assert_eq!(schema(), 3);
    assert_eq!(read::<Value>(&path).unwrap().unwrap(), next);
    db.execute("DELETE FROM choice", []).unwrap();
    assert!(read::<Value>(&path).is_err());
}

#[test]
fn an_unfamiliar_choice_format_survives_an_edit_and_empty_maps_stay_empty() {
    let root = fixture(false);
    let path = root.path().join(PATH);
    let mut record = change(1);
    for value in [
        json!({"value":{}, "offlineEdits":{"versions":[{"fields":{}}]}}),
        json!({"value":{"new":true}, "offlineEdits":{"versions":[{"fields":[1,2]}]}}),
        json!({"value":{"new":true}, "offlineEdits":{"versions":[],"additions":{}}}),
        json!({"value":{}}),
    ] {
        record["shared"]["setupChoices"] = value;
        write(&path, &record).unwrap();
        assert_eq!(read::<Value>(&path).unwrap().unwrap(), record);
    }
}

fn damaged_import(state: bool) {
    for trial in [true, false] {
        for on_save in [true, false] {
            let root = fixture(trial);
            let home = root.path();
            let path = home.join(PATH);
            if state {
                let db = rusqlite::Connection::open(home.join(FILE)).unwrap();
                db.execute("UPDATE state SET revision=x'01'", []).unwrap();
            } else {
                fs::write(home.join(FILE), b"damaged mirror").unwrap();
            }
            let bytes = fs::read(home.join(FILE)).unwrap();
            let old = fs::read(&path).unwrap();
            let inspected = read::<Value>(&path);
            assert_eq!(fs::read(home.join(FILE)).unwrap(), bytes);
            let save = if on_save {
                write(&path, &change(2))
            } else {
                prepare(home)
            };
            if !trial {
                assert!(inspected.is_err());
                assert!(save.is_err());
                assert_eq!(fs::read(home.join(FILE)).unwrap(), bytes);
                assert_eq!(fs::read(&path).unwrap(), old);
                continue;
            }
            assert_eq!(inspected.unwrap().unwrap(), change(1));
            save.unwrap();
            let kept = fs::read_dir(home.join("run"))
                .unwrap()
                .flatten()
                .find(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with("setup-damaged-")
                })
                .unwrap();
            assert_eq!(fs::read(kept.path().join("setup.db")).unwrap(), bytes);
            let n = if on_save { 2 } else { 1 };
            assert_eq!(read::<Value>(&path).unwrap().unwrap(), change(n));
            assert_eq!(
                rusqlite::Connection::open(home.join(FILE))
                    .unwrap()
                    .query_row("SELECT confirmed FROM state", [], |row| row
                        .get::<_, bool>(0))
                    .unwrap(),
                false
            );
            fs::remove_file(home.join("run/test-storage-trial")).unwrap();
            prepare(home).unwrap();
            assert_eq!(read::<Value>(&path).unwrap().unwrap(), change(n));
        }
    }
}

#[test]
fn a_damaged_trial_file_is_kept_and_rebuilt() {
    damaged_import(false);
}

#[test]
fn a_damaged_trial_state_is_kept_and_rebuilt() {
    damaged_import(true);
}

#[test]
fn offline_versions_and_open_conflicts_survive_unrelated_edits_without_rewrites() {
    let root = fixture(false);
    let home = root.path();
    let path = home.join(PATH);
    let make = |n: usize| {
        let mut record = change(1);
        let labels = json!({
            "sequence":n,"value":{"labels":[]},
            "offlineEdits":{
                "versions":(0..n).map(|i| json!({"revision":format!("kept-revision-{i}"),
                    "fields":{"title":"kept-title".repeat(180),"flag":i},"deleted":false})).collect::<Vec<_>>(),
                "choices":[{"id":"waiting","proposed":"kept-proposal","field":"title"}],
                "receipts":[{"decision":"kept-answer"}],"additions":{"seed":"kept-seed"}
            }
        });
        record["shared"]["queueLabels"] = labels;
        record["shared"]["setupChoices"] = json!({"sequence":1,"value":{"status":false},
           "offlineEdits":{"versions":[{"fields":{"status":false},"revision":"settings-base","deleted":false}]}});
        let raw = serde_json::to_vec(&json!({"body":{"replica":record["shared"]}})).unwrap();
        record["setupReplica"] = json!({"d":BASE64.encode(raw),"s":n});
        record
    };
    write(&path, &make(2)).unwrap();
    let db = rusqlite::Connection::open(home.join(FILE)).unwrap();
    // An append must not rewrite the base, the proposal that still needs
    // an answer, or either one's original signed bytes.
    for (table, column) in [
        ("shared", "json"),
        ("choice", "json"),
        ("edit", "json"),
        ("piece", "bytes"),
    ] {
        for action in ["DELETE", "UPDATE"] {
            db.execute_batch(&format!("CREATE TRIGGER {table}_{action} BEFORE {action} ON {table}
                WHEN instr(CAST(old.{column} AS TEXT), 'kept-')>0 BEGIN SELECT raise(ABORT,'rewrote history'); END;")).unwrap();
        }
    }
    let next = make(3);
    write(&path, &next).unwrap();
    drop(db);
    assert_eq!(read::<Value>(&path).unwrap().unwrap(), next);
}

#[test]
fn a_setup_saved_with_only_its_choices_separated_opens_and_changes() {
    let root = fixture(false);
    let home = root.path();
    let path = home.join(PATH);
    let versions = |name: &str| {
        json!({"versions":[{"revision":format!("{name}-1"),"fields":{"one":name},"deleted":false}],
            "choices":[{"id":format!("{name}-open"),"field":"one"}],"receipts":[],"additions":{}})
    };
    let mut record = change(1);
    record["shared"]["setupChoices"] =
        json!({"sequence":1,"value":{"one":"now"},"offlineEdits":versions("choice")});
    write(&path, &record).unwrap();
    database::as_schema_2(home);
    let version = || {
        rusqlite::Connection::open(home.join(FILE))
            .unwrap()
            .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap()
    };
    assert_eq!(read::<Value>(&path).unwrap().unwrap(), record);
    assert_eq!(version(), 2, "a look doesn't change it");
    record["shared"]["queueLabels"] =
        json!({"sequence":1,"value":{"labels":[]},"offlineEdits":versions("label")});
    write(&path, &record).unwrap();
    assert_eq!(version(), 3);
    assert_eq!(read::<Value>(&path).unwrap().unwrap(), record);
}
