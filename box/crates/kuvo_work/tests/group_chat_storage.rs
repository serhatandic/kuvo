//! Real group chat, legacy group and sealed file stores in private homes. A child
//! exits during a real atomic write to leave a draft exactly as a crash does.
use kuvo_store::files;
use kuvo_work::{
    groups,
    group_chats::{store::Store, *},
};
use std::{fs, io::Write, path::Path, process::Command};

fn waiting() -> GroupChat {
    let mut group_chat: GroupChat = serde_json::from_str(include_str!("group_chats/waiting.json")).unwrap();
    group_chat.updated_at += 1;
    group_chat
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
