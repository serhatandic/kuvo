//! Real files, subprocess-owned locks, and SQLite connections in scratch homes.

use kuvo_store::{
    declarations::{Backup, Conflict, DATA_DECLARATIONS, Owner, Restore, data},
    files,
    format::{self, Error as VersionError, ObjectFormat},
    home::Home,
    layout::{self, Layout},
    locks::{OwnedLock, file_lock, file_lock_within, try_file_lock, try_shared_file_lock},
    sqlite,
};
use serde_json::json;
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read},
    process::{Child, Command, Stdio},
    time::Duration,
};

const WAIT: Duration = Duration::from_secs(2);
const EXAMPLE: ObjectFormat = ObjectFormat::additive("example");

#[test]
fn format_steps_start_at_the_decoded_version_and_refuse_explicit_invalid_and_future_values() {
    let steps: [fn(i32) -> Result<i32, VersionError>; 2] = [|n| Ok(n + 2), |n| Ok(n * 3)];
    for (version, input) in [(None, 1), (Some(json!(1)), 3), (Some(json!(2.0)), 9)] {
        assert_eq!(
            format::upgrade("example", version.as_ref(), input, &steps).unwrap(),
            9
        );
    }
    for value in [
        json!(3),
        json!(-1),
        json!(1.5),
        json!("1"),
        json!(null),
        json!(9007199254740992_u64),
    ] {
        let result = format::upgrade("example", Some(&value), 0, &steps);
        assert!(matches!(
            result,
            Err(VersionError::Unsupported { current: 2, .. })
        ));
    }
}

#[test]
fn reading_a_versioned_record_keeps_extensions_and_preserves_unreadable_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("record");
    assert_eq!(EXAMPLE.read(&path).unwrap(), None);
    let old = json!({"name": "original", "extension": {"data":[1, 2]}});
    files::write_atomic(&path, old.to_string().as_bytes()).unwrap();
    let mut record = EXAMPLE.read(&path).unwrap().unwrap();
    assert_eq!(record.version, 0);
    assert_eq!(record.fields, *old.as_object().unwrap());
    record.fields.insert("enabled".into(), json!(true));
    assert_eq!(fs::read_to_string(&path).unwrap(), old.to_string());
    let encoded = EXAMPLE.encode(record.fields.clone());
    assert_eq!(encoded["formatVersion"], 1);
    assert_eq!(
        EXAMPLE.decode(encoded).unwrap(),
        format::Object {
            version: 1,
            fields: record.fields
        }
    );

    let reader = ObjectFormat {
        family: "example",
        current: 2,
    };
    let seen = reader
        .decode(json!({"formatVersion": 1, "content": "kept"}))
        .unwrap();
    assert_eq!(seen.version, 1);
    assert_eq!(seen.fields["content"], "kept");
    for (bytes, future) in [("{", false), ("[]", false), ("{\"formatVersion\":3}", true)] {
        fs::write(&path, bytes).unwrap();
        let result = reader.read(&path);
        assert!(matches!(result, Err(VersionError::Unsupported { .. })) == future);
        assert!(future || matches!(result, Err(VersionError::Unreadable { .. })));
        assert_eq!(fs::read_to_string(&path).unwrap(), bytes);
    }
}

#[test]
fn list_headers_and_receipt_fallback_keep_their_legacy_rules() {
    let records = vec![json!({"id": "kept"})];
    assert_eq!(
        format::read_additive_list("accounts", json!(records)).unwrap(),
        records
    );
    assert_eq!(
        format::read_additive_list(
            "accounts",
            json!(format::write_additive_list(records.clone()))
        )
        .unwrap(),
        records
    );
    assert!(
        format::read_additive_list("accounts", json!([{"formatVersion": 2}, {"id":"kept"}]))
            .is_err()
    );
    assert_eq!(
        format::token_payload("add/1.payload", "add/", 1).unwrap(),
        Some("payload")
    );
    assert_eq!(
        format::token_payload("pair/1.payload", "add/", 1).unwrap(),
        None
    );
    assert!(format::token_payload("add/2.payload", "add/", 1).is_err());

    let temp = tempfile::tempdir().unwrap();
    let uploads = temp.path().join("uploads");
    let current = temp.path().join("bin/.installed.json");
    files::write_atomic(&uploads.join("installed.json"), br#"{"name":"legacy"}"#).unwrap();
    assert_eq!(
        format::read_installed(&uploads).unwrap().unwrap().fields["name"],
        "legacy"
    );
    files::write_atomic(&current, br#"{"formatVersion":1,"name":"current"}"#).unwrap();
    assert_eq!(
        format::read_installed(&uploads).unwrap().unwrap().fields["name"],
        "current"
    );
    files::write_atomic(&current, br#"{"formatVersion":2}"#).unwrap();
    assert!(matches!(
        format::read_installed(&uploads),
        Err(VersionError::Unsupported { .. })
    ));
}

#[test]
fn layout_23_opens_in_place_and_only_an_empty_home_can_initialize() {
    let temp = tempfile::tempdir().unwrap();
    let home = Home::new(temp.path().join("new")).unwrap();
    layout::open(&home).unwrap();
    let marker = home.root().join(layout::FILE);
    assert_eq!(fs::read(&marker).unwrap(), b"{\"version\":23}\n");
    let stamp = fs::metadata(&marker).unwrap().modified().unwrap();
    layout::open(&home).unwrap();
    assert_eq!(fs::metadata(marker).unwrap().modified().unwrap(), stamp);
    assert_eq!(layout::backup_version(&home).unwrap(), 23);
    assert_eq!(fs::read_dir(home.root()).unwrap().count(), 1);

    let legacy = Home::new(temp.path().join("old")).unwrap();
    files::write_atomic(&legacy.run().join("queues.json"), b"{}").unwrap();
    assert!(matches!(
        layout::open(&legacy),
        Err(layout::Error::MoveRequired { version: 0 })
    ));
    assert_eq!(layout::backup_version(&legacy).unwrap(), 0);
    assert!(!legacy.root().join(layout::FILE).exists());
}

#[test]
fn an_existing_layout_routes_to_the_move_or_refuses_without_writing() {
    let temp = tempfile::tempdir().unwrap();
    let home = Home::new(temp.path().to_owned()).unwrap();
    let marker = home.root().join(layout::FILE);
    for (input, expected) in [
        (r#"{"version":9}"#, Some(Layout::Older { version: 9 })),
        (
            r#"{"version":22,"upgradingTo":23}"#,
            Some(Layout::Interrupted {
                version: 22,
                upgrading_to: 23,
            }),
        ),
        (r#"{"version":23,"upgradingTo":24}"#, None),
        (r#"{"version":21,"upgradingTo":23}"#, None),
        (r#"{"version":24}"#, None),
        (r#"{"version":-1}"#, None),
        (r#"{"version":"23"}"#, None),
        (r#"{"version":23,"upgradingTo":null}"#, None),
        ("{", None),
    ] {
        fs::write(&marker, input).unwrap();
        assert_eq!(layout::inspect(&home).ok(), expected, "{input}");
        assert!(layout::open(&home).is_err());
        assert_eq!(fs::read_to_string(&marker).unwrap(), input);
        assert_eq!(fs::read_dir(home.root()).unwrap().count(), 1);
    }
    fs::write(&marker, r#"{"version":22,"upgradingTo":23}"#).unwrap();
    assert!(matches!(
        layout::backup_version(&home),
        Err(layout::Error::ResumeMove {
            version: 22,
            upgrading_to: 23
        })
    ));
    layout::publish(&home).unwrap();
    assert_eq!(layout::inspect(&home).unwrap(), Layout::Current);
}

#[test]
fn write_new_cannot_clobber_an_already_published_key() {
    let temp = tempfile::tempdir().unwrap();
    let run = temp.path().join("home/run");
    let key = run.join("socket.key");
    files::write_new(&key, b"first\n").unwrap();
    assert_eq!(
        files::write_new(&key, b"second\n").unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(&key).unwrap(), b"first\n");
    assert_eq!(fs::read_dir(run).unwrap().count(), 1);
}

#[test]
fn atomic_batch_drafts_leave_the_snapshot_unchanged_until_publication() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    let folder = root.join("items");
    fs::create_dir(&folder).unwrap();
    let item = folder.join("item.json");
    fs::write(&item, b"old").unwrap();
    let stamp = files::file_stamp(&folder).unwrap();
    let prepare = || files::PreparedBatch::new(root, &folder, vec![(item.clone(), b"new".to_vec())]).unwrap();
    let first = prepare();
    assert_eq!(fs::read(&item).unwrap(), b"old");
    assert_eq!(files::file_stamp(&folder).unwrap(), stamp);
    drop(first);
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
    prepare().publish(|path| assert_eq!(path, item)).unwrap();
    assert_eq!(fs::read(&item).unwrap(), b"new");
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn atomic_write_replaces_a_link_and_keeps_temporary_and_secret_files_private() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("target");
    let file = temp.path().join("any").join("record");
    fs::write(&target, b"target").unwrap();
    files::write_atomic(&file, b"old").unwrap();
    let run = file.parent().unwrap();
    assert_eq!(
        fs::metadata(run).unwrap().permissions().mode() & 0o777,
        0o700
    );
    fs::set_permissions(run, fs::Permissions::from_mode(0o755)).unwrap();
    fs::remove_file(&file).unwrap();
    symlink(&target, &file).unwrap();
    files::write_secret(&file, b"new").unwrap();
    assert!(!fs::symlink_metadata(&file).unwrap().is_symlink());
    assert_eq!(
        fs::metadata(run).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(fs::read(&file).unwrap(), b"new");
    assert_eq!(fs::read(&target).unwrap(), b"target");
    assert_eq!(fs::read_dir(run).unwrap().count(), 1);
}

#[test]
fn held_reader_keeps_old_bytes_while_fresh_opens_see_the_replacement() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("record");
    files::write_atomic(&file, b"old").unwrap();
    let mut reader = Probe::start("share", &file);
    assert_eq!(reader.line(), "ready");
    files::write_atomic(&file, b"new").unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"new");
    reader.child.stdin.take();
    assert_eq!(reader.line(), "old");
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
}

#[cfg(windows)]
#[test]
fn replacement_refuses_a_process_without_delete_sharing_and_leaves_old_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("record");
    files::write_atomic(&file, b"old").unwrap();
    let mut reader = Probe::start("deny", &file);
    assert_eq!(reader.line(), "ready");
    let result = files::write_atomic(&file, b"new");
    assert!(result.is_err(), "a non-share-delete reader was bypassed");
    assert_eq!(fs::read(&file).unwrap(), b"old");
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    reader.child.stdin.take();
    assert_eq!(reader.line(), "old");
    reader.finish();
    files::write_atomic(&file, b"new").unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"new");
}

#[test]
fn transcript_retirement_drains_its_readers_and_excludes_later_ones() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("ses_reads");
    fs::create_dir(&folder).unwrap();
    let database = folder.join("messages-v1.sqlite");
    {
        let db = rusqlite::Connection::open(&database).unwrap();
        db.execute_batch("CREATE TABLE message(body TEXT); INSERT INTO message VALUES ('kept');")
            .unwrap();
    }
    let guard = sqlite::open_agent_index(&database, WAIT).unwrap();
    let lease = temp.path().join(".transcript-readers/ses_reads");
    assert!(
        try_file_lock(&lease).is_err(),
        "the database outlived its read lease"
    );
    let (started, wait_started) = std::sync::mpsc::channel();
    let (finished, wait_finished) = std::sync::mpsc::channel();
    let retiring = folder.clone();
    let worker = std::thread::spawn(move || {
        started.send(()).unwrap();
        finished
            .send(sqlite::retire_agent_session(&retiring))
            .unwrap();
    });
    wait_started.recv_timeout(WAIT).unwrap();
    assert!(
        wait_finished
            .recv_timeout(Duration::from_millis(100))
            .is_err()
    );
    assert_eq!(
        guard
            .query_row("SELECT body FROM message", [], |row| row
                .get::<_, String>(0))
            .unwrap(),
        "kept"
    );
    drop(guard);
    wait_finished.recv_timeout(WAIT).unwrap().unwrap();
    worker.join().unwrap();
    assert!(!folder.exists());
    fs::create_dir(&folder).unwrap();
    let _retiring = try_file_lock(&lease).unwrap();
    assert!(matches!(
        sqlite::open_agent_index(&database, WAIT),
        Err(sqlite::Error::Retiring(_))
    ));
}

/// A closed conversation with one message, and what SQLite has beside it now.
fn conversation(folder: &std::path::Path) -> std::path::PathBuf {
    fs::create_dir_all(folder).unwrap();
    let database = folder.join("messages-v1.sqlite");
    let db = sqlite::open_wal(&database, WAIT, "transcript", &[|db| {
        db.execute_batch("CREATE TABLE message(body TEXT); INSERT INTO message VALUES ('first');")
    }]).unwrap();
    drop(db);
    database
}
fn beside(database: &std::path::Path) -> Vec<(String, u64)> {
    let mut found: Vec<_> = fs::read_dir(database.parent().unwrap()).unwrap().map(|entry| entry.unwrap())
        .filter(|entry| entry.path() != database)
        .map(|entry| (entry.file_name().into_string().unwrap(), entry.metadata().unwrap().len()))
        .collect();
    found.sort();
    found
}
fn messages(db: &rusqlite::Connection) -> String {
    db.query_row("SELECT group_concat(body, '/') FROM message", [], |row| row.get(0)).unwrap()
}

#[test]
fn reading_a_closed_conversation_leaves_nothing_beside_it() {
    let temp = tempfile::tempdir().unwrap();
    let database = conversation(&temp.path().join("ses_read"));
    assert_eq!(beside(&database), [], "its writer closed it");
    let bytes = fs::read(&database).unwrap();
    for _ in 0..3 {
        let first = sqlite::open_agent_index(&database, WAIT).unwrap();
        let second = sqlite::open_agent_index(&database, WAIT).unwrap();
        assert_eq!((messages(&first), messages(&second)), ("first".into(), "first".into()));
        assert!(first.execute("INSERT INTO message VALUES ('a reader')", []).is_err(), "a reader wrote");
        drop(first);
        assert_eq!(messages(&second), "first");
    }
    assert_eq!(beside(&database), []);
    assert_eq!(fs::read(&database).unwrap(), bytes);
}

// The writer closes while someone still reads, or is killed: what it saved is only in the log. The
// last reader to close puts it in the database, which stays as old as what was last written.
#[test]
fn the_last_reader_folds_in_a_log_its_writer_couldnt() {
    let temp = tempfile::tempdir().unwrap();
    let long_ago = std::time::SystemTime::now() - Duration::from_secs(20 * 24 * 60 * 60);
    for killed in [false, true] {
        let database = conversation(&temp.path().join(format!("ses_{killed}")));
        let reader = (!killed).then(|| {
            let reader = sqlite::open_agent_index(&database, WAIT).unwrap();
            assert_eq!(messages(&reader), "first");
            reader
        });
        let writer = sqlite::open_wal(&database, WAIT, "transcript", &[|_| Ok(())]).unwrap();
        writer.execute("INSERT INTO message VALUES ('second')", []).unwrap();
        writer.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, killed).unwrap();
        drop(writer);
        let log = beside(&database).into_iter().find(|(name, _)| name.ends_with("-wal")).unwrap();
        assert!(log.1 > 0, "{killed}: {log:?}");
        for name in ["messages-v1.sqlite", "messages-v1.sqlite-wal"] {
            kuvo_os::files::set_modified(&database.with_file_name(name), long_ago).unwrap();
        }
        let last = sqlite::open_agent_index(&database, WAIT).unwrap();
        drop(reader);
        assert_eq!(messages(&last), "first/second");
        drop(last);
        assert_eq!(beside(&database), [], "{killed}");
        let kept = fs::metadata(&database).unwrap().modified().unwrap();
        assert!(kept.duration_since(long_ago).unwrap_or_default() < Duration::from_secs(2), "{killed}: it became newer");
        assert_eq!(messages(&sqlite::open_agent_index(&database, WAIT).unwrap()), "first/second");
    }
}

#[test]
fn owner_marker_identifies_the_live_process_even_if_the_clock_changes() {
    use kuvo_os::process::ProcessIdentity;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("writer.lock");
    let mut owner = Probe::start("owner", &path);
    assert_eq!(owner.line(), "ready");
    let marker = fs::read_dir(&path).unwrap().next().unwrap().unwrap().path();
    let pid = owner.child.id();
    let name = marker.file_name().unwrap().to_str().unwrap();
    assert_eq!(name.strip_prefix(&format!("owner-{pid}-")).unwrap().len(), 16);
    let identity = ProcessIdentity::read(pid).unwrap().unwrap();
    assert_eq!(files::read_json::<ProcessIdentity>(&marker).unwrap(), Some(identity));
    // A pre-upgrade holder wrote only the name. Neither form expires by age.
    for replacement in [None, Some(&b""[..]), Some(&[0; 96])] {
        if let Some(bytes) = replacement {
            fs::write(&marker, bytes).unwrap();
        }
        for time in [std::time::UNIX_EPOCH + WAIT, std::time::SystemTime::now() + WAIT] {
            File::options().write(true).open(&marker).unwrap().set_modified(time).unwrap();
            assert_eq!(OwnedLock::acquire(&path, Duration::ZERO).unwrap_err().kind(), io::ErrorKind::WouldBlock);
            assert!(marker.exists());
        }
    }
    owner.finish();
    OwnedLock::acquire(&path, WAIT).unwrap();
}

#[test]
fn old_owner_with_a_damaged_marker_and_another_programs_pid() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("writer.lock");
    #[cfg(unix)]
    let other = {
        let mut command = kuvo_os::process::Spawn::new("/bin/cat", Default::default());
        command.stdin = kuvo_os::process::Stdio::Pipe;
        command.spawn().unwrap()
    };
    #[cfg(unix)]
    let pid = other.identity().pid;
    #[cfg(windows)]
    let pid = 4;
    let marker = path.join(format!("owner-{pid}-0123456789abcdef"));
    for bytes in [&[0; 96][..], b"{", br#"{"pid":42,"startIdentity":"1"}"#] {
        fs::create_dir(&path).unwrap();
        fs::write(&marker, bytes).unwrap();
        let _held = OwnedLock::acquire(&path, Duration::ZERO).unwrap();
        assert!(!marker.exists());
    }
    // A failure to read the marker is different from reading damaged bytes.
    fs::create_dir_all(&marker).unwrap();
    assert_eq!(OwnedLock::acquire(&path, Duration::ZERO).unwrap_err().kind(), io::ErrorKind::WouldBlock);
}

#[cfg(unix)]
#[test]
fn old_owner_running_the_rollback_copy_keeps_its_lock() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("writer.lock");
    let mut command = kuvo_os::process::Spawn::new("/bin/sh", Default::default());
    command.args = ["-c", "read line", "preserve-before-rust"].map(Into::into).into();
    command.stdin = kuvo_os::process::Stdio::Pipe;
    let other = command.spawn().unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join(format!("owner-{}-0123456789abcdef", other.identity().pid)), "").unwrap();
    assert_eq!(OwnedLock::acquire(&path, Duration::ZERO).unwrap_err().kind(), io::ErrorKind::WouldBlock);
}

#[cfg(unix)]
#[test]
fn old_owner_running_a_replaced_runtime_keeps_its_lock() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("writer.lock");
    // Reproduce the kernel's name on Linux, and feed that name to the same check on Mac.
    let program = temp.path().join(if cfg!(target_os = "linux") { "node" } else { "node (deleted)" });
    fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
    let mut owner = Probe::start_with(&program, "owner", &path);
    assert_eq!(owner.line(), "ready");
    #[cfg(target_os = "linux")]
    fs::remove_file(program).unwrap();
    let marker = fs::read_dir(&path).unwrap().next().unwrap().unwrap().path();
    fs::write(&marker, "").unwrap();
    assert_eq!(OwnedLock::acquire(&path, Duration::ZERO).unwrap_err().kind(), io::ErrorKind::WouldBlock);
    owner.finish();
}

#[test]
fn owner_marker_from_an_earlier_boot_or_the_claimants_former_pid_is_reclaimed() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join(".client-owner");
    let pid = std::process::id();
    let marker = path.join(format!("owner-{pid}-0123456789abcdef"));
    let lock = OwnedLock::acquire(&path, Duration::ZERO).unwrap();
    let file = fs::read_dir(&path).unwrap().next().unwrap().unwrap().path();
    let mut previous = files::read_json::<serde_json::Value>(&file).unwrap().unwrap();
    assert!(previous["boot"].as_str().is_some_and(|id| !id.is_empty()));
    drop(lock);
    previous["boot"] = json!("another-boot");
    for old in [previous.to_string(), String::new()] {
        fs::create_dir(&path).unwrap();
        fs::write(&marker, old).unwrap();
        let _lock = OwnedLock::acquire(&path, Duration::ZERO).unwrap();
        assert!(!marker.exists());
    }
}

#[test]
fn owner_marker_with_a_reused_number_has_exactly_one_successor() {
    use std::sync::Barrier;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("writer.lock");
    let pid = std::process::id();
    let name = format!("owner-{pid}-0123456789abcdef");
    let pending = temp.path().join("writer.lock.pending-cut");
    fs::create_dir(&pending).unwrap();
    // Cut before publishing. A partial write beside the lock cannot claim it.
    fs::write(pending.join("unfinished"), b"{").unwrap();
    drop(OwnedLock::acquire(&path, Duration::ZERO).unwrap());
    fs::create_dir(&path).unwrap();
    let stale = json!({"pid":pid,"startIdentity":"123456789"}).to_string();
    fs::write(path.join(&name), &stale).unwrap();
    let start = Barrier::new(2);
    let take = || {
        start.wait();
        OwnedLock::acquire(&path, Duration::ZERO)
    };
    let claims = std::thread::scope(|scope| {
        let other = scope.spawn(take);
        [take(), other.join().unwrap()]
    });
    assert_eq!(claims.iter().filter(|result| result.is_ok()).count(), 1, "{claims:?}");
    assert!(!path.join(&name).exists());
    assert!(OwnedLock::acquire(&path, Duration::ZERO).is_err());
    drop(claims);
    // Cut just after removing the old marker, before removing its folder.
    fs::create_dir(&path).unwrap();
    fs::write(pending.join(&name), stale).unwrap();
    assert_eq!(kuvo_store::locks::sweep_abandoned_claims(&path).unwrap(), 1);
    OwnedLock::acquire(&path, Duration::ZERO).unwrap();
}

#[test]
fn writer_locks_refuse_live_owners_and_reclaim_a_process_that_exits() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join(".link.lock");
    let mut owner = Probe::start("owner", &path);
    assert_eq!(owner.line(), "ready");
    assert_eq!(
        OwnedLock::acquire(&path, Duration::ZERO)
            .unwrap_err()
            .kind(),
        io::ErrorKind::WouldBlock
    );
    owner.finish();
    let guard = OwnedLock::acquire(&path, WAIT).unwrap();
    assert_eq!(fs::read_dir(&path).unwrap().count(), 1);
    drop(guard);
    assert!(!path.exists());

    let path = temp.path().join("writer.lock");
    let guard = try_file_lock(&path).unwrap();
    assert!(try_file_lock(&path).is_err());
    drop(guard);
    assert!(try_file_lock(&path).is_ok());
}

/// One that hangs is an error once waited for, never a hung save; one that let go is waited for.
#[test]
fn a_lock_waited_for_is_an_error_only_while_its_held() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("writer.lock");
    let held = try_file_lock(&path).unwrap();
    let busy = file_lock_within(&path, Duration::from_millis(50)).unwrap_err();
    assert_eq!(busy.kind(), io::ErrorKind::WouldBlock);
    let waiting = std::thread::spawn(move || file_lock_within(&path, Duration::from_secs(60)).map(drop));
    drop(held);
    waiting.join().unwrap().unwrap();
}

/// A program being started has a copy of every open file until it execs, a lock's too. The lock is
/// free once its holder lets go, not only once that program runs.
#[cfg(unix)]
#[test]
fn a_program_being_started_does_not_keep_a_lock_its_holder_let_go() {
    use std::{io::Write, os::unix::{net::UnixStream, process::CommandExt}};

    let temp = tempfile::tempdir().unwrap();
    for (name, take) in [
        ("tried", try_file_lock as fn(&std::path::Path) -> io::Result<_>),
        ("waited", file_lock),
        ("shared", try_shared_file_lock),
    ] {
        let path = temp.path().join(name);
        let held = take(&path).unwrap();
        let (mut parent, mut child) = UnixStream::pair().unwrap();
        parent.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
        child.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        let starter = std::thread::spawn(move || {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", "exit 0"]).env_clear();
            // SAFETY: the closure only reads and writes fixed bytes on an already opened Unix
            // socket; no allocation, locks or other Rust work.
            unsafe {
                command.pre_exec(move || {
                    child.write_all(b"r")?;
                    child.read_exact(&mut [0])
                });
            }
            command.status()
        });
        let started = parent.read_exact(&mut [0]);
        let refused = try_file_lock(&path).is_err();
        drop(held);
        let next = try_file_lock(&path);
        // (The program is let go and waited for before anything is asserted.)
        let released = parent.write_all(b"g");
        assert!(starter.join().unwrap().unwrap().success());
        started.unwrap();
        released.unwrap();
        assert!(refused, "{name}: held until it's let go");
        assert!(next.is_ok(), "{name}: free once it's let go, though the program hasn't started yet");
    }
}

#[test]
fn opens_and_extends_a_wal_store_created_with_rusqlite_0_37() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use flate2::read::ZlibDecoder;

    // A closed open_wal database from libsqlite3-sys 0.35, compressed for this fixture.
    let bytes = STANDARD
        .decode(concat!(
            "eNrt18FKw0AQxvHZrRRbKCteeiiBPepFEV/AWFYQK2jMwZ5CJCsEYoNuBG+9+2I+keDRRAyCBx+g",
            "/n/sMDMLC3v9bq4XZePtff30kDf2WHZEazmxVkR0WwP5odra+rUr+ZuWg9fdifkQbdZi1uZNAAAA",
            "AAD4f87UcBpFKm/yu8oHH0JZr0Lf9TxxcepsGp8unO1v98rCpu42tVfJ+WWcLO2FW+4f6uF0Hikp",
            "V4V/CY9Vm+mz/Lmpv/asf5od9VOX67e7D0y6EG/epT0AAAAAAGCTjJSeBR+yuirG5H8AAAAAADbT",
            "eDAbfef/TwBwPAI=",
        ))
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sessions.sqlite");
    io::copy(
        &mut ZlibDecoder::new(bytes.as_slice()),
        &mut File::create(&path).unwrap(),
    )
    .unwrap();
    let db = sqlite::open_wal(
        &path,
        WAIT,
        "example",
        &[|_| panic!("schema already applied")],
    )
    .unwrap();
    db.execute("INSERT INTO sessions VALUES ('ses_new')", [])
        .unwrap();
    drop(db);
    let db = sqlite::open_index(&path, WAIT).unwrap();
    let mut query = db.prepare("SELECT id FROM sessions ORDER BY id").unwrap();
    let ids = query
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(ids, ["ses_new", "ses_old"]);
}

#[test]
fn sqlite_adopts_its_schema_once_in_wal_and_leaves_a_future_database_untouched() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("insights.sqlite");
    let step = |db: &rusqlite::Connection| {
        db.execute_batch("CREATE TABLE usage(record TEXT); INSERT INTO usage VALUES ('kept');")
    };
    let db = sqlite::open_wal(&path, sqlite::INSIGHTS_BUSY, "Insights database", &[step]).unwrap();
    let pragma = |name| {
        db.pragma_query_value(None, name, |row| row.get::<_, i64>(0))
            .unwrap()
    };
    assert_eq!(pragma("busy_timeout"), 3000);
    assert_eq!(pragma("user_version"), 1);
    assert_eq!(
        db.pragma_query_value(None, "journal_mode", |row| row.get::<_, String>(0))
            .unwrap(),
        "wal"
    );
    drop(db);
    let db = sqlite::open_wal(&path, sqlite::INSIGHTS_BUSY, "Insights database", &[step]).unwrap();
    assert_eq!(
        db.query_row("SELECT record FROM usage", [], |row| row
            .get::<_, String>(0))
            .unwrap(),
        "kept"
    );
    drop(db);

    let future = temp.path().join("future.sqlite");
    let db = rusqlite::Connection::open(&future).unwrap();
    db.pragma_update(None, "user_version", 2).unwrap();
    drop(db);
    let before = fs::read(&future).unwrap();
    assert!(matches!(
        sqlite::open_wal(&future, sqlite::INSIGHTS_BUSY, "Insights database", &[step]),
        Err(sqlite::Error::Format(VersionError::Unsupported { .. }))
    ));
    assert_eq!(fs::read(&future).unwrap(), before);
    let db = sqlite::open_index(&future, WAIT).unwrap();
    assert!(db.execute_batch("CREATE TABLE unexpected(v);").is_err());
}

/// Kinds declared here alone: what came after the TypeScript box was frozen (its released
/// versions never stored them).
const RUST_ONLY_KINDS: &[(&str, &str)] = &[
    ("group_chats", "a group chat stays on the computer where its leader opened it"),
    ("groupChatPeerJournals", "each computer owns its group chat delivery and acknowledgement records"),
    ("primaryBotReceipt", "the native fresh-setup primary bot receipt is local link state"),
    ("setupSubagents", "the shared subagent library came after the TypeScript box was frozen"),
    ("setupQueueUse", "the setup-wide default for Work Queue use came after the TypeScript box was frozen"),
    ("setupUsageNotices", "setup-wide usage notices came after the TypeScript box was frozen"),
    (
        "setupAnalytics",
        "the analytics switch, first-launch note and setup ID came after the TypeScript box was frozen",
    ),
    (
        "localWorkQueuePreferences",
        "the local app's Work Queue visibility is mirrored for agents on this computer",
    ),
    ("privateFeedback", "the native app keeps its private feedback draft on this computer"),
    ("machineNote", "which machine Kuvo was set up on came after the TypeScript box was frozen"),
    ("trayVisibility", "the native tray preference is local"),
    ("browserTabs", "the native browser keeps tab order, pins and verified restore addresses"),
    ("deletedBrowserDownloads", "the native browser keeps signed copies for seven-day Undo"),
    ("usageDataRunState", "usage data's IDs, queue and run marks came after the TypeScript box was frozen"),
    ("personAtComputer", "whether the person is at a computer came after the TypeScript box was frozen"),
    ("setupChoices", "choices for every computer came after the TypeScript box was frozen"),
    ("agreedChoices", "choices for every computer came after the TypeScript box was frozen"),
    ("pinnedBots", "pinned bots and group chats came after the TypeScript box was frozen"),
    ("marketplaceWaits", "links GitHub made this computer wait for came after the TypeScript box was frozen"),
    ("groupChatAway", "Asking whether a group chat's part is still this computer's is in the Rust box only."),
    ("skillUpdateCheck", "the daily skill update check came after the TypeScript box was frozen"),
    ("waitingProposals", "what agents propose for the person to approve came after the TypeScript box was frozen"),
    ("vaultList", "the Vault's list beside the setup document came after the TypeScript box was frozen"),
    ("asksCounted", "counting what the person is asked came after the TypeScript box was frozen"),
    ("macPermissionAsks", "asking for a macOS permission in the conversation came after the TypeScript box was frozen"),
];

#[test]
fn declarations_cover_each_required_kind_and_family_with_queue_specific_authority() {
    let required: BTreeSet<_> = include_str!("legacy-required-kinds.txt").lines().collect();
    // Kinds the Rust box keeps that the frozen TypeScript box never will, each with why.
    let rust_only: BTreeSet<_> = RUST_ONLY_KINDS.iter().map(|(kind, why)| {
        assert!(!why.is_empty(), "{kind} needs its reason");
        *kind
    }).collect();
    let kinds: BTreeSet<_> = DATA_DECLARATIONS.iter().map(|row| row.kind).collect();
    assert_eq!(kinds.len(), DATA_DECLARATIONS.len());
    assert!(rust_only.is_disjoint(&required), "a Rust-only kind is in the TypeScript list now");
    assert_eq!(kinds, required.union(&rust_only).copied().collect());
    let inventory: BTreeSet<_> = include_str!("../../../../docs/architecture/stored-formats.md")
        .split("## Stored formats")
        .nth(1)
        .unwrap()
        .split("## Message formats")
        .next()
        .unwrap()
        .lines()
        .filter_map(|line| {
            line.strip_prefix("| ")?
                .split_once(" |")
                .map(|(family, _)| family)
        })
        .filter(|name| *name != "Family" && !name.starts_with('-'))
        .collect();
    let families: BTreeSet<_> = DATA_DECLARATIONS
        .iter()
        .flat_map(|row| row.families.iter().copied())
        .collect();
    assert_eq!(families, inventory);
    assert_eq!(families.len(), 73);

    for (kind, family) in [
        ("group_chats", "Group chats"),
        ("groupChatPeerJournals", "Group chats"),
        ("waitingProposals", "Proposals waiting on the person"),
    ] {
        let row = data(kind).unwrap();
        assert_eq!(row.families, &[family]);
        assert_eq!(row.owner.owner(None), Some(Owner::LocalComputer));
        assert_eq!(row.conflict, Conflict::OwnerOrder);
        assert_eq!(row.restore, Restore::NeedsFreshApproval);
        assert!(row.shared.is_none());
    }

    for (kind, family) in [
        ("privateFeedback", "Private feedback"),
        ("machineNote", "The machine Kuvo was set up on"),
        ("trayVisibility", "Tray visibility"),
        ("browserTabs", "Browser tabs"),
        ("deletedBrowserDownloads", "Deleted browser downloads"),
        ("marketplaceWaits", "Marketplace waits"),
        ("skillUpdateCheck", "Skill update check"),
        ("agreedChoices", "Choices for every computer"),
        ("pinnedBots", "Pinned bots and group chats"),
    ] {
        let row = data(kind).unwrap();
        assert_eq!(row.families, &[family]);
        assert_eq!(row.owner.owner(None), Some(Owner::LocalComputer));
        assert_eq!(row.conflict, Conflict::OwnerOrder);
        assert_eq!(row.backup, Backup::Disabled);
        assert_eq!(row.restore, Restore::MachineLocal);
        assert!(row.shared.is_none());
    }

    for (kind, owner) in [
        ("localSettingsAndPermissions", Owner::LocalComputer),
        ("conversations", Owner::SessionComputer),
    ] {
        let row = data(kind).unwrap();
        assert!(row.families.contains(&"Automatic conversation summaries"));
        assert_eq!(row.owner.owner(None), Some(owner));
        assert_eq!(row.restore, Restore::Portable);
    }

    for kind in [
        "queueItems",
        "queueNotes",
        "queueFiles",
        "queueHistoryAndDelivery",
    ] {
        let owner = data(kind).unwrap().owner;
        for (queue, expected) in [
            ("ses_Example", Some(Owner::SessionComputer)),
            ("grp_example", Some(Owner::GroupHost)),
            ("usr_you", Some(Owner::LocalComputer)),
            ("future_example", None),
        ] {
            assert_eq!(owner.owner(Some(queue)), expected);
        }
    }
    let external: Vec<_> = DATA_DECLARATIONS
        .iter()
        .filter(|row| row.external.is_some())
        .map(|row| row.kind)
        .collect();
    assert_eq!(
        external,
        [
            "directoryWipeReceipts",
            "diskBackupArchives",
            "sshBackupArchives",
            "relayBackupArchives",
            "relayBackupUploads"
        ]
    );
    for kind in [
        "diskBackupArchives",
        "sshBackupArchives",
        "relayBackupArchives",
    ] {
        let row = data(kind).unwrap();
        assert_eq!(row.backup, Backup::Disabled);
        assert_eq!(row.owner.owner(None), Some(Owner::BackupSource));
        assert_eq!(row.external.unwrap().archive_suffix, Some(".kuvo"));
        assert_eq!(row.external.unwrap().version, 1);
    }
    let upload = data("relayBackupUploads").unwrap();
    assert_eq!(upload.owner.owner(None), Some(Owner::BackupReceiver));
    let upload = upload.external.unwrap();
    assert_eq!(
        upload.root,
        data("relayBackupArchives").unwrap().external.unwrap().root
    );
    assert_eq!(upload.journal, Some(".upload.json"));
    assert_eq!(upload.partial, Some(".upload.partial"));
    assert_eq!(upload.version, 1);
}

struct Probe {
    child: Child,
    stdout: BufReader<std::process::ChildStdout>,
}

impl Probe {
    fn start(mode: &str, file: &std::path::Path) -> Self {
        Self::start_with(&std::env::current_exe().unwrap(), mode, file)
    }

    fn start_with(program: &std::path::Path, mode: &str, file: &std::path::Path) -> Self {
        let mut child = Command::new(program)
            .args(["--ignored", "--exact", "storage_probe", "--nocapture"])
            .env_clear()
            .env("STORE_PROBE_MODE", mode)
            .env("STORE_PROBE_PATH", file)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self { child, stdout }
    }

    fn line(&mut self) -> String {
        for line in self.stdout.by_ref().lines() {
            if let Some(value) = line.unwrap().strip_prefix("probe: ") {
                return value.to_owned();
            }
        }
        panic!("probe exited without replying");
    }

    fn finish(&mut self) {
        self.child.stdin.take();
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
#[ignore = "driven by the parent storage scenario"]
fn storage_probe() {
    let mode = std::env::var("STORE_PROBE_MODE").unwrap();
    if mode == "exit" {
        return;
    }
    let path = std::path::PathBuf::from(std::env::var_os("STORE_PROBE_PATH").unwrap());
    if mode == "owner" {
        let _lock = OwnedLock::acquire(&path, WAIT).unwrap();
        println!("probe: ready");
        let _ = io::stdin().read_to_end(&mut Vec::new());
        // Exit without unwinding to exercise dead-owner recovery.
        std::process::exit(0);
    }
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    if mode == "deny" {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    }
    let mut reader = options.open(path).unwrap();
    println!("probe: ready");
    let _ = io::stdin().read_to_end(&mut Vec::new());
    let mut bytes = String::new();
    reader.read_to_string(&mut bytes).unwrap();
    println!("probe: {bytes}");
}

#[test]
fn a_resume_stamp_distinguishes_file_replacement_at_the_same_path() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("record");
    assert_eq!(files::file_stamp(&path).unwrap(), None);
    files::write_atomic(&path, b"old").unwrap();
    let old = files::file_stamp(&path).unwrap().unwrap();
    files::write_atomic(&path, b"new").unwrap();
    let new = files::file_stamp(&path).unwrap().unwrap();
    assert_eq!(old.size, new.size);
    assert_ne!(old.file, new.file);
}

#[test]
fn a_failed_sqlite_schema_change_rolls_back_schema_and_version_together() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("insights.sqlite");
    let first = |db: &rusqlite::Connection| db.execute_batch("CREATE TABLE adopted(id);");
    let failed = |db: &rusqlite::Connection| db.execute_batch("INSERT INTO missing VALUES (1);");
    assert!(
        sqlite::open_wal(
            &path,
            sqlite::INSIGHTS_BUSY,
            "Insights database",
            &[first, failed]
        )
        .is_err()
    );
    let db = sqlite::open_index(&path, WAIT).unwrap();
    assert_eq!(
        db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name = 'adopted'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn owners_taking_turns_wait_for_each_other_while_a_lock_is_removed() {
    // Windows refuses to open a lock folder its last owner is removing: the
    // next owner waits for it rather than failing.
    let temp = tempfile::tempdir().unwrap();
    let path = std::sync::Arc::new(temp.path().join(".conversation.lock"));
    let workers = (0..4)
        .map(|_| {
            let path = path.clone();
            std::thread::spawn(move || {
                for _ in 0..200 {
                    let guard = OwnedLock::acquire(&path, Duration::from_secs(10))
                        .expect("a busy lock is waited for");
                    drop(guard);
                }
            })
        })
        .collect::<Vec<_>>();
    for worker in workers {
        worker.join().unwrap();
    }
}

#[test]
fn malformed_state_can_start_again_but_user_data_is_kept() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("record.json");
    for bytes in [b"{".as_slice(), b"[]", br#"{"size":"five"}"#] {
        fs::write(&path, bytes).unwrap();
        #[derive(Debug, serde::Deserialize)]
        struct Record {
            size: u32,
        }
        assert!(files::read_state::<Record>(&path).unwrap().is_none());
        assert_eq!(files::read_json::<Record>(&path).unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read(&path).unwrap(), bytes);
        fs::write(&path, br#"{"size":5}"#).unwrap();
        assert_eq!(files::read_json::<Record>(&path).unwrap().unwrap().size, 5);
    }
}

#[test]
fn an_io_failure_is_not_missing_even_for_rebuildable_state() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("record.json");
    fs::create_dir(&path).unwrap();
    assert!(files::read_state::<serde_json::Value>(&path).is_err());
    assert!(files::read_json::<serde_json::Value>(&path).is_err());
    assert!(path.is_dir());
}

/// Another part of Kuvo saves a record for the first time while it's read: it's absent or whole,
/// never one that can't be read.
#[test]
fn a_record_saved_first_as_it_is_read_is_absent_or_whole() {
    let root = tempfile::tempdir().unwrap();
    let (record, draft) = (root.path().join("record.json"), root.path().join("draft"));
    let over = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let saves = std::thread::spawn({
        let (record, over) = (record.clone(), over.clone());
        move || {
            for _ in 0..20_000 {
                std::fs::write(&draft, "7").unwrap();
                std::fs::rename(&draft, &record).unwrap();
                std::fs::remove_file(&record).unwrap();
            }
            over.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    });
    let mut wrong = None;
    while !over.load(std::sync::atomic::Ordering::Relaxed) {
        match kuvo_store::files::read_json::<u8>(&record) {
            Ok(None | Some(7)) => {}
            other => wrong = wrong.or(Some(format!("{other:?}"))),
        }
    }
    saves.join().unwrap();
    assert_eq!(wrong, None);
}

#[cfg(unix)]
#[test]
fn a_dangling_record_is_not_an_absent_record() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("record.json");
    std::os::unix::fs::symlink(home.path().join("missing"), &path).unwrap();
    assert!(files::read_json::<serde_json::Value>(&path).is_err());
    assert!(files::read_state::<serde_json::Value>(&path).is_err());
    assert!(path.symlink_metadata().unwrap().file_type().is_symlink());
}

#[test]
fn a_link_owner_merges_an_independent_change_and_refuses_a_stale_or_unreadable_record() {
    use kuvo_store::link::{self, Link};
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join(link::PATH);
    fs::create_dir(home.path().join("run")).unwrap();
    let before: Link = serde_json::from_value(json!({"formatVersion":1,"name":"Before","other":0})).unwrap();
    let mut after = before.clone();
    after.name = Some("Renamed".into());
    {
        let _lock = link::lock(&path).unwrap();
        let mut other = before.clone();
        other.extra.insert("other".into(), json!(1));
        link::write(&path, &other).unwrap();
    }
    {
        let _lock = link::lock(&path).unwrap();
        let saved = link::merge(&path, &before, &after, false, |_| {}).unwrap();
        assert_eq!(saved.name.as_deref(), Some("Renamed"));
        assert_eq!(saved.extra["other"], json!(1));
    }
    for bytes in [br#"{"formatVersion":2,"name":"Before"}"#.as_slice(), b"{"] {
        let _lock = link::lock(&path).unwrap();
        fs::write(&path, bytes).unwrap();
        assert!(link::merge(&path, &before, &after, false, |_| {}).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}

/// What Kuvo keeps in a database is only this account's to read, as its files are: a new one's, and
/// one an older version left open.
#[cfg(unix)]
#[test]
fn a_database_is_only_this_accounts() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("kept.db");
    let files = ["kept.db", "kept.db-wal", "kept.db-shm"].map(|name| home.path().join(name));
    let access = || files.each_ref().map(|file| std::fs::metadata(file).unwrap().permissions().mode() & 0o777);
    let open = || kuvo_store::sqlite::open_wal(&path, std::time::Duration::from_secs(1), "Test", &[|db| db.execute_batch("CREATE TABLE kept (id TEXT)")]).unwrap();
    let first = open();
    first.execute("INSERT INTO kept VALUES ('a')", []).unwrap();
    assert_eq!(access(), [0o600; 3]);
    for file in &files {
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    let second = open();
    second.execute("INSERT INTO kept VALUES ('b')", []).unwrap();
    assert_eq!(access(), [0o600; 3]);
    drop((first, second));
}
