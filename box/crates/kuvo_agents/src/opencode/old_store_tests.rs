//! Clearing Kuvo's old OpenCode databases, on real SQLite files in OpenCode's own schema.
//! Everything of ours is real; the conversations and sign-ins are made up.
use super::*;
use serde_json::json;

const SCHEMA: &str = include_str!("../../../../test/fixtures/rehome/engine-2.2.6.sql");

struct Computer {
    folder: tempfile::TempDir,
}

impl Computer {
    /// A computer after the move: the old database, the move's two copies, and OpenCode's own.
    fn moved() -> Self {
        let computer = Self { folder: tempfile::tempdir().unwrap() };
        for folder in ["data/opencode", "data/opencode-migration", "run/agents"] {
            fs::create_dir_all(computer.home().join(folder)).unwrap();
        }
        fs::create_dir_all(computer.native().parent().unwrap()).unwrap();
        let source = Connection::open(computer.source()).unwrap();
        source.execute_batch(SCHEMA).unwrap();
        for table in tables(&source).unwrap() {
            source.execute(&format!("DELETE FROM {}", quoted(&table.name)), []).unwrap();
        }
        source.execute("INSERT INTO project(id, worktree, time_created, time_updated, sandboxes) VALUES('p', '/work', 1, 1, '[]')", []).unwrap();
        for session in ["ses_one", "ses_two"] {
            conversation(&source, session);
        }
        drop(source);
        fs::copy(computer.source(), computer.native()).unwrap();
        computer.copies();
        computer.journal(&computer.source(), true);
        computer
    }

    fn home(&self) -> PathBuf {
        self.folder.path().join("home")
    }

    fn source(&self) -> PathBuf {
        self.home().join("data/opencode/opencode.db")
    }

    fn native(&self) -> PathBuf {
        self.folder.path().join("person/opencode/opencode.db")
    }

    fn copies(&self) {
        for copy in [SNAPSHOT, WORKING] {
            fs::copy(self.source(), self.home().join(copy)).unwrap();
        }
    }

    fn journal(&self, source: &Path, complete: bool) {
        let file = self.home().join(MARKER);
        fs::write(&file, json!({
            "version": 1, "database": self.native().canonicalize().unwrap(), "source": source, "complete": complete,
            "sessions": ["ses_one", "ses_two"], "credentials": ["cred_moved"],
        }).to_string()).unwrap();
        fs::File::options().write(true).open(&file).unwrap().set_modified(SystemTime::now() - SETTLED * 2).unwrap();
    }

    fn old(&self) -> [bool; 3] {
        [self.source(), self.home().join(SNAPSHOT), self.home().join(WORKING)].map(|file| file.exists())
    }

    fn change(&self, database: &Path, sql: &str) {
        Connection::open(database).unwrap().execute_batch(sql).unwrap();
    }

    fn kept(&self) -> Connection {
        sqlite::open_index(&self.home().join("data/opencode-migration/kept.db"), BUSY).unwrap()
    }
}

fn conversation(db: &Connection, id: &str) {
    db.execute(
        "INSERT INTO session_v2(id, project_id, slug, directory, title, version, time_created, time_updated) VALUES(?1, 'p', ?1, '/work', 'Title', '2', 1, 1)",
        [id],
    )
    .unwrap();
    for at in 0..3 {
        db.execute(
            "INSERT INTO session_message(id, session_id, type, seq, time_created, time_updated, data) VALUES(?1, ?2, 'user', ?3, 1, 1, ?4)",
            (format!("msg_{id}_{at}"), id, at, json!({"text": format!("words {at}"), "n": 1}).to_string()),
        )
        .unwrap();
    }
}

fn credential(id: &str, integration: &str, value: &serde_json::Value, active: u8, updated: i64) -> String {
    format!("INSERT INTO credential(id, integration_id, label, value, active, time_created, time_updated) VALUES('{id}', '{integration}', 'Made up', '{value}', {active}, 1, {updated});")
}

fn ids(db: &Connection, table: &str) -> Vec<String> {
    db.prepare(&format!("SELECT id FROM {table} ORDER BY id")).unwrap().query_map([], |row| row.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

#[test]
fn the_old_databases_go_once_all_of_it_is_in_opencodes_own_which_is_left_as_it_is() {
    let computer = Computer::moved();
    // Gone on with since, and written another way.
    computer.change(&computer.native(), r#"
        INSERT INTO session_message(id, session_id, type, seq, time_created, time_updated, data) VALUES('msg_new', 'ses_one', 'user', 9, 2, 2, '{}');
        UPDATE session_message SET data='{"n":1,  "text":"words 0"}' WHERE id='msg_ses_two_0';
    "#);
    let native = fs::read(computer.native()).unwrap();

    assert_eq!(retire(&computer.home()).unwrap(), Outcome::Done);
    assert_eq!(computer.old(), [false; 3]);
    assert!(!computer.home().join("data/opencode-migration").exists(), "nothing had to be kept");
    assert_eq!(fs::read(computer.native()).unwrap(), native);
    assert_eq!(retire(&computer.home()).unwrap(), Outcome::Done, "and again at the next start");
}

#[test]
fn a_conversation_with_a_lost_changed_or_moved_message_is_kept_whole_and_the_others_go() {
    for change in [
        "DELETE FROM session_message WHERE id='msg_ses_one_1'",
        r#"UPDATE session_message SET data='{"text":"other words","n":1}' WHERE id='msg_ses_one_1'"#,
        "UPDATE session_message SET seq=7 WHERE id='msg_ses_one_1'",
        "DELETE FROM session_message WHERE session_id='ses_one'; DELETE FROM session_v2 WHERE id='ses_one'",
    ] {
        let computer = Computer::moved();
        computer.change(&computer.native(), change);
        assert_eq!(retire(&computer.home()).unwrap(), Outcome::Done);
        assert_eq!(computer.old(), [false; 3], "{change}");
        let kept = computer.kept();
        assert_eq!(ids(&kept, "session_v2"), ["ses_one"], "{change}");
        assert_eq!(ids(&kept, "project"), ["p"], "whose it was: {change}");
        assert_eq!(ids(&kept, "session_message"), ["msg_ses_one_0", "msg_ses_one_1", "msg_ses_one_2"], "{change}");
    }
}

#[test]
fn of_a_conversation_whose_row_lost_something_only_the_row_is_kept() {
    let computer = Computer::moved();
    computer.change(&computer.native(), "UPDATE session_v2 SET title='' WHERE id='ses_one'; UPDATE session_v2 SET title='Another' WHERE id='ses_two'");
    assert_eq!(retire(&computer.home()).unwrap(), Outcome::Done);
    let kept = computer.kept();
    assert_eq!((ids(&kept, "session_v2"), ids(&kept, "project")), (vec!["ses_one".into()], vec!["p".into()]));
    assert!(columns(&kept, "session_message").unwrap().is_empty());
}

#[test]
fn a_message_still_waiting_in_the_old_database_keeps_its_conversation() {
    let computer = Computer::moved();
    computer.change(&computer.source(), "INSERT INTO session_inbox(id, session_id, type, payload, delivery, enqueued_seq, time_created) VALUES('inb', 'ses_two', 'user', '{}', 'queue', 1, 1)");
    assert_eq!(retire(&computer.home()).unwrap(), Outcome::Done);
    assert_eq!((ids(&computer.kept(), "session_v2"), ids(&computer.kept(), "session_inbox")), (vec!["ses_two".into()], vec!["inb".into()]));
}

#[test]
fn a_conversation_the_person_deleted_in_kuvo_isnt_kept() {
    let computer = Computer::moved();
    computer.change(&computer.native(), "DELETE FROM session_message WHERE session_id='ses_one'");
    kuvo_store::home::forget_native_opencode_session(&computer.home(), "ses_one").unwrap();
    assert_eq!(retire(&computer.home()).unwrap(), Outcome::Done);
    assert!(!computer.home().join("data/opencode-migration").exists());
}

#[test]
fn sign_ins_go_where_kuvo_keeps_them_and_only_what_has_no_place_is_kept() {
    let computer = Computer::moved();
    let key = |secret: &str| json!({"type": "key", "key": secret});
    let mcp = |access: &str| json!({"type": "oauth", "access": access, "refresh": "made-up", "metadata": {"serverUrl": "https://tracker.example/mcp"}});
    computer.change(&computer.source(), &[
        credential("cred_moved", "provider-a", &key("a"), 1, 10),
        credential("cred_there", "provider-b", &key("b"), 1, 10),
        credential("cred_left", "provider-c", &key("c"), 0, 10),
        credential("cred_mcp", "mcp_0123456789abcdef", &mcp("made-up-access"), 1, 10),
        credential("cred_mcp_other", "mcp_0123456789abcdef", &mcp("another"), 0, 5),
        "INSERT INTO permission(id, project_id, action, resource, time_created, time_updated) VALUES('per_same', 'p', 'edit', '*', 1, 1), ('per_left', 'p', 'bash', 'ls', 1, 1);".into(),
    ].concat());
    computer.copies();
    // The move's own program renewed one meanwhile.
    computer.change(&computer.home().join(WORKING), "UPDATE credential SET label='Renewed', time_updated=20 WHERE id='cred_left'");
    computer.change(&computer.native(), &[
        credential("cred_native", "provider-b", &key("b"), 1, 30),
        "INSERT INTO permission(id, project_id, action, resource, time_created, time_updated) VALUES('per_native', 'p', 'edit', '*', 2, 2);".into(),
    ].concat());

    assert_eq!(retire(&computer.home()).unwrap(), Outcome::Done);
    assert_eq!(computer.old(), [false; 3]);
    let kept = computer.kept();
    assert_eq!(ids(&kept, "credential"), ["cred_left", "cred_mcp_other"]);
    let label: String = kept.query_row("SELECT label FROM credential WHERE id='cred_left'", [], |row| row.get(0)).unwrap();
    assert_eq!(label, "Renewed");
    assert_eq!(ids(&kept, "permission"), ["per_left"]);
    let grant = McpSignIns::for_home(&computer.home()).grant("mcp_0123456789abcdef", "https://tracker.example/mcp").unwrap();
    assert_eq!((grant.access.as_str(), grant.refresh.as_deref()), ("made-up-access", Some("made-up")));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = computer.home().join("data/opencode-migration/kept.db");
        assert_eq!(fs::metadata(file).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[test]
fn nothing_goes_during_an_updates_trial_before_the_move_is_done_or_while_it_cant_be_compared() {
    let computer = Computer::moved();
    let trial = computer.home().join("run/previous");
    fs::write(&trial, "versions/0.8.0-old/bin").unwrap();
    assert_eq!(retire(&computer.home()).unwrap(), Outcome::Later);
    fs::remove_file(&trial).unwrap();

    let journal = fs::File::options().write(true).open(computer.home().join(MARKER)).unwrap();
    journal.set_modified(SystemTime::now()).unwrap();
    assert_eq!(retire(&computer.home()).unwrap(), Outcome::Later, "the move has only just ended");
    drop(journal);

    computer.journal(&computer.source(), false);
    assert_eq!(retire(&computer.home()).unwrap(), Outcome::Later);
    computer.journal(&computer.source(), true);

    // The old program's record names a process that's there: this one.
    let program = computer.home().join("run/engine.json");
    let this = kuvo_os::process::ProcessIdentity::read(std::process::id()).unwrap().unwrap();
    fs::write(&program, serde_json::to_vec(&this).unwrap()).unwrap();
    assert_eq!(retire(&computer.home()).unwrap(), Outcome::Later);
    fs::remove_file(&program).unwrap();

    let aside = computer.native().with_extension("aside");
    fs::rename(computer.native(), &aside).unwrap();
    retire(&computer.home()).unwrap_err();
    fs::write(computer.native(), "not a database, whatever it says it is").unwrap();
    retire(&computer.home()).unwrap_err();
    assert_eq!(computer.old(), [true; 3]);

    fs::rename(&aside, computer.native()).unwrap();
    assert_eq!(retire(&computer.home()).unwrap(), Outcome::Done);
    assert_eq!(computer.old(), [false; 3]);
}

#[test]
fn a_renewed_mcp_sign_in_is_the_one_kuvo_keeps() {
    let computer = Computer::moved();
    let mcp = |access: &str| json!({"type": "oauth", "access": access, "refresh": access, "metadata": {"serverUrl": "https://tracker.example/mcp"}});
    computer.change(&computer.source(), &credential("cred_mcp", "mcp_0123456789abcdef", &mcp("spent"), 1, 10));
    computer.copies();
    computer.change(&computer.home().join(WORKING), &format!("DELETE FROM credential; {}", credential("cred_mcp", "mcp_0123456789abcdef", &mcp("renewed"), 1, 20)));
    assert_eq!(retire(&computer.home()).unwrap(), Outcome::Done);
    let grant = McpSignIns::for_home(&computer.home()).grant("mcp_0123456789abcdef", "https://tracker.example/mcp").unwrap();
    assert_eq!(grant.refresh.as_deref(), Some("renewed"));
    assert!(!computer.home().join("data/opencode-migration").exists());
}

#[test]
fn sign_ins_are_kept_where_opencodes_own_database_isnt_the_one_moved_to_any_more() {
    let computer = Computer::moved();
    computer.change(&computer.source(), &credential("cred_moved", "provider-a", &json!({"type": "key", "key": "a"}), 1, 10));
    computer.change(&computer.native(), "DELETE FROM session_message; DELETE FROM session_v2;");
    assert_eq!(retire(&computer.home()).unwrap(), Outcome::Done);
    assert_eq!(ids(&computer.kept(), "session_v2"), ["ses_one", "ses_two"]);
    assert_eq!(ids(&computer.kept(), "credential"), ["cred_moved"]);
}

#[test]
fn a_conversation_only_a_copy_has_keeps_them_all() {
    let computer = Computer::moved();
    computer.change(&computer.source(), "DELETE FROM session_message WHERE session_id='ses_one'; DELETE FROM session_v2 WHERE id='ses_one';");
    retire(&computer.home()).unwrap_err();
    assert_eq!(computer.old(), [true; 3]);
}

#[test]
fn a_database_another_program_has_open_stays_until_its_closed() {
    let computer = Computer::moved();
    let other = Connection::open(computer.source()).unwrap();
    other.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(())).unwrap();
    other.query_row("SELECT count(*) FROM session_v2", [], |_| Ok(())).unwrap();
    assert_eq!(retire(&computer.home()).unwrap(), Outcome::Later);
    assert_eq!(computer.old(), [true; 3]);
    drop(other);
    assert_eq!(retire(&computer.home()).unwrap(), Outcome::Done);
}

#[test]
fn one_cut_short_between_the_files_goes_on_and_loses_nothing() {
    let computer = Computer::moved();
    computer.change(&computer.native(), "DELETE FROM session_message WHERE session_id='ses_one'");
    fs::remove_file(computer.home().join(WORKING)).unwrap();
    fs::write(computer.home().join("data/opencode-migration/kept.db"), "what the first try kept").unwrap();
    fs::write(computer.home().join(DRAFT), "what a crash left").unwrap();
    assert_eq!(retire(&computer.home()).unwrap(), Outcome::Done);
    assert_eq!(computer.old(), [false; 3]);
    assert_eq!(fs::read(computer.home().join("data/opencode-migration/kept.db")).unwrap(), b"what the first try kept");
    let kept = sqlite::open_index(&computer.home().join("data/opencode-migration/kept-2.db"), BUSY).unwrap();
    assert_eq!(ids(&kept, "session_v2"), ["ses_one"]);
    assert!(!computer.home().join(DRAFT).exists());

    // Stopped after that, with an old file still there: the same is kept once.
    fs::copy(computer.native(), computer.source()).unwrap();
    computer.change(&computer.source(), "DELETE FROM session_v2 WHERE id='ses_one'");
    conversation(&Connection::open(computer.source()).unwrap(), "ses_one");
    assert_eq!(retire(&computer.home()).unwrap(), Outcome::Done);
    assert!(!computer.home().join("data/opencode-migration/kept-3.db").exists());
}

#[test]
fn the_persons_own_database_never_goes_however_the_record_names_it() {
    let computer = Computer::moved();
    // The move found Kuvo already using the person's own.
    computer.journal(&computer.native(), true);
    fs::remove_file(computer.source()).unwrap();
    assert_eq!(retire(&computer.home()).unwrap(), Outcome::Done);
    assert!(computer.native().is_file());

    // Another one outside Kuvo's folder, and one its folder only leads to.
    let theirs = computer.folder.path().join("person/other.db");
    fs::copy(computer.native(), &theirs).unwrap();
    computer.journal(&theirs, true);
    assert_eq!(retire(&computer.home()).unwrap(), Outcome::Done);
    assert!(theirs.is_file());
    #[cfg(unix)]
    {
        let elsewhere = computer.folder.path().join("person/linked");
        fs::create_dir(&elsewhere).unwrap();
        fs::copy(&theirs, elsewhere.join("opencode.db")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, computer.home().join("data/linked")).unwrap();
        computer.journal(&computer.home().join("data/linked/opencode.db"), true);
        assert_eq!(retire(&computer.home()).unwrap(), Outcome::Done);
        assert!(elsewhere.join("opencode.db").is_file());
    }
}
