//! The box's queue in the files the bridge keeps it in, taken in (`messages::bridge_queue`, and goes
//! with it).

use kuvo_store::messages::{Messages, line::{self, Message, Of, State}};
use serde_json::{Value, json};
use std::{fs, path::Path, time::Duration};

const CHAT: &str = "ses_queue";

struct Home(tempfile::TempDir);

impl Home {
    fn new() -> Self {
        let home = Self(tempfile::tempdir().unwrap());
        fs::create_dir_all(home.run().join("waiting")).unwrap();
        home
    }

    fn run(&self) -> std::path::PathBuf {
        self.0.path().join("run")
    }

    fn on_trial(&self, is: bool) {
        let mark = self.run().join("previous");
        if is { fs::write(mark, "versions/before/bin").unwrap() } else { fs::remove_file(mark).unwrap() }
    }

    /// The update went back, and is tried again.
    fn tried_again(&self) {
        self.on_trial(false);
        std::thread::sleep(Duration::from_millis(20));
        self.on_trial(true);
    }

    /// This Kuvo, started again.
    fn start(&self) -> std::sync::Arc<Messages> {
        let log = self.run().join("messages/messages.db-wal");
        for _ in 0..500 {
            if !log.exists() {
                return Messages::of(self.0.path());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the last one is still open");
    }

    /// The bridge runs: the conversation's queue is `ids` as it stops.
    fn bridge(&self, ids: &[&str], more: Value) {
        let mut queue = more;
        queue["formatVersion"] = json!(1);
        queue["waiting"] = ids.iter().map(|id| json!({ "id": id, "text": id, "files": [], "at": 5 })).collect();
        fs::create_dir_all(self.run().join("waiting")).unwrap();
        for id in ids {
            fs::write(self.run().join(format!("waiting/{id}.json")), prompt(id).to_string()).unwrap();
        }
        fs::write(self.run().join("queues.json"), json!({ CHAT: queue }).to_string()).unwrap();
    }
}

fn prompt(id: &str) -> Value {
    json!({ "id": id, "text": format!("All of {id}"), "delivery": "queue", "files": [], "metadata": { "kuvo": { "person": true } }, "formatVersion": 1 })
}

fn message(id: &str, state: State) -> Message {
    let mut message = prompt(id);
    message.as_object_mut().unwrap().remove("formatVersion");
    Message { id: id.into(), state, input: json!({ "shown": { "id": id, "text": id, "files": [], "at": 5 }, "message": message }).to_string() }
}

fn waits(messages: &Messages, of: Of) -> Vec<String> {
    messages.read_blocking(move |db| line::messages(db, of, CHAT)).unwrap().into_iter().map(|message| message.id).collect()
}

#[test]
fn what_waited_in_the_files_is_taken_in_and_they_go() {
    let home = Home::new();
    home.bridge(&["msg_a", "msg_b"], json!({ "paused": true, "held": ["msg_a"], "handoff": { "msg_a": 1 }, "inboxMoved": [] }));
    let messages = home.start();
    assert_eq!(waits(&messages, Of::Queue), ["msg_a", "msg_b"]);
    let (whole, kept) = messages.read_blocking(|db| Ok((line::whole(db, Of::Queue, CHAT)?, line::messages(db, Of::Queue, CHAT)?))).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&whole.unwrap()).unwrap(), json!({ "paused": true, "held": ["msg_a"] }));
    let same = |message: &Message| serde_json::from_str::<Value>(&message.input).unwrap();
    assert_eq!(same(&kept[0]), same(&message("msg_a", State::Kept)));
    assert!(!home.run().join("queues.json").exists() && !home.run().join("waiting").exists());
    drop(messages);
    assert_eq!(waits(&home.start(), Of::Queue), ["msg_a", "msg_b"]);
}

// Its words are missing from the files, and one is from before messages were marked with whose they
// are: neither is lost, and the mark is made.
#[test]
fn one_thats_only_in_the_index_or_has_no_mark_still_waits() {
    let home = Home::new();
    home.bridge(&["msg_a", "msg_wake"], json!({ "paused": true }));
    fs::remove_file(home.run().join("waiting/msg_a.json")).unwrap();
    let mut queues: Value = serde_json::from_slice(&fs::read(home.run().join("queues.json")).unwrap()).unwrap();
    queues[CHAT]["waiting"][1]["from"] = json!("Wake-up");
    fs::write(home.run().join("queues.json"), queues.to_string()).unwrap();
    fs::write(home.run().join("waiting/msg_wake.json"), json!({ "id": "msg_wake", "text": "Look at the build", "delivery": "queue" }).to_string()).unwrap();
    let kept = home.start().read_blocking(|db| line::messages(db, Of::Queue, CHAT)).unwrap();
    let said = kept.iter().map(|message| serde_json::from_str::<Value>(&message.input).unwrap()["message"].take()).collect::<Vec<_>>();
    assert_eq!((&said[0]["text"], &said[0]["metadata"]["kuvo"]["person"]), (&json!("msg_a"), &json!(true)));
    assert_eq!((&said[1]["text"], &said[1]["metadata"]["kuvo"]["person"]), (&json!("Look at the build"), &json!(false)));
}

#[test]
fn what_waits_on_a_bridge_gone_back_to_is_taken_in_and_nothing_twice() {
    let home = Home::new();
    home.bridge(&["msg_a", "msg_b"], json!({ "paused": true }));
    home.on_trial(true);
    let messages = home.start();
    assert_eq!(waits(&messages, Of::Queue), ["msg_a", "msg_b"]);
    // One goes, and the queue goes on. (The bridge still has its files.)
    messages.change_blocking(|db| {
        line::set_messages(db, Of::Queue, CHAT, &[message("msg_b", State::Kept)], &["msg_a".into()])?;
        line::set_whole(db, Of::Queue, CHAT, None)
    }).unwrap();
    drop(messages);
    assert!(home.run().join("queues.json").exists() && home.run().join("waiting/msg_a.json").exists());
    // Started again, still tried: what's here holds.
    let messages = home.start();
    assert_eq!(waits(&messages, Of::Queue), ["msg_b"]);
    assert_eq!(messages.read_blocking(|db| line::whole(db, Of::Queue, CHAT)).unwrap(), None);
    drop(messages);
    // It went back, and got another there before it's tried again.
    home.bridge(&["msg_a", "msg_b", "msg_c"], json!({}));
    home.tried_again();
    let messages = home.start();
    assert_eq!(waits(&messages, Of::Queue), ["msg_b", "msg_c"]);
    // The update stays: what waits is in the database alone.
    home.on_trial(false);
    assert_eq!(waits(&messages, Of::Queue), ["msg_b", "msg_c"]);
    assert!(!home.run().join("queues.json").exists() && !home.run().join("waiting").exists());
}

/// Kuvo ended while the files went, the index first: what else there is of them, which names
/// attachments, goes too.
#[test]
fn files_that_went_halfway_go_the_next_time() {
    let home = Home::new();
    home.bridge(&["msg_a", "msg_b"], json!({ "paused": true }));
    home.on_trial(true);
    assert_eq!(waits(&home.start(), Of::Queue), ["msg_a", "msg_b"]);
    fs::remove_file(home.run().join("queues.json")).unwrap();
    let messages = home.start();
    assert_eq!(waits(&messages, Of::Queue), ["msg_a", "msg_b"]);
    assert!(home.run().join("waiting/msg_a.json").exists(), "it may still go back");
    home.on_trial(false);
    assert_eq!(waits(&messages, Of::Queue), ["msg_a", "msg_b"]);
    assert!(!home.run().join("waiting").exists());
    drop(messages);

    // The same where the folder went and the mark is left, or where a beta was cut off at it.
    home.bridge(&["msg_a", "msg_b"], json!({}));
    fs::remove_file(home.run().join("queues.json")).unwrap();
    assert_eq!(waits(&home.start(), Of::Queue), ["msg_a", "msg_b"]);
    assert!(!home.run().join("waiting").exists());
}

#[test]
fn a_queue_that_cant_be_read_isnt_said_to_be_empty() {
    let home = Home::new();
    let file = home.run().join("queues.json");
    fs::write(&file, "{").unwrap();
    assert!(home.start().read_blocking(|db| line::messages(db, Of::Queue, CHAT)).is_err());
    assert!(Path::new(&file).exists());
    home.bridge(&["msg_a"], json!({}));
    assert_eq!(waits(&home.start(), Of::Queue), ["msg_a"]);
}
