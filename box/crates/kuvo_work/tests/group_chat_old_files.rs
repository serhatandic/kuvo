//! What the betas before kept in files, as it comes into the database when Kuvo starts.
use kuvo_store::files;
use kuvo_work::group_chats::{old_files::bring, store::Store, *};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::{Path, PathBuf}};

const EARLIER: &str = include_str!("group_chats/waiting.json");
const CHAT: &str = include_str!("group_chats/chat.json");

fn chat_file(home: &Path, name: &str) -> PathBuf {
    home.join("group_chats/group_chat_wait").join(name)
}

fn put(path: &Path, record: &Value) {
    files::write_atomic(path, &serde_json::to_vec(record).unwrap()).unwrap();
}

fn id() -> GroupChatId {
    "group_chat_wait".parse().unwrap()
}

fn mail(delivery: &str, body: Value) -> PeerJournal {
    serde_json::from_value(json!({"kuvo":2,"peer":"keyB","direction":"incoming","mail":{"kuvo":1,"delivery":delivery,"body":body},
        "digest":"first","acknowledged":false})).unwrap()
}

fn send(delivery: &str, text: &str) -> PeerJournal {
    mail(delivery, json!({"kind":"client","command":{"action":"send","body":{"operation":delivery,"groupChat":{"host":"keyA","id":"group_chat_wait"},"text":text}}}))
}

/// As a beta kept it.
fn put_mail(home: &Path, folder: &str, mail: &PeerJournal, version: u64) -> PathBuf {
    let name = Sha256::digest(serde_json::to_vec(&(&mail.peer, mail.direction, &mail.mail.delivery)).unwrap());
    let path = home.join("group_chats").join(folder).join(format!("{}.json", hex::encode(name)));
    let mut record = serde_json::to_value(mail).unwrap();
    record["kuvo"] = version.into();
    put(&path, &record);
    path
}

fn bytes(home: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = vec![];
    let mut folders = vec![home.join("group_chats")];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|end| end == "json") {
                found.push((path.clone(), fs::read(path).unwrap()));
            }
        }
    }
    found.sort();
    found
}

#[test]
fn a_chat_the_first_betas_closed_comes_along_at_rest() {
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
    put(&chat_file(home, "group_chat.json"), &saved);
    let store = Store::new(home);
    assert_eq!(bring(home, &store).unwrap(), 0);
    let group_chat = store.load(&id()).unwrap();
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

}

#[test]
fn chats_and_mail_come_along_once_and_their_files_stay() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    let mut newer: Value = serde_json::from_str(CHAT).unwrap();
    newer["name"] = "Search".into();
    put(&chat_file(home, "group_chat.json"), &serde_json::from_str(EARLIER).unwrap());
    put(&chat_file(home, "group_chat-v2.json"), &newer);
    let (one, two, three) = (send("one", "Titles."), send("two", "Tags."), send("three", "Photos."));
    put_mail(home, "peer-v2", &one, 2);
    put_mail(home, "peer-v2-files", &two, 2);
    put_mail(home, "peer", &three, 1);
    // One that can't be read stops none of the others.
    put(&home.join("group_chats/peer/broken.json"), &json!({"kuvo":7}));
    put(&home.join("group_chats/group_chat_later/group_chat-v2.json"), &json!({"kuvo":7}));
    let before = bytes(home);
    let store = Store::new(home);
    for _ in 0..2 {
        assert_eq!(bring(home, &store).unwrap(), 1);
        assert_eq!(store.list().unwrap(), [id()]);
        assert_eq!(store.load(&id()).unwrap(), serde_json::from_value::<GroupChat>(newer.clone()).unwrap());
        let kept = store.journals().unwrap();
        assert_eq!(kept.len(), 3);
        assert!(kept.contains(&one) && kept.contains(&two));
        let first = kept.iter().find(|j| j.mail.delivery == "three").unwrap();
        assert_eq!(first.mail, three.mail);
        assert_ne!(first.digest, "first", "both computers make it again from today's words");
        assert_eq!(bytes(home), before);
    }
}

/// A beta that was gone back to went on with its files.
#[test]
fn whichever_went_on_since_counts() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    let store = Store::new(home);
    let mut saved: Value = serde_json::from_str(CHAT).unwrap();
    saved["messages"] = json!([1, 2].map(|n| json!({"sequence":n,"at":n,"kind":"user","author":null,"text":"Titles.","replyTo":null,"mentions":[],"attachments":[],"resultId":null})));
    let file = chat_file(home, "group_chat-v2.json");
    let mut start = mail("start", json!({"kind":"ack","delivery":"start"}));
    (start.direction, start.unsent) = (Direction::Outgoing, true);
    let answered = send("answered", "Titles.");
    put(&file, &saved);
    put_mail(home, "peer-v2", &start, 2);
    put_mail(home, "peer-v2", &answered, 2);
    bring(home, &store).unwrap();

    let was = store.load(&id()).unwrap();
    let here = GroupChat { revision: 5, name: "Here".into(), ..was.clone() };
    store.save(&here, Some(was.revision)).unwrap();
    (saved["revision"], saved["name"]) = (4.into(), "There".into());
    put(&file, &saved);
    bring(home, &store).unwrap();
    assert_eq!(store.load(&id()).unwrap(), here);

    saved["revision"] = 6.into();
    saved["messages"].as_array_mut().unwrap().pop();
    put(&file, &saved);
    let start = PeerJournal { unsent: false, ..start };
    let answered = PeerJournal { acknowledged: true, ..answered };
    put_mail(home, "peer-v2", &start, 2);
    put_mail(home, "peer-v2", &answered, 2);
    bring(home, &store).unwrap();
    assert_eq!(store.load(&id()).unwrap(), serde_json::from_value::<GroupChat>(saved.clone()).unwrap());
    let replaced: Value = serde_json::from_slice(&fs::read(chat_file(home, "replaced-5.json")).unwrap()).unwrap();
    assert_eq!(serde_json::from_value::<GroupChat>(replaced).unwrap(), here);
    let kept = store.journals().unwrap();
    assert!(kept.len() == 2 && kept.contains(&start) && kept.contains(&answered), "{kept:?}");

    // A deleted one never comes back, whatever its file says.
    let was = store.load(&id()).unwrap();
    store.save(&GroupChat { revision: 7, deleted: true, messages: vec![], ..was.clone() }, Some(6)).unwrap();
    saved["revision"] = 40.into();
    put(&file, &saved);
    bring(home, &store).unwrap();
    assert!(store.load(&id()).unwrap().deleted);
    assert!(!file.parent().unwrap().exists());
}

#[test]
fn one_deleted_in_a_beta_that_was_gone_back_to_stays_deleted() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    let store = Store::new(home);
    let mut saved: Value = serde_json::from_str(CHAT).unwrap();
    let file = chat_file(home, "group_chat-v2.json");
    put(&file, &saved);
    bring(home, &store).unwrap();
    let was = store.load(&id()).unwrap();
    store.save(&GroupChat { revision: 30, name: "The platypus".into(), ..was.clone() }, Some(was.revision)).unwrap();
    (saved["revision"], saved["deleted"]) = (11.into(), true.into());
    put(&file, &saved);
    for _ in 0..2 {
        assert_eq!(bring(home, &store).unwrap(), 0);
        let kept = store.load(&id()).unwrap();
        assert!(kept.deleted && kept.revision > 30);
        assert!(!file.parent().unwrap().exists());
        for entry in fs::read_dir(home.join("group_chats")).unwrap() {
            let bytes = fs::read(entry.unwrap().path()).unwrap();
            assert!(!bytes.windows(8).any(|part| part == b"platypus"));
        }
    }
}

/// Mail for one that's still only in its file waits: it isn't missing.
#[test]
fn one_that_couldnt_come_along_isnt_taken_for_missing() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    put(&chat_file(home, "group_chat-v2.json"), &json!({"kuvo":7}));
    let store = Store::new(home);
    assert_eq!(bring(home, &store).unwrap(), 1);
    assert!(matches!(store.load(&id()), Err(GroupChatError::Unavailable(_))));
    assert!(matches!(store.load(&"group_chat_other".parse().unwrap()), Err(GroupChatError::Missing)));
}

/// Neither what an agent read nor what was emptied stays in a file.
#[test]
fn copies_of_what_was_said_go() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    let store = Store::new(home);
    let at = json!({"host":"keyA","id":"group_chat_wait"});
    let read = mail("read", json!({"kind":"action","call":{"operation":"read","member":{"session":"ses_neon"},"computer":"keyB","conversation":"ses_neon",
        "prompt":"msg_1","tool":{"name":"group_chat_read","arguments":{"groupChat":at,"after":0}}}}));
    let read = put_mail(home, "peer-v2", &read, 2);
    let said = send("said", "The platypus swims.");
    let file = put_mail(home, "peer-v2", &said, 2);
    bring(home, &store).unwrap();
    assert!(!read.exists() && file.exists());
    assert_eq!(store.journals().unwrap(), [said.clone()]);

    let kept = fs::read(&file).unwrap();
    let mut emptied = said;
    emptied.mail.body = MailKind::Ack { delivery: "said".into() };
    store.empty_journal(&emptied).unwrap();
    assert!(!file.exists());
    // Kuvo stopped before the file was gone.
    fs::write(&file, kept).unwrap();
    bring(home, &store).unwrap();
    assert!(!file.exists());
    assert_eq!(store.journals().unwrap(), [emptied]);
}

#[test]
fn handing_out_work_in_the_first_betas_is_read_as_the_answer_it_is_now() {
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path();
    let at = json!({"host":"keyA","id":"group_chat_search"});
    let entry = mail("start", json!({"kind":"client","command":{"action":"answer","body":{"operation":"op","groupChat":at,"ask":"split:result_1","yes":true}}}));
    let file = put_mail(home, "peer", &entry, 1);
    let mut record: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    record["mail"]["body"]["command"] = json!({"action":"start-work","body":{"operation":"op","groupChat":at,"resultId":"result_1","revision":7}});
    put(&file, &record);
    let store = Store::new(home);
    bring(home, &store).unwrap();
    assert_eq!(store.journals().unwrap()[0].mail, entry.mail);
}
