//! Real group chat, legacy group and sealed file stores in private homes. A child
//! exits during a real atomic write to leave a draft exactly as a crash does.
use kuvo_store::files;
use kuvo_work::{
    groups,
    group_chats::{store::Store, *},
};
use std::{fs, io::Write, path::Path, process::Command};

const EARLIER: &str = include_str!("group_chats/waiting.json");

fn waiting() -> GroupChat {
    let home = tempfile::tempdir().unwrap();
    let mut group_chat = earlier(home.path(), &serde_json::from_str(EARLIER).unwrap());
    group_chat.updated_at += 1;
    group_chat
}

/// What this version reads from a chat the last one saved.
fn earlier(home: &Path, saved: &serde_json::Value) -> GroupChat {
    let id: GroupChatId = saved["groupChat"]["id"].as_str().unwrap().parse().unwrap();
    let file = home.join(format!("group_chats/{id}/group_chat.json"));
    let bytes = serde_json::to_vec(saved).unwrap();
    files::write_new(&file, &bytes).unwrap();
    let read = Store::new(home).load(&id).unwrap();
    assert_eq!(fs::read(file).unwrap(), bytes);
    assert_eq!(Store::new(home).list().unwrap(), [id]);
    read
}

fn journal() -> PeerJournal {
    PeerJournal {
        kuvo: 2,
        peer: "keyB".into(),
        direction: Direction::Incoming,
        mail: serde_json::from_str(include_str!("../../kuvo_protocol/tests/group_chats/peer.json"))
            .unwrap(),
        digest: "first".into(),
        acknowledged: false, unsent: false,
    }
}

fn peer_file(home: &Path) -> std::path::PathBuf {
    let folder = home.join("group_chats/peer-v2");
    let names = files::list_checked(&folder).unwrap();
    assert_eq!(names.len(), 1);
    folder.join(&names[0])
}

const RECORD: &str = "group_chats/group_chat_wait/group_chat-v2.json";

#[test]
fn the_first_message_and_its_receipt_survive_an_interrupted_replacement() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    let group_chat = waiting();
    let store = Store::new(home);
    store.save(&group_chat, None).unwrap();
    let mut started = group_chat.clone();
    started.state = GroupChatState::Planning;
    started.revision += 1;
    started.purpose = Some("What should work offline?".into());
    started.messages.push(Message {
        sequence: 1,
        at: group_chat.created_at + 1,
        kind: MessageKind::User,
        author: None,
        text: started.purpose.clone().unwrap(),
        reply_to: None,
        mentions: vec![],
        attachments: vec![],
        files: vec![],
        result_id: None,
        answers: None,
        turn: None,
    });
    started.receipts.push(Receipt {
        origin: "keyA".into(), operation: "op_first".into(), digest: "first".into(),
        response: Response::Client(serde_json::from_value(serde_json::json!({
            "operation":"op_first","groupChat":group_chat.group_chat,"revision":2,"status":"accepted","sequence":1
        })).unwrap()),
    });
    store.save(&started, Some(group_chat.revision)).unwrap();

    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "interrupted_publication"])
        .env("KUVO_TEST_GROUP_CHAT_HOME", home)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(19));
    let restarted = Store::new(home);
    assert_eq!(restarted.list().unwrap(), [group_chat.group_chat.id.clone()]);
    assert_eq!(restarted.load(&group_chat.group_chat.id).unwrap(), started);
    restarted.save(&started, Some(group_chat.revision)).unwrap();
    let mut stale = group_chat.clone();
    stale.revision = 3;
    assert!(matches!(
        restarted.save(&stale, Some(group_chat.revision)),
        Err(GroupChatError::Conflict)
    ));
    assert!(matches!(
        restarted.save(&group_chat, None),
        Err(GroupChatError::Conflict)
    ));
    assert_eq!(restarted.load(&group_chat.group_chat.id).unwrap(), started);
}

#[test]
#[ignore = "child of the interrupted publication scenario"]
fn interrupted_publication() {
    let home = std::env::var_os("KUVO_TEST_GROUP_CHAT_HOME").unwrap();
    let path = Path::new(&home).join(RECORD);
    files::write_generated(&path, |draft| {
        draft.write_all(br#"{"kuvo":2,"state":"resting","results":"#)?;
        draft.sync_all()?;
        std::process::exit(19);
    })
    .unwrap();
}

#[test]
fn mail_about_files_is_kept_where_an_older_kuvo_doesnt_look() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    let store = Store::new(home);
    store.save_journal(&journal()).unwrap();
    let older = peer_file(home);
    let mut about = journal();
    about.mail = serde_json::from_value(serde_json::json!({"kuvo":1,"delivery":"files_1","body":{"kind":"files",
        "groupChat":{"host":"keyA","id":"group_chat_wait"},"member":{"session":"ses_neon"},
        "files":[{"message":1,"file":"ab","why":"Studio is off or offline"}]}})).unwrap();
    store.save_journal(&about).unwrap();
    assert_eq!(peer_file(home), older, "all an older Kuvo reads");
    about.acknowledged = true;
    store.save_journal(&about).unwrap();
    let read = Store::new(home).journals().unwrap();
    assert_eq!(read, [journal(), about.clone()]);
    // The same delivery with something else in it is still refused, wherever it's kept.
    about.mail.body = journal().mail.body;
    assert!(matches!(store.save_journal(&about), Err(GroupChatError::Conflict)));
}

#[test]
fn rollback_keeps_group_bytes_and_refuses_to_replace_a_future_group_chat_or_journal() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    let group = home.join("groups/grp_first/group.json");
    let transcript = group.with_file_name("messages.json");
    let original = br#"{"kuvo":1,"group":{"id":"grp_first","name":"Earlier","members":["bot_a","bot_b"],"seats":{},"heard":{},"created":"2026-01-01T00:00:00Z"}}"#;
    files::write_new(&group, original).unwrap();
    files::write_new(&transcript, b"[]").unwrap();
    let store = Store::new(home);
    let mut group_chat = waiting();
    store.save(&group_chat, None).unwrap();
    let entry = journal();
    store.save_journal(&entry).unwrap();
    let legacy = groups::store::Store::new(home);
    assert_eq!(legacy.ids(), ["grp_first"]);
    assert_eq!(
        legacy.read("grp_first").unwrap().unwrap().record.group.name,
        "Earlier"
    );
    assert_eq!(store.list().unwrap(), [group_chat.group_chat.id.clone()]);
    let journal_path = peer_file(home);
    let future = br#"{"kuvo":77,"unrecognized":true}"#;
    for path in [home.join(RECORD), journal_path.clone()] {
        files::write_atomic(&path, future).unwrap();
    }
    group_chat.revision += 1;
    let rollback = Store::new(home);
    assert!(matches!(
        rollback.load(&group_chat.group_chat.id),
        Err(GroupChatError::Version(77))
    ));
    assert!(matches!(
        rollback.save(&group_chat, Some(1)),
        Err(GroupChatError::Version(77))
    ));
    assert!(matches!(
        rollback.save(&group_chat, None),
        Err(GroupChatError::Version(77))
    ));
    assert!(matches!(rollback.journals(), Err(GroupChatError::Version(77))));
    assert!(matches!(
        rollback.save_journal(&entry),
        Err(GroupChatError::Version(77))
    ));
    assert_eq!(fs::read(home.join(RECORD)).unwrap(), future);
    assert_eq!(fs::read(journal_path).unwrap(), future);
    assert_eq!(fs::read(group).unwrap(), original);
    assert_eq!(fs::read(transcript).unwrap(), b"[]");
}

#[test]
fn peer_delivery_acknowledgement_cannot_be_undone_by_replay() {
    let scratch = tempfile::tempdir().unwrap();
    let store = Store::new(scratch.path());
    let mut entry = journal();
    entry.mail.delivery = "../other".into();
    store.save_journal(&entry).unwrap();
    let mut ack = entry.clone();
    ack.acknowledged = true;
    store.save_journal(&ack).unwrap();
    let restarted = Store::new(scratch.path());
    restarted.save_journal(&entry).unwrap();
    let mut conflict = entry.clone();
    conflict.mail.body = MailKind::Ack {
        delivery: "elsewhere".into(),
    };
    assert!(matches!(
        restarted.save_journal(&conflict),
        Err(GroupChatError::Conflict)
    ));
    assert_eq!(restarted.journals().unwrap(), [ack.clone()]);
    let mut outgoing = entry.clone();
    outgoing.direction = Direction::Outgoing;
    restarted.save_journal(&outgoing).unwrap();
    let mut other = entry;
    other.peer = "keyC".into();
    restarted.save_journal(&other).unwrap();
    let saved = restarted.journals().unwrap();
    assert_eq!(saved.len(), 3);
    for expected in [ack, outgoing, other] {
        assert!(saved.contains(&expected));
    }
}

#[test]
fn a_chat_the_last_version_closed_opens_at_rest_and_its_first_change_leaves_the_old_file() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    let mut saved: serde_json::Value = serde_json::from_str(EARLIER).unwrap();
    let need = |source: &str, settled: serde_json::Value| serde_json::json!({
        "need":{"point":"p","stage":"gather","source":source},"member":{"bot":"bot_ivy"},"grant":"old","settled":settled
    });
    saved["state"] = "closed".into();
    saved["purpose"] = "Offline?".into();
    saved["agenda"] = serde_json::json!([{
        "plan":{"id":"p","question":"Which?","sources":[
            {"id":"a","role":"Builder","essential":true},{"id":"b","role":"Reviewer","essential":true},{"id":"c","role":"Critic"}]},
        "stage":"record","needs":[need("a", "passed".into()),need("b", serde_json::json!({"unavailable":"expired"})),need("c", serde_json::Value::Null)],
        "findings":[],"objections":[],"decision":null
    }]);
    let line = |sequence: u64, kind: &str, id: Option<&str>| serde_json::json!({
        "sequence":sequence,"at":sequence,"kind":kind,"author":null,"text":"Titles.","replyTo":null,"mentions":[],"attachments":[],"resultId":id
    });
    saved["messages"] = serde_json::json!([line(1, "user", None), line(2, "result", Some("result_old"))]);
    saved["result"] = serde_json::json!({
        "id":"result_old","end":"decided","fallback":false,"summary":"Titles.","decided":[],"open":[],"assignments":[]
    });
    saved["outbox"] = serde_json::json!([
        {"id":"note","effect":{"note":{"id":"item_1","number":1}},"status":"pending","reason":null},
        {"id":"card","effect":{"card":{"bot":"bot_ivy"}},"status":"accepted","reason":null}
    ]);
    saved["checks"] = serde_json::json!([{
        "wait":{"need":{"point":"p","stage":"gather","source":"c"},"operation":{"computer":"keyA","event":"feed"},"neededBy":5},"outcome":null
    }]);
    let group_chat = earlier(home, &saved);
    assert_eq!(group_chat.state, GroupChatState::Resting);
    // Its check wakes nobody any more.
    assert_eq!(group_chat.checks[0].outcome, Some(CheckOutcome::Cancelled));
    assert_eq!(group_chat.rest.as_ref().unwrap().reason, RestReason::Earlier);
    assert_eq!(group_chat.result().unwrap().id, "result_old");
    assert_eq!(group_chat.results[0].at, 2);
    assert!(group_chat.grant.is_none() && !group_chat.leader_due && group_chat.reserved.is_empty());
    let needs = &group_chat.agenda[0].needs;
    assert_eq!(needs[0].settled, Some(Disposition::Passed));
    assert_eq!(needs[1].missed[0].how, Settlement::NoReply);
    assert!(needs[2].settled.is_none() && needs[2].missed.is_empty());
    assert!(matches!(&group_chat.outbox[0].effect, Effect::Note { result, .. } if result == "result_old"));

    let old = home.join("group_chats/group_chat_wait/group_chat.json");
    let bytes = fs::read(&old).unwrap();
    let store = Store::new(home);
    let mut renamed = group_chat.clone();
    renamed.name = "Renamed".into();
    renamed.revision += 1;
    store.save(&renamed, Some(group_chat.revision)).unwrap();
    assert_eq!(fs::read(old).unwrap(), bytes);
    assert_eq!(store.load(&group_chat.group_chat.id).unwrap(), renamed);
    assert_eq!(store.list().unwrap(), [group_chat.group_chat.id]);
}

#[test]
fn handing_out_work_in_the_last_version_is_read_as_the_answer_it_is_now() {
    let scratch = tempfile::tempdir().unwrap();
    let store = Store::new(scratch.path());
    let address = serde_json::json!({"host":"keyA","id":"group_chat_search"});
    let command = |command: serde_json::Value| serde_json::json!({"kuvo":1,"delivery":"start","body":{"kind":"client","command":command}});
    let mut entry = journal();
    entry.mail = serde_json::from_value(command(serde_json::json!({
        "action":"answer","body":{"operation":"op","groupChat":address,"ask":"split:result_1","yes":true}
    }))).unwrap();
    store.save_journal(&entry).unwrap();
    let new = peer_file(scratch.path());
    let mut value: serde_json::Value = serde_json::from_slice(&fs::read(&new).unwrap()).unwrap();
    value["kuvo"] = 1.into();
    value["mail"] = command(serde_json::json!({
        "action":"start-work","body":{"operation":"op","groupChat":address,"resultId":"result_1","revision":7}
    }));
    files::write_new(&scratch.path().join("group_chats/peer").join(new.file_name().unwrap()), &serde_json::to_vec(&value).unwrap()).unwrap();
    fs::remove_file(new).unwrap();
    let kept = store.journals().unwrap();
    entry.digest = kept[0].digest.clone();
    assert_eq!(kept, [entry]);
}

#[test]
fn a_delivery_the_last_version_kept_is_known_and_never_taken_twice() {
    let scratch = tempfile::tempdir().unwrap();
    let store = Store::new(scratch.path());
    let mut entry = journal();
    store.save_journal(&entry).unwrap();
    // The same file as the version before wrote it.
    let new = peer_file(scratch.path());
    let mut value: serde_json::Value = serde_json::from_slice(&fs::read(&new).unwrap()).unwrap();
    value["kuvo"] = 1.into();
    let old = scratch.path().join("group_chats/peer").join(new.file_name().unwrap());
    files::write_new(&old, &serde_json::to_vec(&value).unwrap()).unwrap();
    fs::remove_file(new).unwrap();
    let kept = store.journals().unwrap();
    assert_eq!(kept.len(), 1);
    entry.digest = kept[0].digest.clone();
    assert_eq!(kept, [entry.clone()]);
    store.save_journal(&entry).unwrap();
    entry.acknowledged = true;
    store.save_journal(&entry).unwrap();
    assert_eq!(Store::new(scratch.path()).journals().unwrap(), [entry]);
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&fs::read(old).unwrap()).unwrap(), value);
}

/// A chat nobody writes in and a delivery long answered never had a reason to be saved again.
#[test]
fn what_only_the_last_version_kept_is_written_once_as_this_one_keeps_it() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    let store = Store::new(home);
    let mut answered = journal();
    answered.acknowledged = true;
    store.save_journal(&answered).unwrap();
    let new = peer_file(home);
    let mut value: serde_json::Value = serde_json::from_slice(&fs::read(&new).unwrap()).unwrap();
    value["kuvo"] = 1.into();
    let old = home.join("group_chats/peer").join(new.file_name().unwrap());
    files::write_new(&old, &serde_json::to_vec(&value).unwrap()).unwrap();
    fs::remove_file(&new).unwrap();
    let chat = earlier(home, &serde_json::from_str(EARLIER).unwrap());
    let old_chat = home.join("group_chats/group_chat_wait/group_chat.json");
    let (kept, before) = (store.journals().unwrap(), [fs::read(&old).unwrap(), fs::read(&old_chat).unwrap()]);

    // One that can't be read stops neither the others nor a later start.
    let broken = home.join("group_chats/peer/broken.json");
    fs::write(&broken, "{").unwrap();
    assert!(store.rewrite_earlier().is_err());
    assert_eq!(fs::read_to_string(&broken).unwrap(), "{");
    fs::remove_file(broken).unwrap();
    let written = [peer_file(home), old_chat.with_file_name("group_chat-v2.json")];
    let first = written.each_ref().map(|file| fs::read(file).unwrap());
    store.rewrite_earlier().unwrap();
    assert_eq!([fs::read(&old).unwrap(), fs::read(&old_chat).unwrap()], before, "the old files stay as they were");
    assert_eq!(written.each_ref().map(|file| fs::read(file).unwrap()), first, "written once");

    // Without the old files it's all there, the same.
    fs::remove_file(old_chat).unwrap();
    fs::remove_file(old).unwrap();
    assert_eq!(store.list().unwrap(), [chat.group_chat.id.clone()]);
    assert_eq!(store.load(&chat.group_chat.id).unwrap(), chat);
    assert_eq!(store.journals().unwrap(), kept);
    assert_eq!(kept.len(), 1);

    // What was saved since is never written over.
    let mut renamed = chat.clone();
    renamed.name = "Renamed".into();
    renamed.revision += 1;
    store.save(&renamed, Some(chat.revision)).unwrap();
    files::write_new(&home.join("group_chats/group_chat_wait/group_chat.json"), EARLIER.as_bytes()).unwrap();
    store.rewrite_earlier().unwrap();
    assert_eq!(store.load(&chat.group_chat.id).unwrap(), renamed);
}
