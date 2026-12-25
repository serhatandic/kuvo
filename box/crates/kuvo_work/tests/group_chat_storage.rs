//! Real group chats and mail in the database of a private home. A child stops in the middle of a real
//! change to leave it exactly as a crash does.
use kuvo_store::files;
use kuvo_work::group_chats::{store::Store, *};
use rusqlite::Connection;
use serde_json::json;
use std::{fs, path::Path, process::Command};

const WAITING: &str = include_str!("group_chats/chat.json");

fn waiting() -> GroupChat {
    serde_json::from_str(WAITING).unwrap()
}

fn database(home: &Path) -> std::path::PathBuf {
    home.join("group_chats/group_chats-1.sqlite")
}

fn message(sequence: u64, text: &str) -> Message {
    serde_json::from_value(json!({
        "sequence":sequence,"at":sequence,"kind":"user","author":null,"text":text,"replyTo":null,"mentions":[],"attachments":[],"resultId":null
    })).unwrap()
}

fn next(chat: &GroupChat) -> GroupChat {
    GroupChat { revision: chat.revision + 1, ..chat.clone() }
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

#[test]
fn the_first_message_and_its_receipt_survive_a_change_that_was_cut_off() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    let group_chat = waiting();
    let store = Store::new(home);
    store.save(&group_chat, None).unwrap();
    let mut started = next(&group_chat);
    started.state = GroupChatState::Planning;
    started.purpose = Some("What should work offline?".into());
    started.messages.push(message(1, "What should work offline?"));
    started.receipts.push(Receipt {
        origin: "keyA".into(), operation: "op_first".into(), digest: "first".into(),
        response: Response::Client(serde_json::from_value(json!({
            "operation":"op_first","groupChat":group_chat.group_chat,"revision":2,"status":"accepted","sequence":1
        })).unwrap()),
    });
    store.save(&started, Some(group_chat.revision)).unwrap();

    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "cut_off"])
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
    for (chat, previous) in [(&stale, Some(group_chat.revision)), (&group_chat, None)] {
        assert!(matches!(restarted.save(chat, previous), Err(GroupChatError::Conflict)));
    }
    assert!(matches!(restarted.save_since(&stale, &group_chat), Err(GroupChatError::Conflict)));
    assert_eq!(restarted.load(&group_chat.group_chat.id).unwrap(), started);
}

#[test]
#[ignore = "child of the scenario that's cut off"]
fn cut_off() {
    let home = std::env::var_os("KUVO_TEST_GROUP_CHAT_HOME").unwrap();
    let db = Connection::open(database(Path::new(&home))).unwrap();
    db.execute_batch("BEGIN IMMEDIATE; DELETE FROM rows; UPDATE chats SET revision = 9, body = '{';").unwrap();
    std::process::exit(19);
}

/// What's written for one more message doesn't grow with those before it.
#[test]
fn a_message_in_a_long_chat_is_written_by_itself() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    let store = Store::new(home);
    let mut chat = waiting();
    chat.messages = (1..=10_000).map(|n| message(n, &"Titles and tags. ".repeat(60))).collect();
    store.save(&chat, None).unwrap();
    assert!(fs::metadata(database(home)).unwrap().len() + fs::metadata(home.join("group_chats/group_chats-1.sqlite-wal")).unwrap().len() > 10_000_000);
    let log = || fs::metadata(home.join("group_chats/group_chats-1.sqlite-wal")).unwrap().len();
    let store = Store::new(home);
    assert_eq!(store.load(&chat.group_chat.id).unwrap(), chat);
    assert_eq!(log(), 0);
    let mut said = next(&chat);
    said.messages.push(message(10_001, "And the train study?"));
    said.messages[0].text = "Changed".into();
    store.save_since(&said, &chat).unwrap();
    assert!(log() < 60_000, "{}", log());
    assert_eq!(Store::new(home).load(&chat.group_chat.id).unwrap(), said);

    let mut shorter = next(&said);
    shorter.messages.truncate(2);
    store.save_since(&shorter, &said).unwrap();
    assert_eq!(Store::new(home).load(&chat.group_chat.id).unwrap(), shorter);
}

#[test]
fn a_message_that_cant_be_read_says_so_in_its_place_and_its_row_stays() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    let store = Store::new(home);
    let mut chat = waiting();
    chat.messages = (1..=3).map(|n| message(n, "Titles.")).collect();
    store.save(&chat, None).unwrap();
    let db = Connection::open(database(home)).unwrap();
    let later = r#"{"sequence":2,"kind":"dance"}"#;
    db.execute("UPDATE rows SET body = ?1 WHERE list = 'messages' AND place = 1", [later]).unwrap();
    let read = store.load(&chat.group_chat.id).unwrap();
    assert_eq!(read.messages.iter().map(|m| (m.sequence, m.text.as_str())).collect::<Vec<_>>(),
        [(1, "Titles."), (2, "This message can’t be read."), (3, "Titles.")]);
    let mut said = next(&read);
    said.messages.push(message(4, "And tags."));
    store.save_since(&said, &read).unwrap();
    let mut again = next(&said);
    again.name = "Search".into();
    store.save(&again, Some(said.revision)).unwrap();
    let kept: String = db.query_row("SELECT body FROM rows WHERE list = 'messages' AND place = 1", [], |row| row.get(0)).unwrap();
    assert_eq!(kept, later);
    // Anything else that's missing or can't be read keeps the chat from opening, and nothing is written over it.
    db.execute("DELETE FROM rows WHERE place = 0", []).unwrap();
    assert!(matches!(store.load(&chat.group_chat.id), Err(GroupChatError::Io(_))));
    assert!(store.save(&next(&again), Some(again.revision)).is_err());
}

#[test]
fn mail_that_cant_be_read_is_neither_taken_twice_nor_in_the_way_of_the_rest() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    let store = Store::new(home);
    let mut sent = journal();
    (sent.direction, sent.mail.delivery) = (Direction::Outgoing, "sent".into());
    let mut good = journal();
    good.mail.delivery = "good".into();
    for one in [&journal(), &sent, &good] {
        store.save_journal(one).unwrap();
    }
    let db = Connection::open(database(home)).unwrap();
    let later = r#"{"kind":"dance"}"#;
    db.execute("UPDATE mail SET body = ?1 WHERE delivery <> 'good'", [later]).unwrap();
    let read = Store::new(home).journals().unwrap();
    assert_eq!(read.len(), 3);
    assert!(read.contains(&good));
    let known = |direction| read.iter().find(|j| j.direction == direction && j.mail.delivery != "good").unwrap();
    assert_eq!((known(Direction::Incoming).digest.as_str(), known(Direction::Incoming).acknowledged), ("first", false));
    assert!(known(Direction::Outgoing).acknowledged, "it isn't sent again");
    let kept: u32 = db.query_row("SELECT count(*) FROM mail WHERE body = ?1", [later], |row| row.get(0)).unwrap();
    assert_eq!(kept, 2);
}

#[test]
fn what_a_newer_kuvo_keeps_is_refused_and_left_as_it_is() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    let group = home.join("groups/grp_first/group.json");
    files::write_new(&group, b"{}").unwrap();
    let group_chat = waiting();
    Store::new(home).save(&group_chat, None).unwrap();
    let db = Connection::open(database(home)).unwrap();
    db.execute_batch("ALTER TABLE chats RENAME TO talks; PRAGMA user_version = 77; PRAGMA journal_mode = DELETE;").unwrap();
    drop(db);
    let before = fs::read(database(home)).unwrap();
    let back = Store::new(home);
    let refused = |answer: Reply<()>| assert!(matches!(answer, Err(GroupChatError::Version(77))));
    refused(back.set_damaged_aside().map(drop));
    refused(back.list().map(drop));
    refused(back.load(&group_chat.group_chat.id).map(drop));
    refused(back.save(&group_chat, None));
    refused(back.save_since(&next(&group_chat), &group_chat));
    refused(back.journals().map(drop));
    refused(back.save_journal(&journal()));
    assert_eq!(fs::read(database(home)).unwrap(), before);
    assert_eq!(fs::read(group).unwrap(), b"{}");
}

#[test]
fn a_damaged_database_is_set_aside_and_named() {
    for harm in [|bytes: &mut Vec<u8>| bytes[..16].fill(7), |bytes: &mut Vec<u8>| bytes[4096..].fill(7)] {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path();
        let store = Store::new(home);
        assert_eq!(store.set_damaged_aside().unwrap(), None);
        store.save(&waiting(), None).unwrap();
        assert_eq!(Store::new(home).set_damaged_aside().unwrap(), None);
        drop(store);
        let mut bytes = fs::read(database(home)).unwrap();
        harm(&mut bytes);
        fs::write(database(home), &bytes).unwrap();
        let store = Store::new(home);
        let aside = store.set_damaged_aside().unwrap().unwrap();
        assert_eq!(fs::read(&aside).unwrap(), bytes);
        assert_eq!(aside.parent(), database(home).parent());
        assert_eq!(store.list().unwrap(), []);
        store.save(&waiting(), None).unwrap();
        assert_eq!(Store::new(home).set_damaged_aside().unwrap(), None, "once");
    }
}

/// Neither the database nor its log has a word of what was deleted.
#[test]
fn a_deleted_chat_and_its_emptied_mail_leave_no_words() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    let store = Store::new(home);
    let mut chat = waiting();
    chat.messages = (1..=200).map(|n| message(n, "The platypus swims.")).collect();
    store.save(&chat, None).unwrap();
    let mut about = journal();
    about.mail.body = serde_json::from_value(json!({"kind":"client","command":{"action":"send","body":{
        "operation":"one","groupChat":{"host":"keyA","id":"group_chat_wait"},"text":"Ask the platypus."}}})).unwrap();
    store.save_journal(&about).unwrap();
    let words = || fs::read_dir(home.join("group_chats")).unwrap()
        .filter(|file| String::from_utf8_lossy(&fs::read(file.as_ref().unwrap().path()).unwrap()).contains("platypus")).count();
    assert!(words() > 0);
    let mut deleted = next(&chat);
    (deleted.deleted, deleted.messages) = (true, vec![]);
    store.save_since(&deleted, &chat).unwrap();
    about.mail.body = MailKind::Ack { delivery: about.mail.delivery.clone() };
    store.empty_journal(&about).unwrap();
    assert_eq!(words(), 0);
    assert_eq!(store.load(&chat.group_chat.id).unwrap(), deleted);
    assert_eq!(store.journals().unwrap(), [about]);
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
