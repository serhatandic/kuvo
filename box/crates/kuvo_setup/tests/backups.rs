//! Round trips through the Rust backup service using scratch homes. The fake
//! SSH endpoint only supplies the remote shell.
use std::{
    fs,
    path::{Path, PathBuf},
};

use kuvo_setup::backup::{
    Backups, DestinationStore, DiskStore, PointId, Reason, RecoveryKey, Source, Standalone,
    ready_for_rust,
};
use kuvo_store::home::Home;

const AT: i64 = 1_795_046_400_000;
const APPROVAL: &[u8] = br#"{"fullAccess":true,"last":"acceptEdits","since":123}"#;
const PORTABLE_APPROVAL: &[u8] = br#"{"last":"acceptEdits","since":123}"#;
const PORTABLE: &[(&str, &[u8])] = &[
    ("bots/bot_fixture/notes.md", b"Notes kept by the bot."),
    ("bots/bot_fixture/MEMORY.md", b"Durable bot memory."),
    // Its memory's details, and what's left of bringing Claude Code's over.
    ("bots/bot_fixture/memory/deploys.md", b"Deploys go out on Fridays."),
    ("bots/bot_fixture/memory/claude-code.md", b"- [Deploys](deploys.md)"),
    ("bots/bot_fixture/memory-brought", b"1\n"),
    ("bots/bot_fixture/memory-sort", b""),
    (
        "bots/bot_fixture/groups/group.md",
        b"Private group history.",
    ),
    ("groups/grp_fixture/messages.json", br#"["group history"]"#),
    (
        "agents/sessions/ses_fixture/messages.json",
        br#"["conversation"]"#,
    ),
    ("agents/usage/usage.json", br#"{"requests":12}"#),
    (
        "run/moves/decisions/mov_fixture.json",
        br#"{"decision":"switched"}"#,
    ),
    ("run/work-queue/acted.json", br#"{"formatVersion":1}"#),
    ("run/work-queue/seen.json", br#"{"formatVersion":1}"#),
    ("run/work-queue/handed.json", br#"{"formatVersion":1}"#),
    ("run/setup-merges/fixture.json", br#"{"formatVersion":1}"#),
    ("artifacts/copies/aa/aabb", &[20, 255]),
    (
        "wakes/ses_fixture/wakes/wake.json",
        br#"{"at":1795046400000}"#,
    ),
];
const EXCLUDED: &[&str] = &[
    "vault/values.json",
    "artifacts/key",
    "browser/profile/Cookies",
    "box/keys/GITHUB_TOKEN",
    "run/owned-data/forward-origins/fixture.json",
];

fn directory(root: &Path, name: &str) -> PathBuf {
    let path = root.join(name);
    fs::create_dir_all(&path).unwrap();
    path.canonicalize().unwrap()
}

fn write(root: &Path, file: &str, contents: &[u8]) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn seed(home: &Path) {
    write(home, "folder-version.json", br#"{"version":6}"#);
    write(home, "box/approval.json", APPROVAL);
    for (name, value) in PORTABLE {
        write(home, name, value);
    }
    for name in EXCLUDED {
        write(home, name, b"fixture machine-local data");
    }
    write(
        home,
        "run/waiting/ses_fixture/prompt.json",
        br#"{"body":"Review me"}"#,
    );
    let bytes: Vec<_> = (0..300_001).map(|index| (index % 251) as u8).collect();
    write(home, "attachments/ses_fixture/kept.bin", &bytes);
}

fn authority() -> Standalone {
    Standalone {
        origin: None,
        signer: None,
        setup: None,
    }
}

fn service(home: &Path) -> Backups {
    Backups::new(Home::new(home.to_owned()).unwrap())
}

fn verify(home: &Path, seed: &Path, id: &PointId) {
    for name in PORTABLE
        .iter()
        .map(|(name, _)| *name)
        .chain(["attachments/ses_fixture/kept.bin"])
    {
        assert_eq!(
            fs::read(home.join(name)).unwrap(),
            fs::read(seed.join(name)).unwrap(),
            "{name}"
        );
    }
    assert_eq!(
        fs::read(home.join("box/approval.json")).unwrap(),
        PORTABLE_APPROVAL
    );
    assert_eq!(
        fs::read(home.join("wakes/ses_fixture/paused")).unwrap(),
        b"restore-review"
    );
    for name in EXCLUDED {
        assert!(!home.join(name).exists(), "{name}");
    }
    assert!(!home.join("run/waiting/ses_fixture/prompt.json").exists());
    assert_eq!(
        fs::read(home.join(format!(
            "backup/recovered/{id}/home/run/waiting/ses_fixture/prompt.json"
        )))
        .unwrap(),
        fs::read(seed.join("run/waiting/ses_fixture/prompt.json")).unwrap()
    );
}

#[test]
fn a_verified_point_keeps_data_and_holds_pending_work_after_source_loss() {
    let scratch = tempfile::tempdir().unwrap();
    let source_home = directory(scratch.path(), "source");
    let target_home = directory(scratch.path(), "target");
    let disk = directory(scratch.path(), "disk");
    seed(&source_home);
    let source = Source::generate().unwrap();
    let id = PointId::generate(Reason::Daily, AT).unwrap();
    let key = RecoveryKey::generate().unwrap();
    let store = DiskStore::open(&disk, &source_home, &source).unwrap();

    let point = service(&source_home)
        .export(&store, &source, &key, &id, AT, &authority())
        .unwrap();
    assert_eq!(point.version, 6);
    assert_eq!(store.list().unwrap(), std::slice::from_ref(&id));
    let archived = store.get(&id, &disk).unwrap();
    let bytes = fs::read(&archived).unwrap();
    assert!(bytes.starts_with(b"KUVO backup 1\n"));

    let wrong = RecoveryKey::generate().unwrap();
    assert_eq!(
        service(&target_home)
            .restore(&store, &source, &wrong, &id, &authority())
            .unwrap_err()
            .to_string(),
        "Backup verification failed. Check the recovery key and archive."
    );
    assert!(!target_home.join("box/approval.json").exists());

    fs::rename(&source_home, scratch.path().join("old-disk")).unwrap();
    let result = service(&target_home)
        .restore(&store, &source, &key, &id, &authority())
        .unwrap();
    verify(&target_home, &scratch.path().join("old-disk"), &id);
    assert_eq!(result.held, ["home/run/waiting/ses_fixture/prompt.json"]);
    assert!(result.unavailable.is_empty());
    assert_eq!(
        result,
        service(&target_home)
            .restore(&store, &source, &key, &id, &authority())
            .unwrap()
    );
}

#[cfg(unix)]
#[test]
fn an_ssh_point_survives_source_loss_and_restores_the_same_bytes() {
    use kuvo_setup::backup::SshStore;
    use std::os::unix::fs::PermissionsExt;

    let scratch = tempfile::tempdir().unwrap();
    directory(scratch.path(), "remote");
    let fake = scratch.path().join("fake-ssh");
    fs::write(
        &fake,
        r#"#!/bin/sh
for argument; do command=$argument; done
HOME="$(dirname "$0")/remote" exec sh -c "$command"
"#,
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let source_home = directory(scratch.path(), "source");
    let target_home = directory(scratch.path(), "replacement");
    seed(&source_home);
    let source = Source::generate().unwrap();
    let key = RecoveryKey::generate().unwrap();
    let id = PointId::generate(Reason::Wipe, AT).unwrap();
    let store = SshStore::new(&source_home, scratch.path(), "fixture", &source)
        .unwrap()
        .with_program(fake.clone());
    let point = service(&source_home)
        .export(&store, &source, &key, &id, AT, &authority())
        .unwrap();
    assert_eq!(point.id, id);
    assert_eq!(store.list().unwrap(), std::slice::from_ref(&id));
    fs::rename(&source_home, scratch.path().join("old-disk")).unwrap();
    let store = SshStore::new(&target_home, scratch.path(), "fixture", &source)
        .unwrap()
        .with_program(fake);
    let recovered = service(&target_home)
        .restore(&store, &source, &key, &id, &authority())
        .unwrap();
    assert_eq!(recovered.installed, PORTABLE.len() + 3);
    verify(&target_home, &scratch.path().join("old-disk"), &id);
}

#[test]
fn a_wal_snapshot_restores_committed_history_without_engine_signins_or_inbox() {
    use rusqlite::Connection;

    let scratch = tempfile::tempdir().unwrap();
    let home = directory(scratch.path(), "source");
    let replacement = directory(scratch.path(), "replacement");
    let disk = directory(scratch.path(), "disk");
    let db_dir = directory(&home, "data/opencode");
    let db = Connection::open(db_dir.join("opencode.db")).unwrap();
    db.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA wal_autocheckpoint=0;
         CREATE TABLE session(id TEXT PRIMARY KEY, title TEXT);
         CREATE TABLE cached_auth_tokens(value TEXT);
         CREATE TABLE session_inbox(value TEXT);
         INSERT INTO session VALUES ('ses_kept', 'committed history');
         INSERT INTO cached_auth_tokens VALUES ('fixture private token');
         INSERT INTO session_inbox VALUES ('fixture pending turn');",
    )
    .unwrap();
    assert!(db_dir.join("opencode.db-wal").metadata().unwrap().len() > 0);

    let source = Source::generate().unwrap();
    let key = RecoveryKey::generate().unwrap();
    let id = PointId::generate(Reason::Wipe, AT).unwrap();
    let store = DiskStore::open(&disk, &home, &source).unwrap();
    service(&home)
        .export(&store, &source, &key, &id, AT, &authority())
        .unwrap();
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM cached_auth_tokens", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM session_inbox", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    drop(db);
    fs::rename(&home, scratch.path().join("old-disk")).unwrap();
    service(&replacement)
        .restore(&store, &source, &key, &id, &authority())
        .unwrap();
    let db = Connection::open(replacement.join("data/opencode/opencode.db")).unwrap();
    assert_eq!(
        db.query_row(
            "SELECT title FROM session WHERE id = 'ses_kept'",
            [],
            |row| row.get::<_, String>(0)
        )
        .unwrap(),
        "committed history"
    );
    for table in ["cached_auth_tokens", "session_inbox"] {
        assert_eq!(
            db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}

#[test]
fn native_opencode_backup_contains_current_owned_history_not_terminal_data() {
    use rusqlite::Connection;
    use serde_json::json;
    let scratch = tempfile::tempdir().unwrap();
    let home = directory(scratch.path(), "source");
    let replacement = directory(scratch.path(), "replacement");
    let disk = directory(scratch.path(), "disk");
    let native_dir = directory(scratch.path(), "terminal");
    let native_path = native_dir.join("opencode.db");

    // The private engine database remains for rollback, but must no longer
    // supply the live backup. The shared native database owns newer history.
    let old = Connection::open(directory(&home, "data/opencode").join("opencode.db")).unwrap();
    old.execute_batch("CREATE TABLE session_v2(id TEXT PRIMARY KEY, title TEXT);
        INSERT INTO session_v2 VALUES('ses_migrated','stale private history');").unwrap();
    let native = Connection::open(&native_path).unwrap();
    native.execute_batch(r#"
        PRAGMA journal_mode=WAL;
        PRAGMA wal_autocheckpoint=0;
        CREATE TABLE migration(id TEXT PRIMARY KEY,time_completed INTEGER NOT NULL);
        CREATE TABLE project(id TEXT PRIMARY KEY, worktree TEXT, vcs TEXT, name TEXT, time_created INTEGER,
          time_updated INTEGER, time_initialized INTEGER, time_active INTEGER, time_archived INTEGER,
          sandboxes TEXT, commands TEXT);
        CREATE TABLE session_v2(id TEXT PRIMARY KEY, project_id TEXT REFERENCES project(id), workspace_id TEXT,
          parent_id TEXT, fork_session_id TEXT, fork_boundary TEXT, slug TEXT, directory TEXT, path TEXT, title TEXT,
          version TEXT, share_url TEXT, summary_additions INTEGER, summary_deletions INTEGER, summary_files INTEGER,
          summary_diffs TEXT, metadata TEXT, cost REAL, tokens_input INTEGER, tokens_output INTEGER,
          tokens_reasoning INTEGER, tokens_cache_read INTEGER, tokens_cache_write INTEGER, revert TEXT,
          permission TEXT, agent TEXT, model TEXT, time_created INTEGER, time_updated INTEGER, time_busy INTEGER,
          time_idle INTEGER, time_viewed INTEGER, idle_outcome TEXT, time_compacting INTEGER, time_archived INTEGER,
          time_suspended INTEGER, resume_attempts INTEGER);
        CREATE TABLE session_message(id TEXT PRIMARY KEY,session_id TEXT REFERENCES session_v2(id) ON DELETE CASCADE,
          type TEXT,seq INTEGER,time_created INTEGER,time_updated INTEGER,data TEXT);
        CREATE TABLE session_part(message_id TEXT REFERENCES session_message(id) ON DELETE CASCADE, session_id TEXT REFERENCES session_v2(id) ON DELETE CASCADE,
          ordinal INTEGER,type TEXT,call_id TEXT,time_created INTEGER,time_updated INTEGER,data TEXT);
        CREATE TABLE blob(hash TEXT PRIMARY KEY,mime TEXT,bytes INTEGER,width INTEGER,height INTEGER,data BLOB,time_created INTEGER);
        CREATE TABLE blob_ref(session_id TEXT REFERENCES session_v2(id) ON DELETE CASCADE,message_id TEXT,
          hash TEXT REFERENCES blob(hash),seq INTEGER);
        CREATE TABLE credential(value TEXT);
        CREATE TABLE account(access_token TEXT);
        CREATE TABLE kv(key TEXT,value TEXT);
        CREATE TABLE session_inbox(session_id TEXT,payload TEXT);
        CREATE TABLE instruction_state(session_id TEXT,epoch_start INTEGER,through_seq INTEGER,initial_values TEXT,current_values TEXT);
        CREATE TABLE instruction_blob(hash TEXT,value TEXT);
        INSERT INTO migration VALUES('fixture-version',1);
        INSERT INTO project(id,worktree,name,sandboxes,commands) VALUES
          ('project_owned','/work','Shared project','["/terminal-only"]','terminal command'),
          ('project_other','/terminal-private','Terminal only','[]','secret command');
        INSERT INTO session_v2(id,project_id,title,parent_id,permission,share_url) VALUES
          ('ses_migrated','project_owned','latest migrated history',NULL,'temporary approval','private share token'),
          ('ses_child','project_owned','owned child','ses_migrated',NULL,NULL),
          ('ses_native','project_owned','new agent history',NULL,NULL,NULL),
          ('ses_native_child','project_owned','owned adapter child','ses_native',NULL,NULL),
          ('ses_removed','project_owned','already deleted in Kuvo',NULL,NULL,NULL),
          ('ses_terminal','project_owned','terminal conversation sharing project',NULL,NULL,NULL),
          ('ses_terminal_child','project_owned','terminal child of Kuvo parent','ses_migrated',NULL,NULL),
          ('ses_grok','project_other','unrelated ACP native identifier',NULL,NULL,NULL);
        INSERT INTO session_message(id,session_id,type,data) VALUES
          ('msg_kept','ses_migrated','user','{"text":"latest message"}'),
          ('msg_child','ses_child','assistant','{"text":"child message"}'),
          ('msg_new','ses_native','assistant','{"text":"new message"}'),
          ('msg_terminal','ses_terminal','user','{"text":"private terminal message"}'),
          ('msg_grok','ses_grok','user','{"text":"not OpenCode-owned"}');
        INSERT INTO session_part(message_id,session_id,ordinal,type,data) VALUES
          ('msg_new','ses_native',0,'text','{"text":"owned part"}'),
          ('msg_terminal','ses_terminal',0,'text','{"text":"private part"}');
        INSERT INTO blob VALUES ('owned-blob','image/png',2,1,1,X'1122',0),
          ('terminal-blob','image/png',2,1,1,X'3344',0);
        INSERT INTO blob_ref VALUES ('ses_native','msg_new','owned-blob',1),
          ('ses_terminal','msg_terminal','terminal-blob',1);
        INSERT INTO credential VALUES ('fixture-secret-native-key');
        INSERT INTO account VALUES ('fixture-secret-native-access-token');
        INSERT INTO kv VALUES ('other','fixture terminal settings');
        INSERT INTO session_inbox VALUES ('ses_native','pending native turn');
        INSERT INTO instruction_state VALUES ('ses_native',0,1,'{"source":"owned-hash"}','{}');
        INSERT INTO instruction_blob VALUES ('owned-hash','"owned instruction"'),('terminal-hash','"terminal instruction"');
    "#).unwrap();
    write(&home, "data/opencode-native-migration.json", &serde_json::to_vec(&json!({
        "version": 1, "complete": true, "source": home.join("data/opencode/opencode.db"),
        "database": native_path, "sessions": ["ses_migrated", "ses_child"],
    })).unwrap());
    write(&home, "agents/sessions/ses_kuvo/agent.json",
        br#"{"threads":{"opencode-agent":{"state":{"opencodeSession":"ses_native"}}}}"#);
    write(&home, "agents/sessions/ses_native_child/session.json",
        br#"{"formatVersion":1,"id":"ses_native_child","parentID":"ses_kuvo","metadata":{"kuvoSubagent":true,"kuvoAgent":"opencode"}}"#);
    write(&home, "data/opencode-removed-sessions/ses_removed", b"");
    write(&home, "agents/sessions/ses_removed_local/agent.json",
        br#"{"threads":{"opencode-agent":{"state":{"opencodeSession":"ses_removed"}}}}"#);
    write(&home, "agents/sessions/ses_removed_local/messages.json", br#"["must not return"]"#);
    write(&home, "agents/sessions/ses_grok_agent/agent.json",
        br#"{"threads":{"grok-cli":{"state":{"acpSession":"ses_grok"}}}}"#);

    let source = Source::generate().unwrap();
    let key = RecoveryKey::generate().unwrap();
    let id = PointId::generate(Reason::Wipe, AT).unwrap();
    let store = DiskStore::open(&disk, &home, &source).unwrap();
    service(&home).export(&store, &source, &key, &id, AT, &authority()).unwrap();
    assert_eq!(native.query_row("SELECT count(*) FROM session_v2", [], |row| row.get::<_, i64>(0)).unwrap(), 8);
    assert_eq!(native.query_row("SELECT count(*) FROM credential", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
    assert_eq!(old.query_row("SELECT title FROM session_v2", [], |row| row.get::<_, String>(0)).unwrap(), "stale private history");

    // Restore through the real backup service as a replacement which has not
    // cut over yet. The local migration marker is not portable; it will use
    // this private archive as the source for its own one-way import.
    service(&replacement).restore(&store, &source, &key, &id, &authority()).unwrap();
    assert!(!replacement.join("data/opencode-native-migration.json").exists());
    assert!(!replacement.join("agents/sessions/ses_removed_local").exists());
    let restored = Connection::open(replacement.join("data/opencode/opencode.db")).unwrap();
    let list = |sql: &str| restored.prepare(sql).unwrap().query_map([], |row| row.get::<_, String>(0))
        .unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
    assert_eq!(list("SELECT id FROM session_v2 ORDER BY id"), ["ses_child", "ses_migrated", "ses_native", "ses_native_child"]);
    assert_eq!(list("SELECT title FROM session_v2 WHERE id='ses_migrated'"), ["latest migrated history"]);
    assert_eq!(list("SELECT id FROM session_message ORDER BY id"), ["msg_child", "msg_kept", "msg_new"]);
    assert_eq!(list("SELECT message_id FROM session_part"), ["msg_new"]);
    assert_eq!(list("SELECT hash FROM blob"), ["owned-blob"]);
    assert_eq!(list("SELECT hash FROM instruction_blob"), ["owned-hash"]);
    assert_eq!(list("SELECT id FROM project"), ["project_owned"]);
    assert_eq!(list("SELECT sandboxes FROM project"), ["[]"]);
    assert_eq!(restored.query_row("SELECT count(*) FROM session_v2 WHERE permission IS NOT NULL OR share_url IS NOT NULL", [], |row| row.get::<_, i64>(0)).unwrap(), 0);
    for table in ["credential","account","kv","session_inbox"] {
        assert_eq!(restored.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get::<_, i64>(0)).unwrap(), 0);
    }

    // A moved Kuvo session can have a different native ID. A restore fence
    // must scrub its native data too, not only hold its agent record.
    struct Moved;
    impl kuvo_setup::backup::Authority for Moved {
        fn capture(&self, source: Source, point: kuvo_setup::backup::RestorePoint)
            -> kuvo_setup::backup::Result<kuvo_setup::backup::Manifest> {
            kuvo_setup::backup::Authority::capture(&authority(), source, point)
        }
        fn authorize_restore(&self, manifest: &kuvo_setup::backup::Manifest) -> kuvo_setup::backup::Result<()> {
            kuvo_setup::backup::Authority::authorize_restore(&authority(), manifest)
        }
        fn fenced_sessions(&self, _: &kuvo_setup::backup::Manifest) -> kuvo_setup::backup::Result<Vec<String>> {
            Ok(vec!["ses_kuvo".into()])
        }
        fn restore_entry(&self, _: &kuvo_setup::backup::Manifest, name: &str, _: &Path) -> kuvo_setup::backup::Result<bool> {
            Ok(!name.starts_with("agents/sessions/ses_kuvo/"))
        }
    }
    let moved = directory(scratch.path(), "moved-replacement");
    service(&moved).restore(&store, &source, &key, &id, &Moved).unwrap();
    let moved_db = Connection::open(moved.join("data/opencode/opencode.db")).unwrap();
    assert_eq!(moved_db.query_row("SELECT count(*) FROM session_v2 WHERE id='ses_native'", [], |row| row.get::<_, i64>(0)).unwrap(), 0);
    assert_eq!(moved_db.query_row("SELECT count(*) FROM blob", [], |row| row.get::<_, i64>(0)).unwrap(), 0);
    assert_eq!(moved_db.query_row("SELECT count(*) FROM instruction_blob", [], |row| row.get::<_, i64>(0)).unwrap(), 0);

    // If the replacement already has a live native store, restore must never
    // overwrite it, or install an ignored private database and claim success.
    let live = directory(scratch.path(), "live-replacement");
    write(&live, "data/opencode-native-migration.json", &serde_json::to_vec(&json!({
        "version": 1, "complete": true, "database": native_path, "sessions": [],
    })).unwrap());
    let recovery = service(&live).restore(&store, &source, &key, &id, &authority()).unwrap();
    assert!(recovery.unavailable.iter().any(|item| item.entry == "engine/opencode.db"));
    assert!(!live.join("data/opencode/opencode.db").exists());
    assert!(live.join("backup/recovered").join(id.to_string()).join("engine/opencode.db").is_file());
    assert_eq!(native.query_row("SELECT count(*) FROM credential", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
}

#[test]
fn restore_reopens_external_attachments_and_group_recaps_and_reports_pruned_versions() {
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};

    let scratch = tempfile::tempdir().unwrap();
    let home = directory(scratch.path(), "source");
    let replacement = directory(scratch.path(), "target");
    let external = directory(scratch.path(), "external");
    let replacement_external = directory(scratch.path(), "target-external");
    let disk = directory(scratch.path(), "disk");
    let source = Source::generate().unwrap();
    let key = RecoveryKey::generate().unwrap();
    let id = PointId::generate(Reason::Wipe, AT).unwrap();
    let store = DiskStore::open(&disk, &home, &source).unwrap();
    let service = |home: &Path, attachments: &Path| {
        Backups::with_environment(
            Home::new(home.to_owned()).unwrap(),
            &[(
                "KUVO_MAC_ATTACHMENTS".into(),
                attachments.as_os_str().to_owned(),
            )]
            .into(),
        )
    };
    let file = "ses_fixture/msg_upload/.keep";
    let proof = [3, 0, 255];
    write(&external, file, &proof);
    let occupied = "ses_fixture/msg_upload/occupied.bin";
    let missing = "ses_fixture/msg_upload/expired.bin";
    write(&external, occupied, b"saved bytes");
    write(&replacement_external, occupied, b"replacement bytes");
    let agent = "agents/sessions/ses_fixture/messages.json";
    let parts: Vec<_> = [file, occupied, missing]
        .iter()
        .map(|leaf| json!({ "type": "file", "url": external.join(leaf) }))
        .collect();
    write(
        &home,
        agent,
        json!([{ "parts": parts }]).to_string().as_bytes(),
    );
    let transcript = "bots/bot_a/groups/prefix-grp_a.md";
    write(&home, transcript, b"Private transcript");
    let memory = |root: &Path| {
        json!({
            "bot_a": {
                "peer/grp_a": { "name": "Elsewhere", "recap": "Decision", "file": root.join(transcript), "at": 1 },
                "peer/grp_b": { "forgotten": true, "at": 2 },
            }
        })
    };
    write(
        &home,
        "groups/peer-memory.json",
        memory(&home).to_string().as_bytes(),
    );
    let journal = "artifacts/log/fixture.jsonl";
    let hash = hex::encode(Sha256::digest(b"latest artifact bytes"));
    let copy = format!("artifacts/copies/{}/{hash}", &hash[..2]);
    write(&home, &copy, b"latest artifact bytes");
    let artifact = |v| json!({ "formatVersion": 1, "a": { "id": "art_fixture" }, "v": v });
    let log = [
        artifact(json!({ "n": 1, "kept": false, "status": "superseded" })),
        artifact(json!({ "n": 2, "kept": true, "size": 21, "hash": format!("sha256:{hash}") })),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n")
        + "\n";
    write(&home, journal, log.as_bytes());
    service(&home, &external)
        .export(&store, &source, &key, &id, AT, &authority())
        .unwrap();
    let restored = service(&replacement, &replacement_external)
        .restore(&store, &source, &key, &id, &authority())
        .unwrap();
    assert_eq!(restored.unavailable.len(), 3);
    assert_eq!(
        restored.unavailable[0].entry,
        "artifacts/art_fixture/versions/1"
    );
    assert_eq!(
        restored.unavailable[0].reason,
        "artifact version bytes were not kept at the restore point"
    );
    assert!(
        restored
            .unavailable
            .iter()
            .any(|item| item.entry == format!("macAttachments/{occupied}")
                && item.reason
                    == "existing local attachment; recovered copy stored at a separate address")
    );
    assert!(restored.unavailable.iter().any(|item|
        item.entry == format!("macAttachments/{missing}")
        && item.reason == "referenced session attachment has no restored copy (missing, expired or moved)"));
    assert_eq!(
        fs::read(replacement.join(transcript)).unwrap(),
        fs::read(home.join(transcript)).unwrap()
    );
    let recovered: Value =
        serde_json::from_slice(&fs::read(replacement.join("groups/peer-memory.json")).unwrap())
            .unwrap();
    assert_eq!(recovered, memory(&replacement));
    let located = replacement_external.join(file);
    assert_eq!(fs::read(located).unwrap(), proof);
    let messages: Value =
        serde_json::from_slice(&fs::read(replacement.join(agent)).unwrap()).unwrap();
    assert_eq!(
        messages[0]["parts"][0]["url"],
        json!(replacement_external.join(file))
    );
    let replaced = Path::new(messages[0]["parts"][1]["url"].as_str().unwrap());
    assert!(replaced.starts_with(replacement.join("attachments")));
    assert_eq!(fs::read(replaced).unwrap(), b"saved bytes");
    assert_eq!(
        fs::read(replacement_external.join(occupied)).unwrap(),
        b"replacement bytes"
    );
    let unavailable = Path::new(messages[0]["parts"][2]["url"].as_str().unwrap());
    assert!(
        unavailable.starts_with(
            replacement
                .join("backup/recovered")
                .join(id.to_string())
                .join("unavailable-attachments")
        )
    );
    assert!(!unavailable.exists());
    assert_eq!(
        fs::read(replacement.join(copy)).unwrap(),
        b"latest artifact bytes"
    );
    assert_eq!(fs::read(replacement.join(journal)).unwrap(), log.as_bytes());
}

#[test]
fn an_unfinished_layout_change_publishes_no_point() {
    let scratch = tempfile::tempdir().unwrap();
    let home = directory(scratch.path(), "source");
    let disk = directory(scratch.path(), "disk");
    let source = Source::generate().unwrap();
    let key = RecoveryKey::generate().unwrap();
    let id = PointId::generate(Reason::Update, AT).unwrap();
    let store = DiskStore::open(&disk, &home, &source).unwrap();
    write(
        &home,
        "folder-version.json",
        br#"{"version":6,"upgradingTo":7}"#,
    );
    assert!(
        service(&home)
            .export(&store, &source, &key, &id, AT, &authority())
            .is_err()
    );
    assert!(store.list().unwrap().is_empty());
    write(&home, "folder-version.json", br#"{"version":7}"#);
    write(&home, "run/update-trial", b"test release");
    let during = service(&home)
        .export(&store, &source, &key, &id, AT, &authority())
        .unwrap_err();
    assert!(during.to_string().contains("Wait for the update to finish"));
    assert!(store.list().unwrap().is_empty());
    fs::remove_file(home.join("run/update-trial")).unwrap();
    let point = service(&home)
        .export(&store, &source, &key, &id, AT, &authority())
        .unwrap();
    assert_eq!(point.version, 7);
    assert_eq!(store.list().unwrap(), [id]);
}

#[test]
fn an_incomplete_queue_payload_blocks_publication() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use serde_json::json;
    use sha2::{Digest, Sha256};

    let scratch = tempfile::tempdir().unwrap();
    let home = directory(scratch.path(), "source");
    let disk = directory(scratch.path(), "disk");
    let replacement = directory(scratch.path(), "replacement");
    let item = "wqi_aaaaaaaaaaaaaaaaaaaa";
    let payload = "managed file";
    let manifest = json!({ "items": [{ "id": item, "removed": true, "files": [{
        "name": ".draft.tmp", "size": payload.len(),
        "sha256": URL_SAFE_NO_PAD.encode(Sha256::digest(payload.as_bytes())),
    }] }] });
    write(
        &home,
        "run/work-queue/queues/usr_you.json",
        manifest.to_string().as_bytes(),
    );
    let source = Source::generate().unwrap();
    let key = RecoveryKey::generate().unwrap();
    let id = PointId::generate(Reason::Wipe, AT).unwrap();
    let store = DiskStore::open(&disk, &home, &source).unwrap();
    let missing = service(&home)
        .export(&store, &source, &key, &id, AT, &authority())
        .unwrap_err();
    assert!(
        missing
            .to_string()
            .contains("Work Queue attachment missing or unreadable")
    );
    assert!(store.list().unwrap().is_empty());

    let relative = format!("run/work-queue/files/{item}/.draft.tmp");
    write(&home, &relative, b"short");
    let short = service(&home)
        .export(&store, &source, &key, &id, AT, &authority())
        .unwrap_err();
    assert!(
        short
            .to_string()
            .contains("Work Queue attachment size differs from its record")
    );
    assert!(store.list().unwrap().is_empty());

    write(&home, &relative, b"changed file");
    let changed = service(&home)
        .export(&store, &source, &key, &id, AT, &authority())
        .unwrap_err();
    assert!(
        changed
            .to_string()
            .contains("Attachment changed during export")
    );
    assert!(store.list().unwrap().is_empty());

    write(&home, &relative, payload.as_bytes());
    service(&home)
        .export(&store, &source, &key, &id, AT, &authority())
        .unwrap();
    service(&replacement)
        .restore(&store, &source, &key, &id, &authority())
        .unwrap();
    assert_eq!(
        fs::read(replacement.join(&relative)).unwrap(),
        payload.as_bytes()
    );
    assert_eq!(
        fs::read(replacement.join("run/work-queue/queues/usr_you.json")).unwrap(),
        manifest.to_string().as_bytes()
    );
}

#[test]
fn daily_retention_keeps_one_point_on_each_of_the_last_thirty_days() {
    use kuvo_setup::backup::expired_points;

    const DAY: i64 = 86_400_000;
    let point = |reason, at| PointId::generate(reason, at).unwrap();
    let mut existing: Vec<_> = (0..=30)
        .map(|days| point(Reason::Daily, AT - DAY * days))
        .collect();
    let aged_out = existing[30].clone();
    let superseded = existing[0].clone();
    let newer = point(Reason::Daily, AT + 1);
    let update = point(Reason::Update, AT - DAY * 30);
    let vault = point(Reason::Vault, AT - DAY * 31);
    let future = point(Reason::Daily, AT + DAY);
    existing.extend([newer.clone(), update.clone(), vault.clone()]);
    let deleted = expired_points(&existing, AT).unwrap();
    assert_eq!(deleted, vec![superseded, aged_out, update]);
    assert!(!deleted.contains(&vault));
    assert!(!deleted.contains(&newer));
    assert!(expired_points(&[future], AT).unwrap().is_empty());
}

#[tokio::test]
async fn wipe_exports_match_the_selected_bytes_before_recording_verification() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use kuvo_setup::backup::WipeExport;
    use sha2::{Digest, Sha256};
    use std::{cell::Cell, collections::BTreeMap};

    let scratch = tempfile::tempdir().unwrap();
    let home = directory(scratch.path(), "source");
    let disk = directory(scratch.path(), "disk");
    let leaf = "attachments/ses_a/msg_a/proof.bin";
    let source = Source::generate().unwrap();
    let key = RecoveryKey::generate().unwrap();
    let id = PointId::generate(Reason::Wipe, AT).unwrap();
    let store = DiskStore::open(&disk, &home, &source).unwrap();
    let backup = service(&home);
    let hashes = BTreeMap::from([(
        leaf.into(),
        URL_SAFE_NO_PAD.encode(Sha256::digest(b"proof")),
    )]);
    let plan = || WipeExport {
        source: &source,
        id: &id,
        at: AT,
        key: &key,
        projects: &[],
        attachment_hashes: Some(&hashes),
    };
    for (bytes, message) in [
        (None, "Attachment omitted during export: "),
        (Some(b"other"), "Attachment changed during export: "),
    ] {
        if let Some(bytes) = bytes {
            write(&home, leaf, bytes);
        }
        let error = backup
            .export_before_wipe(&store, plan(), &authority(), || Ok(()))
            .unwrap_err();
        assert_eq!(error.to_string(), format!("{message}{leaf}."));
        assert!(store.list().unwrap().is_empty());
    }
    write(&home, leaf, b"proof");
    let added = "attachments/ses_a/msg_a/new.bin";
    write(&home, added, b"new");
    let error = backup
        .export_before_wipe(&store, plan(), &authority(), || Ok(()))
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("Attachment added during export: {added}.")
    );
    fs::remove_file(home.join(added)).unwrap();

    let scans = Cell::new(0);
    for _ in 0..2 {
        backup
            .export_before_wipe(&store, plan(), &authority(), || {
                scans.set(scans.get() + 1);
                Ok(())
            })
            .unwrap();
    }
    assert_eq!(scans.get(), 1);
    assert_eq!(store.list().unwrap(), std::slice::from_ref(&id));
    let receipt = home.join("verified");
    let wrong = RecoveryKey::generate().unwrap();
    assert!(
        backup
            .verify_for_wipe(&store, &source, &wrong, &id, || {
                fs::write(&receipt, b"unexpected")?;
                Ok(())
            })
            .is_err()
    );
    assert!(!receipt.exists());
    backup
        .verify_for_wipe(&store, &source, &key, &id, || {
            fs::write(&receipt, b"verified")?;
            Ok(())
        })
        .unwrap();
    assert_eq!(fs::read(receipt).unwrap(), b"verified");

    let setup = kuvo_setup::SetupRuntime::prepare(
        &home,
        "Wipe source".into(),
        false,
        Some("ws://127.0.0.1:1".into()),
    )
    .await
    .unwrap()
    .start(None)
    .unwrap();
    let mut routes = kuvo_server::Registry::new();
    let resident = kuvo_setup::backup::routes::register(
        &mut routes,
        Home::new(home.clone()).unwrap(),
        scratch.path().into(),
        setup.handle(),
        None,
        None,
        None,
        None,
    );
    let mut config = serde_json::json!({
        "version": 1, "enabled": true, "source": source, "key": key.expose(), "projects": [],
        "dest": { "kind": "disk", "path": disk }, "disk": 0,
    });
    let configuration = "backup/configuration.json";
    let device = kuvo_store::files::file_stamp(&disk)
        .unwrap()
        .unwrap()
        .device;
    config["disk"] = (device ^ 1).into();
    write(&home, configuration, &serde_json::to_vec(&config).unwrap());
    assert_eq!(
        resident
            .verify_configured_wipe(&source, &id, || Ok(()))
            .unwrap_err()
            .to_string(),
        "Reconnect the selected backup disk."
    );
    config["disk"] = device.into();
    write(&home, configuration, &serde_json::to_vec(&config).unwrap());
    let receipt = resident
        .verify_configured_wipe(&source, &id, || Ok("configured point verified"))
        .unwrap();
    assert_eq!(receipt, "configured point verified");
}

#[test]
fn the_beta_copy_is_complete_before_publication_and_unchanged_on_retry() {
    let scratch = tempfile::tempdir().unwrap();
    let home = directory(scratch.path(), "source");
    write(&home, "folder-version.json", br#"{"version":23}"#);
    let beta_archive = "backups/beta/archive.kuvo";
    let beta_config = "backup/configuration.json";
    let wrapped_key = "box/vault/key.json";
    write(&home, beta_archive, b"the beta ciphertext");
    write(&home, beta_config, b"the beta recovery configuration");
    write(&home, wrapped_key, b"the beta wrapped key");
    let stale = "backups/.before-rust-stage-interrupted/incomplete";
    write(&home, stale, b"no published copy");
    #[cfg(unix)]
    std::os::unix::fs::symlink("configuration.json", home.join("backup/current")).unwrap();

    let backup = service(&home);
    let copy = backup.preserve_before_rust().unwrap();
    assert_eq!(copy, home.join("backups/before-rust"));
    for file in [beta_archive, beta_config, wrapped_key] {
        assert_eq!(
            fs::read(copy.join(file)).unwrap(),
            fs::read(home.join(file)).unwrap(),
            "{file}"
        );
    }
    #[cfg(unix)]
    assert_eq!(
        fs::read_link(copy.join("backup/current")).unwrap(),
        Path::new("configuration.json")
    );
    assert!(!copy.join("backups/before-rust").exists());
    assert!(!home.join(stale).exists());
    assert!(!copy.join(stale).exists());
    write(&home, beta_config, b"the Rust configuration");
    assert_eq!(backup.preserve_before_rust().unwrap(), copy);
    assert_eq!(
        fs::read(copy.join(beta_config)).unwrap(),
        b"the beta recovery configuration"
    );
}

#[test]
fn a_beta_home_the_rust_box_cannot_open_is_neither_copied_nor_switched() {
    let scratch = tempfile::tempdir().unwrap();
    let home = directory(scratch.path(), "source");
    let setup = |managed: bool, checkpointed: bool| {
        serde_json::to_vec(&serde_json::json!({"setup": {
            "id": "set_beta", "epoch": 1, "primary": "key", "sign": "sign", "role": "primary",
            "managed": managed, "checkpointed": checkpointed,
        }}))
        .unwrap()
    };
    let refused = |home: &Path| {
        let message = ready_for_rust(&Home::new(home.to_owned()).unwrap())
            .unwrap_err()
            .to_string();
        assert!(message.contains("tries again on its own"), "{message}");
        let copy = service(home).preserve_before_rust().unwrap_err().to_string();
        assert_eq!(copy, message);
        assert!(!home.join("backups/before-rust").exists());
    };
    // A setup the beta hasn't converted yet: the beta converts it, the update comes back.
    write(&home, "folder-version.json", br#"{"version":23}"#);
    write(&home, "run/link.json", &setup(true, false));
    refused(&home);
    write(&home, "run/link.json", &setup(false, false));
    refused(&home);
    // A layout step the beta has under way.
    write(&home, "run/link.json", &setup(true, true));
    write(&home, "folder-version.json", br#"{"version":22,"upgradingTo":23}"#);
    refused(&home);
    write(&home, "folder-version.json", br#"{"version":23}"#);
    ready_for_rust(&Home::new(home.clone()).unwrap()).unwrap();
    assert!(service(&home).preserve_before_rust().unwrap().is_dir());
}

/// Every entry under `root` but the home's backups, temporary files and caches: its bytes or
/// where it links.
fn tree(root: &Path) -> std::collections::BTreeMap<PathBuf, Result<Vec<u8>, PathBuf>> {
    fn walk(
        root: &Path,
        folder: &Path,
        seen: &mut std::collections::BTreeMap<PathBuf, Result<Vec<u8>, PathBuf>>,
    ) {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let relative = path.strip_prefix(root).unwrap().to_owned();
            if ["backups", "tmp", "cache"].iter().any(|left| relative == Path::new(left)) {
                continue;
            }
            let kind = fs::symlink_metadata(&path).unwrap().file_type();
            if kind.is_symlink() {
                seen.insert(relative, Err(fs::read_link(&path).unwrap()));
            } else if kind.is_dir() {
                seen.insert(relative, Ok(b"folder".to_vec()));
                walk(root, &path, seen);
            } else {
                seen.insert(relative, Ok(fs::read(&path).unwrap()));
            }
        }
    }
    let mut seen = std::collections::BTreeMap::new();
    walk(root, root, &mut seen);
    seen
}

/// The bulk of the switch's copy is made while the beta still runs; with it stopped, only what
/// changed since that copy began is copied again, and the copy is the home exactly.
#[test]
fn the_switch_copy_made_while_the_beta_runs_finishes_with_what_changed() {
    let scratch = tempfile::tempdir().unwrap();
    let home = directory(scratch.path(), "source");
    write(&home, "folder-version.json", br#"{"version":23}"#);
    write(&home, "engine/2.2.6/opencode", &vec![7; 300_000]);
    write(&home, "data/opencode/opencode.db", b"page one, page two");
    write(&home, "agents/sessions/ses_a/messages.json", b"[1]");
    write(&home, "agents/sessions/ses_b/todo.json", b"[]");
    write(&home, "agents/sessions/ses_c", b"a file, then a folder");
    write(&home, "backup/configuration.json", b"beta configuration");
    // Temporary files (a worktree's build output among them) and caches: left out.
    write(&home, "tmp/worktree/target/debug/build.o", &vec![1; 100_000]);
    write(&home, "cache/bun/package.tgz", b"cached");
    #[cfg(unix)]
    std::os::unix::fs::symlink("configuration.json", home.join("backup/current")).unwrap();
    // (Written a while before the switch, as a home's files are: the file system's clock, which
    // may count in coarse steps, has moved on since.)
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let changed = |path: &Path| {
            let meta = fs::symlink_metadata(path).unwrap();
            (meta.ctime(), meta.ctime_nsec())
        };
        let written = changed(&home.join("backup/current"));
        let probe = scratch.path().join("probe");
        while {
            fs::write(&probe, b"").unwrap();
            changed(&probe) <= written
        } {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    let backup = service(&home);
    backup.prepare_before_rust().unwrap();
    #[cfg(unix)]
    let prepared = home.join("backups/.before-rust-stage-prepared/before-rust");
    #[cfg(unix)]
    let inode = |path: &Path| std::os::unix::fs::MetadataExt::ino(&fs::metadata(path).unwrap());
    // A Mac too: it clones the copy while the beta runs, not once it has stopped.
    #[cfg(unix)]
    let engine = inode(&prepared.join("engine/2.2.6/opencode"));
    // A try cut short after its copy began: the next one carries on from it.
    backup.prepare_before_rust().unwrap();
    #[cfg(unix)]
    assert_eq!(inode(&prepared.join("engine/2.2.6/opencode")), engine);

    // The beta writes on: the same size in place, a removal, a new one, a link, a file made a folder.
    write(&home, "data/opencode/opencode.db", b"page one, page TWO");
    fs::remove_file(home.join("agents/sessions/ses_b/todo.json")).unwrap();
    write(&home, "agents/sessions/ses_d/session.json", b"{}");
    fs::remove_file(home.join("agents/sessions/ses_c")).unwrap();
    write(&home, "agents/sessions/ses_c/session.json", b"{}");
    #[cfg(unix)]
    {
        fs::remove_file(home.join("backup/current")).unwrap();
        std::os::unix::fs::symlink("elsewhere.json", home.join("backup/current")).unwrap();
    }

    let copy = backup.preserve_before_rust().unwrap();
    assert_eq!(tree(&copy), tree(&home));
    assert!(!copy.join("tmp").exists(), "temporary files are left out");
    assert!(!copy.join("cache").exists(), "caches are left out");
    assert!(!home.join("backups/.before-rust-stage-prepared").exists());
    #[cfg(unix)]
    assert_eq!(inode(&copy.join("engine/2.2.6/opencode")), engine, "unchanged: not copied again");
    // Published: kept as it is on every later try, and nothing is prepared again.
    write(&home, "agents/sessions/ses_a/messages.json", b"[1, 2]");
    backup.prepare_before_rust().unwrap();
    assert!(!home.join("backups/.before-rust-stage-prepared").exists());
    assert_eq!(backup.preserve_before_rust().unwrap(), copy);
    assert_eq!(fs::read(copy.join("agents/sessions/ses_a/messages.json")).unwrap(), b"[1]");
}

/// A disk without room for the copy: said in plain words before anything is copied (or the
/// beta stopped), and the copy goes ahead once there's room.
#[test]
fn a_disk_without_room_for_the_switch_copy_says_what_to_free_and_copies_nothing() {
    let scratch = tempfile::tempdir().unwrap();
    let home = directory(scratch.path(), "source");
    write(&home, "folder-version.json", br#"{"version":23}"#);
    write(&home, "data/opencode/opencode.db", &vec![3; 3 << 20]);
    let backup = service(&home);
    let prepared = home.join("backups/.before-rust-stage-prepared");
    let message = backup
        .prepare_before_rust_within(Some(100 << 20))
        .unwrap_err()
        .to_string();
    assert!(message.contains("There isn’t room on this computer to update Kuvo"), "{message}");
    assert!(message.contains("GB free, and 0 GB is"), "{message}");
    assert!(message.contains("carries on by itself"), "{message}");
    assert!(!prepared.exists(), "nothing copied");
    backup.prepare_before_rust_within(Some(u64::MAX)).unwrap();
    #[cfg(unix)]
    assert!(prepared.join("done").is_file());
}

/// The switch copy of a home of over a million small files (KUVO_TEST_SWITCH_FILES of them):
/// with the beta stopped, only what changed is copied and flushed. Its seconds are printed.
/// Run on its own: `cargo test -p kuvo_setup --test backups -- --ignored --nocapture million`.
#[test]
#[ignore = "minutes and a million files"]
#[cfg(unix)]
fn the_switch_copy_of_a_million_files_stops_the_beta_only_for_what_changed() {
    use std::time::Instant;
    let count: usize = std::env::var("KUVO_TEST_SWITCH_FILES")
        .ok()
        .and_then(|count| count.parse().ok())
        .unwrap_or(1_100_000);
    let scratch = tempfile::tempdir().unwrap();
    let home = directory(scratch.path(), "source");
    write(&home, "folder-version.json", br#"{"version":23}"#);
    let started = Instant::now();
    for folder in 0..count.div_ceil(1000) {
        let path = home.join(format!("agents/snapshots/{:03}/objects/{folder:04}", folder % 600));
        fs::create_dir_all(&path).unwrap();
        for file in 0..1000.min(count - folder * 1000) {
            fs::write(path.join(format!("{file:038x}")), format!("object {folder} {file}")).unwrap();
        }
    }
    write(&home, "tmp/build/output.o", &vec![1; 1 << 20]);
    println!("made {count} files in {:.1}s", started.elapsed().as_secs_f64());
    std::thread::sleep(std::time::Duration::from_millis(20));
    let backup = service(&home);
    let started = Instant::now();
    backup.prepare_before_rust().unwrap();
    let prepared = started.elapsed().as_secs_f64();
    let inode = |path: &Path| std::os::unix::fs::MetadataExt::ino(&fs::metadata(path).unwrap());
    let sample = "agents/snapshots/007/objects/0007/0000000000000000000000000000000000000a";
    let kept = inode(&home.join("backups/.before-rust-stage-prepared/before-rust").join(sample));
    // The beta writes on while it runs, then stops.
    for file in 0..100 {
        write(&home, &format!("agents/sessions/ses_{file}/messages.json"), b"[1]");
    }
    write(&home, "agents/snapshots/000/objects/0000/changed", b"after the copy began");
    let started = Instant::now();
    let copy = backup.preserve_before_rust().unwrap();
    let stopped = started.elapsed().as_secs_f64();
    println!("copied while the beta runs in {prepared:.1}s; with it stopped, {stopped:.1}s");
    assert_eq!(
        fs::read(copy.join("agents/snapshots/000/objects/0000/changed")).unwrap(),
        b"after the copy began"
    );
    assert!(copy.join("agents/sessions/ses_99/messages.json").is_file());
    assert!(!copy.join("tmp").exists());
    assert_eq!(inode(&copy.join(sample)), kept, "the stopped part copies only what changed");
}

#[test]
fn concurrent_disk_publication_keeps_the_first_point_and_its_bytes() {
    use std::sync::Barrier;

    let scratch = tempfile::tempdir().unwrap();
    let home = directory(scratch.path(), "home");
    let no_links = std::env::var_os("KUVO_TEST_BACKUP_NO_LINKS");
    let disk = match no_links.as_deref() {
        Some(folder) => tempfile::tempdir_in(folder).unwrap(),
        None => tempfile::tempdir_in(scratch.path()).unwrap(),
    };
    if no_links.is_some() {
        write(disk.path(), "link-test", b"fixture");
        assert!(
            fs::hard_link(disk.path().join("link-test"), disk.path().join("link-copy")).is_err(),
            "the fixture filesystem supports hard links"
        );
    }
    let source = Source::generate().unwrap();
    let id = PointId::generate(Reason::Wipe, AT).unwrap();
    let store = DiskStore::open(disk.path(), &home, &source).unwrap();
    let candidates = [("a", b"first candidate"), ("b", b"other candidate")];
    let gate = Barrier::new(candidates.len());
    let winner = std::thread::scope(|threads| {
        let attempts: Vec<_> = candidates
            .into_iter()
            .map(|(file, contents)| {
                write(scratch.path(), file, contents);
                let file = scratch.path().join(file);
                let (store, id, gate) = (&store, &id, &gate);
                threads.spawn(move || {
                    gate.wait();
                    (contents, store.put(id, &file))
                })
            })
            .collect();
        let mut winner = None;
        for attempt in attempts {
            let (contents, result) = attempt.join().unwrap();
            match result {
                Ok(()) => assert!(winner.replace(contents).is_none()),
                Err(error) => assert_eq!(error.to_string(), "That backup point already exists."),
            }
        }
        winner.expect("one publication must win")
    });
    assert_eq!(store.list().unwrap(), std::slice::from_ref(&id));
    assert_eq!(
        fs::read(store.get(&id, scratch.path()).unwrap()).unwrap(),
        winner
    );
}

#[tokio::test]
async fn vault_import_uses_a_separate_key_and_leaves_old_grants_behind() {
    use kuvo_server::{Caller, DispatchRequest, LocalOrigin, Transport};
    use kuvo_setup::backup::{
        Result,
        vault::{VaultBackend, VaultExportItem, VaultItem, VaultState},
    };
    use serde_json::json;
    use std::{
        collections::BTreeMap,
        sync::{Arc, Mutex},
    };

    struct Vault {
        original: bool,
        imported: Mutex<Vec<VaultExportItem>>,
    }
    impl VaultBackend for Vault {
        fn holds_vault(&self) -> bool {
            true
        }
        fn state(&self) -> Result<VaultState> {
            Ok(VaultState {
                made: true,
                locked: false,
                tampered: false,
                generations: BTreeMap::new(),
            })
        }
        fn items(&self) -> Result<Vec<VaultItem>> {
            let item = |name: &str| VaultItem {
                id: "fixture-old-id".into(),
                name: name.into(),
                fields: vec!["token".into()],
                metadata: json!({ "kind": "key", "grants": { "everybody": "allow" }, "used": 21 })
                    .as_object()
                    .unwrap()
                    .clone(),
            };
            Ok(if self.original {
                vec![item("Example")]
            } else {
                self.imported
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|entry| item(&entry.name))
                    .collect()
            })
        }
        fn values(&self, _: &str) -> Result<BTreeMap<String, String>> {
            Ok(BTreeMap::from([(
                "token".into(),
                "synthetic vault value".into(),
            )]))
        }
        fn import_item(&self, item: VaultExportItem) -> Result<()> {
            self.imported.lock().unwrap().push(item);
            Ok(())
        }
    }
    let scratch = tempfile::tempdir().unwrap();
    let home = directory(scratch.path(), "source");
    let replacement = directory(scratch.path(), "target");
    let disk = directory(scratch.path(), "disk");
    let source = Source::generate().unwrap();
    let archive_key = RecoveryKey::generate().unwrap();
    let store = DiskStore::open(&disk, &home, &source).unwrap();
    let original = Vault {
        original: true,
        imported: Mutex::new(Vec::new()),
    };
    let target = Arc::new(Vault {
        original: false,
        imported: Mutex::new(Vec::new()),
    });
    let export = serde_json::to_value(
        service(&home)
            .export_vault(&store, &source, &original, AT)
            .unwrap(),
    )
    .unwrap();
    let id: PointId = serde_json::from_value(export["id"].clone()).unwrap();
    let key = RecoveryKey::parse(export["recoveryKey"].as_str().unwrap()).unwrap();
    assert_eq!(id.reason(), Reason::Vault);
    assert_ne!(key.expose(), archive_key.expose());

    let setup = kuvo_setup::SetupRuntime::prepare(
        &replacement,
        "Vault target".into(),
        false,
        Some("ws://127.0.0.1:1".into()),
    )
    .await
    .unwrap()
    .start(None)
    .unwrap();
    let mut routes = kuvo_server::Registry::new();
    let _backups = kuvo_setup::backup::routes::register(
        &mut routes,
        Home::new(replacement.clone()).unwrap(),
        scratch.path().into(),
        setup.handle(),
        None,
        Some(target.clone()),
        None,
        None,
    );
    let routes = routes.build(Default::default());
    for (given, status) in [(&archive_key, 409), (&key, 200)] {
        let reply = routes
            .dispatch(
                DispatchRequest {
                    method: http::Method::POST,
                    path: "kuvo/box/backups/vault/import".into(),
                    headers: Default::default(),
                    body: serde_json::to_vec(&json!({
                        "destination": { "kind": "disk", "path": disk },
                        "source": source, "id": id, "recoveryKey": given.expose(), "confirm": true,
                    }))
                    .unwrap()
                    .into(),
                    caller: Caller::Local(Transport::Http {
                        origin: LocalOrigin::App,
                        internal: false,
                    }),
                },
                Default::default(),
            )
            .await;
        assert_eq!(reply.status.as_u16(), status);
        assert_eq!(reply.headers[http::header::CACHE_CONTROL], "no-store");
        if status == 409 {
            assert!(target.imported.lock().unwrap().is_empty());
        }
    }
    {
        let imported = target.imported.lock().unwrap();
        assert_eq!(imported.len(), 1);
        assert_eq!(imported[0].name, "Example");
        assert_eq!(imported[0].values["token"], "synthetic vault value");
        assert_eq!(
            imported[0].metadata,
            json!({ "kind": "key", "fields": ["token"] })
                .as_object()
                .unwrap()
                .clone()
        );
    }
    let replay = service(&replacement)
        .import_vault(&store, &source, &id, &key, &*target)
        .unwrap();
    assert_eq!(
        serde_json::to_value(replay).unwrap(),
        json!({
            "imported": 0, "skipped": ["Example"], "grants": "approval required",
        })
    );
}

#[test]
fn relay_resumes_a_legacy_reservation_and_erase_fences_a_late_commit() {
    use std::time::SystemTime;

    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use kuvo_setup::backup::{
        Error, Result,
        relay::{Method, Receiver, Request, Scope},
    };
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};

    struct Accepted;
    impl Scope for Accepted {
        fn owners(&self, sender: &str, setup: &str, _: &Source, _: bool) -> Result<Vec<String>> {
            if sender == "A".repeat(43) && setup == format!("set_{}", "a".repeat(22)) {
                Ok(vec![sender.into()])
            } else {
                Err(Error::Message("Wait for accepted backup membership."))
            }
        }
    }

    let scratch = tempfile::tempdir().unwrap();
    let account = directory(scratch.path(), "account");
    let source = Source::generate().unwrap();
    let id = PointId::generate(Reason::Daily, AT).unwrap();
    let setup = format!("set_{}", "a".repeat(22));
    let owner = "A".repeat(43);
    let root = account
        .join(".kuvo-backups/relay")
        .join(&setup)
        .join(&owner);
    kuvo_store::files::create_private_dirs(&root).unwrap();
    let journal = root.join(".upload.json");
    let partial = root.join(".upload.partial");
    let payload = b"KUVO backup 1\nopaque fixture bytes";
    let first = 18;
    let sha256 = hex::encode(Sha256::digest(payload));
    let fields = json!({ "source": source, "id": id, "size": payload.len(), "sha256": sha256 });
    fs::write(&journal, fields.to_string()).unwrap();
    fs::write(&partial, &payload[..first]).unwrap();

    let receiver = Receiver::new(account, Accepted);
    let now = SystemTime::now();
    let apply = |method, action, offset, data: Option<&[u8]>| {
        let request: Request = serde_json::from_value(json!({
            "setup": setup, "id": id, "action": action, "offset": offset, "size": payload.len(),
            "sha256": sha256, "data": data.map(|bytes| URL_SAFE_NO_PAD.encode(bytes)),
        }))
        .unwrap();
        receiver.apply(&owner, method, &source, request, now)
    };

    let resume = apply(Method::Post, Some("begin"), None, None);
    assert_eq!(resume.status, 200, "{}", resume.value);
    assert_eq!(resume.value, json!({ "offset": first }));
    let saved: Value = serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
    assert_eq!(saved["formatVersion"], 1);

    let next = apply(
        Method::Post,
        Some("append"),
        Some(first),
        Some(&payload[first..]),
    );
    assert_eq!(next.status, 200, "{}", next.value);
    assert_eq!(next.value, json!({ "offset": payload.len() }));
    let again = apply(
        Method::Post,
        Some("append"),
        Some(first),
        Some(&payload[first..]),
    );
    assert_eq!(again.status, 200, "{}", again.value);
    assert_eq!(again.value, next.value);

    let published = root.join(source.to_string()).join(format!("{id}.kuvo"));
    // The link is already visible when the receiver dies before syncing and
    // retiring the reservation. Retry must authenticate that exact publication.
    fs::create_dir_all(published.parent().unwrap()).unwrap();
    fs::hard_link(&partial, &published).unwrap();
    assert!(journal.exists());
    assert!(partial.exists());
    for _ in 0..2 {
        let commit = apply(Method::Post, Some("commit"), None, None);
        assert_eq!(commit.status, 200, "{}", commit.value);
        assert_eq!(fs::read(&published).unwrap(), payload);
        assert!(!journal.exists());
        assert!(!partial.exists());
    }
    let erased = apply(Method::Delete, None, None, None);
    assert_eq!(erased.status, 200, "{}", erased.value);
    let late = apply(Method::Post, Some("commit"), None, None);
    assert_eq!(late.status, 409, "{}", late.value);
    assert!(!published.exists());

    assert_eq!(apply(Method::Post, Some("begin"), None, None).status, 200);
    assert_eq!(
        apply(Method::Post, Some("append"), Some(0), Some(payload)).status,
        200
    );
    fs::create_dir_all(published.parent().unwrap()).unwrap();
    fs::hard_link(&partial, &published).unwrap();
    fs::remove_file(&published).unwrap(); // The directory entry was lost before its sync.
    assert_eq!(apply(Method::Delete, None, None, None).status, 200);
    assert!(!journal.exists());
    assert!(!partial.exists());
    assert_eq!(apply(Method::Post, Some("commit"), None, None).status, 409);
    assert!(!published.exists());
}

#[test]
fn relay_enforces_reservation_limits_and_reclaims_only_stale_uploads() {
    use std::time::{Duration, SystemTime};

    use kuvo_setup::backup::{
        Result,
        relay::{Method, Receiver, Request, Scope},
    };
    use serde_json::json;

    struct Accepted;
    impl Scope for Accepted {
        fn owners(&self, sender: &str, _: &str, _: &Source, _: bool) -> Result<Vec<String>> {
            Ok(vec![sender.into()])
        }
    }

    let scratch = tempfile::tempdir().unwrap();
    let account = directory(scratch.path(), "account");
    let source = Source::generate().unwrap();
    let id = PointId::generate(Reason::Daily, AT).unwrap();
    let setup = format!("set_{}", "a".repeat(22));
    let owner = "A".repeat(43);
    let root = account.join(".kuvo-backups/relay").join(&setup);
    let receiver = Receiver::new(account, Accepted);
    let begin = |sender: &str, size, now| {
        let request: Request = serde_json::from_value(json!({
            "setup": setup, "id": id, "action": "begin", "size": size, "sha256": "a".repeat(64),
        }))
        .unwrap();
        receiver.apply(sender, Method::Post, &source, request, now)
    };
    let now = SystemTime::now();
    let capacity = "The receiving computer doesn’t have enough backup capacity.";
    let archive_limit =
        "The encrypted backup exceeds the Relay archive limit or has an invalid digest.";
    for size in [0, 2 * 1024_u64.pow(3) + 1] {
        let denied = begin(&owner, size, now);
        assert_eq!(denied.status, 409, "{}", denied.value);
        assert_eq!(denied.value, json!({ "message": archive_limit }));
    }
    #[cfg(unix)]
    {
        let old_id = PointId::generate(Reason::Daily, AT - 86_400_000).unwrap();
        let old = directory(&root.join(&owner), &source.to_string()).join(format!("{old_id}.kuvo"));
        fs::File::create(&old)
            .unwrap()
            .set_len(32 * 1024_u64.pow(3))
            .unwrap();
        let denied = begin(&owner, 512, now);
        assert_eq!(denied.status, 409, "{}", denied.value);
        assert_eq!(denied.value, json!({ "message": capacity }));
        fs::remove_file(&old).unwrap();
    }

    let a = root.join(&owner);
    let journal = a.join(".upload.json");
    let partial = a.join(".upload.partial");
    let fresh = begin(&owner, 512, now);
    assert_eq!(fresh.status, 200, "{}", fresh.value);
    assert_eq!(fresh.value, json!({ "offset": 0 }));
    fs::remove_file(&partial).unwrap();
    let cut_before_partial = begin(&owner, 512, now);
    assert_eq!(
        cut_before_partial.status, 200,
        "{}",
        cut_before_partial.value
    );
    assert_eq!(cut_before_partial.value, fresh.value);

    let mark = |file: &Path, modified| {
        fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(modified))
            .unwrap();
    };
    let stale = now - Duration::from_secs(3601);
    let future = br#"{"formatVersion":99}"#;
    fs::write(&journal, future).unwrap();
    mark(&journal, stale);
    mark(&partial, stale);
    let unsupported = begin(&owner, 512, now);
    assert_eq!(unsupported.status, 409, "{}", unsupported.value);
    assert!(
        unsupported.value["message"]
            .as_str()
            .unwrap()
            .contains("format version 99 is unsupported")
    );
    assert_eq!(fs::read(&journal).unwrap(), future);

    fs::write(&journal, b"{").unwrap();
    mark(&journal, stale);
    mark(&partial, now);
    let broken = begin(&owner, 512, now);
    assert_eq!(broken.status, 409, "{}", broken.value);
    assert_eq!(fs::read(&journal).unwrap(), b"{");
    mark(&partial, stale);
    assert_eq!(begin(&owner, 512, now).status, 200);

    for sender in ['B', 'C', 'D'] {
        let opened = begin(&sender.to_string().repeat(43), 512, now);
        assert_eq!(opened.status, 200, "{}", opened.value);
    }
    let fifth = "E".repeat(43);
    let denied = begin(&fifth, 512, now);
    assert_eq!(denied.status, 409, "{}", denied.value);
    assert_eq!(denied.value, json!({ "message": capacity }));
    mark(&journal, stale);
    mark(&partial, stale);
    let opened = begin(&fifth, 512, now);
    assert_eq!(opened.status, 200, "{}", opened.value);
    assert!(!journal.exists());
    assert!(!partial.exists());
}

#[test]
fn a_golden_relay_reservation_is_resumed_and_committed() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use kuvo_setup::backup::{
        Result,
        relay::{Method, Receiver, Request, Scope},
    };
    use serde_json::{Value, json};

    struct Accepted;
    impl Scope for Accepted {
        fn owners(&self, sender: &str, _: &str, _: &Source, _: bool) -> Result<Vec<String>> {
            Ok(vec![sender.into()])
        }
    }
    let golden = tempfile::tempdir().unwrap();
    let archive = include_bytes!("../../../../protocol/conformance/compat/fixtures/golden-home.tar.gz");
    tar::Archive::new(flate2::read::GzDecoder::new(archive.as_slice()))
        .unpack(golden.path())
        .unwrap();
    let setup = "set_8gOLfHXdUhmcVfSh9NOsAQ";
    let owner = "K9OVBGEgLiQvK66DwHcRnVukrjAFg9frt5I7Im2FM0M";
    let folder = format!(".kuvo-backups/relay/{setup}/{owner}");
    let scratch = tempfile::tempdir().unwrap();
    let account = directory(scratch.path(), "account");
    let staged = account.join(&folder);
    kuvo_store::files::create_private_dirs(&staged).unwrap();
    for name in [".upload.json", ".upload.partial"] {
        fs::copy(
            golden.path().join("account").join(&folder).join(name),
            staged.join(name),
        )
        .unwrap();
    }
    let journal = staged.join(".upload.json");
    let current: Value = serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
    assert_eq!(current["formatVersion"], 1);
    let source: Source = serde_json::from_value(current["source"].clone()).unwrap();
    let id: PointId = serde_json::from_value(current["id"].clone()).unwrap();
    let now = journal.metadata().unwrap().modified().unwrap();
    let receiver = Receiver::new(account, Accepted);
    let ask = |method, action: &str, extra: Value| {
        let mut request = current.clone();
        request["setup"] = json!(setup);
        request["action"] = json!(action);
        request
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let request: Request = serde_json::from_value(request).unwrap();
        let answer = receiver.apply(owner, method, &source, request, now);
        assert_eq!(answer.status, 200, "{}", answer.value);
        answer.value
    };
    assert_eq!(
        ask(Method::Post, "begin", json!({})),
        json!({ "offset": 0 })
    );
    let bytes = [0; 16];
    assert_eq!(
        ask(
            Method::Post,
            "append",
            json!({
                "offset": 0, "data": URL_SAFE_NO_PAD.encode(bytes),
            })
        ),
        json!({ "offset": 16 })
    );
    ask(Method::Post, "commit", json!({}));
    assert_eq!(
        fs::read(staged.join(source.to_string()).join(format!("{id}.kuvo"))).unwrap(),
        bytes
    );
    assert!(!journal.exists());
    assert!(!staged.join(".upload.partial").exists());
}

#[test]
fn a_split_queue_has_a_portable_backup_with_all_items_and_no_staged_rows() {
    use serde_json::json;
    let scratch = tempfile::tempdir().unwrap();
    let home = directory(scratch.path(), "source");
    let disk = directory(scratch.path(), "disk");
    let replacement = directory(scratch.path(), "replacement");
    let a = "wqi_aaaaaaaaaaaaaaaaaaaa";
    let b = "wqi_bbbbbbbbbbbbbbbbbbbb";
    let row = json!({"id":a,"title":"Done item","status":"done","notes":[{"text":"History"}]});
    let other = json!({"id":b,"title":"Live item","status":"todo"});
    let own = "run/work-queue/queues/usr_you.json";
    write(&home, own, json!({"formatVersion":2,"owner":"usr_you"}).to_string().as_bytes());
    write(&home, &format!("run/work-queue/queues/usr_you~{}.json", hex::encode(a)),
        json!({"formatVersion":1,"owner":"usr_you","items":[row]}).to_string().as_bytes());
    let legacy = "run/work-queue/queues/ses_other.json";
    write(&home, legacy, json!({"formatVersion":1,"owner":"ses_other","items":[other]}).to_string().as_bytes());
    // An unfinished conversion's staged file must not show up in the backup.
    write(&home, &format!("run/work-queue/queues/ses_other~{}.json", hex::encode(b)),
        json!({"formatVersion":1,"owner":"ses_other","items":[{"id":b,"title":"Stale"}]}).to_string().as_bytes());
    // Nor one an older handoff left without its owner file (#5562): it belongs to no queue.
    write(&home, &format!("run/work-queue/queues/ses_gone~{}.json", hex::encode(a)),
        json!({"formatVersion":1,"owner":"ses_gone","items":[{"id":a,"title":"Handed long ago"}]}).to_string().as_bytes());
    write(&home, "run/work-queue/model.json", br#"{"formatVersion":1,"model":3}"#);
    let source = Source::generate().unwrap();
    let key = RecoveryKey::generate().unwrap();
    let id = PointId::generate(Reason::Wipe, AT).unwrap();
    let store = DiskStore::open(&disk, &home, &source).unwrap();
    // An older or damaged header with embedded rows is not an empty split
    // owner: refusing the backup is safer than silently losing its items.
    write(&home, own, json!({"formatVersion":2,"owner":"usr_you","items":[row]}).to_string().as_bytes());
    assert!(service(&home).export(&store, &source, &key, &id, AT, &authority()).is_err());
    assert!(store.list().unwrap().is_empty());
    write(&home, own, json!({"formatVersion":2,"owner":"usr_you"}).to_string().as_bytes());
    service(&home).export(&store, &source, &key, &id, AT, &authority()).unwrap();
    service(&replacement).restore(&store, &source, &key, &id, &authority()).unwrap();
    let read = |relative: &str| serde_json::from_slice::<serde_json::Value>(&fs::read(replacement.join(relative)).unwrap()).unwrap();
    assert_eq!(read(own), json!({"formatVersion":1,"owner":"usr_you","items":[row]}));
    assert_eq!(read(legacy), json!({"formatVersion":1,"owner":"ses_other","items":[other]}));
    assert_eq!(read("run/work-queue/model.json")["model"], 2);
    assert_eq!(fs::read_dir(replacement.join("run/work-queue/queues")).unwrap().count(), 2);
}

/// A backup taken while the Work Queue changes: the changes are made while it runs (it holds the
/// queue only for the moment it takes its picture), and the point restores the queue as it was in
/// that moment, whole: each item as it was, each attachment it named with its bytes, none added
/// after.
#[test]
fn a_backup_taken_while_the_queue_changes_restores_it_as_it_was() {
    use serde_json::{Value, json};

    let scratch = tempfile::tempdir().unwrap();
    let home = directory(scratch.path(), "source");
    let disk = directory(scratch.path(), "disk");
    let replacement = directory(scratch.path(), "replacement");
    write(&home, "folder-version.json", br#"{"version":6}"#);
    let item = |n: usize| format!("wqi_{n:020}");
    let shard = |n: usize| format!("run/work-queue/queues/usr_you~{}.json", hex::encode(item(n)));
    let attachment = |n: usize| format!("run/work-queue/files/{}/shot-{n}.png", item(n));
    let bytes = |n: usize| vec![(n % 251) as u8; 1_000_000];
    let row = |n: usize, title: &str, attached: bool| {
        let mut row = json!({"id":item(n),"title":title,"status":"todo","order":n});
        if attached {
            row["files"] = json!([{"name":format!("shot-{n}.png"),"size":1_000_000,"type":"image/png"}]);
        }
        json!({"formatVersion":1,"owner":"usr_you","items":[row]})
    };
    write(&home, "run/work-queue/model.json", br#"{"formatVersion":1,"model":3,"itemFilesReady":true}"#);
    write(&home, "run/work-queue/queues/usr_you.json", br#"{"formatVersion":2,"owner":"usr_you"}"#);
    for n in 0..40 {
        write(&home, &shard(n), row(n, &format!("Item {n}"), true).to_string().as_bytes());
        write(&home, &attachment(n), &bytes(n));
    }
    let source = Source::generate().unwrap();
    let key = RecoveryKey::generate().unwrap();
    let id = PointId::generate(Reason::Daily, AT).unwrap();
    let store = DiskStore::open(&disk, &home, &source).unwrap();

    let lock = home.join("run/work-queue/.lock");
    let changes = std::thread::scope(|scope| {
        let backup = scope.spawn(|| service(&home).export(&store, &source, &key, &id, AT, &authority()));
        // Once the backup holds the queue, a writer waits its turn, then changes it: an item
        // retitled, one's attachment taken away, one added with an attachment of its own.
        while !lock.exists() {
            std::thread::yield_now();
        }
        let waited = std::time::Instant::now();
        let held = kuvo_store::locks::LineLock::acquire(&lock, std::time::Duration::from_secs(30)).unwrap();
        let waited = waited.elapsed();
        let replace = |name: &str, contents: &[u8]| kuvo_store::files::write_atomic(&home.join(name), contents).unwrap();
        replace(&shard(0), row(0, "Retitled meanwhile", true).to_string().as_bytes());
        replace(&shard(1), row(1, "Item 1", false).to_string().as_bytes());
        fs::remove_file(home.join(attachment(1))).unwrap();
        write(&home, &attachment(40), &bytes(40));
        replace(&shard(40), row(40, "Added meanwhile", true).to_string().as_bytes());
        drop(held);
        backup.join().unwrap().unwrap();
        waited
    });
    assert!(changes < std::time::Duration::from_secs(1), "the backup held the queue for {changes:?}");

    service(&replacement).restore(&store, &source, &key, &id, &authority()).unwrap();
    let restored: Value = serde_json::from_slice(&fs::read(replacement.join("run/work-queue/queues/usr_you.json")).unwrap()).unwrap();
    let titles: Vec<_> = restored["items"].as_array().unwrap().iter().map(|row| row["title"].as_str().unwrap()).collect();
    assert_eq!(titles, (0..40).map(|n| format!("Item {n}")).collect::<Vec<_>>());
    for n in 0..40 {
        assert_eq!(fs::read(replacement.join(attachment(n))).unwrap(), bytes(n), "{}", attachment(n));
    }
    assert!(!replacement.join(attachment(40)).exists());
    // Nothing of the backup's is left with a second name of a live file.
    assert_eq!(fs::read(home.join(attachment(0))).unwrap(), bytes(0));
    #[cfg(unix)]
    for name in [attachment(0), shard(2)] {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(fs::metadata(home.join(&name)).unwrap().nlink(), 1, "{name}");
    }
}
