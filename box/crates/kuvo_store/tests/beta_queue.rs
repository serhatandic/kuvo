//! BETA ONLY, as `messages::beta_queue` is, and goes with it: the box's queue in the files the
//! betas kept it in, taken in, and given back to one that an update goes back to.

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

    /// A beta runs: the conversation's queue is `ids` as it stops.
    fn beta(&self, ids: &[&str], more: Value) {
        let mut queue = more;
        queue["formatVersion"] = json!(1);
        queue["waiting"] = ids.iter().map(|id| json!({ "id": id, "text": id, "files": [], "at": 5 })).collect();
        fs::create_dir_all(self.run().join("waiting")).unwrap();
        for id in ids {
            fs::write(self.run().join(format!("waiting/{id}.json")), prompt(id).to_string()).unwrap();
        }
        fs::write(self.run().join("queues.json"), json!({ CHAT: queue }).to_string()).unwrap();
    }

    /// What a beta finds.
    fn filed(&self) -> Vec<String> {
        let queues: Value = serde_json::from_slice(&fs::read(self.run().join("queues.json")).unwrap()).unwrap();
        let ids = queues[CHAT]["waiting"].as_array().into_iter().flatten().map(|row| row["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        for id in &ids {
            let file: Value = serde_json::from_slice(&fs::read(self.run().join(format!("waiting/{id}.json"))).unwrap()).unwrap();
            assert_eq!(file, prompt(id));
        }
        ids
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

fn keeps(messages: &Messages, ids: &'static [&'static str]) {
    messages.change_blocking(move |db| {
        line::set_messages(db, Of::Queue, CHAT, &ids.iter().map(|id| message(id, State::Kept)).collect::<Vec<_>>(), &[])?;
        line::set_whole(db, Of::Queue, CHAT, Some(r#"{"paused":true}"#))
    }).unwrap();
}

#[test]
fn what_waited_in_the_files_is_taken_in_and_they_go() {
    let home = Home::new();
    home.beta(&["msg_a", "msg_b"], json!({ "paused": true, "held": ["msg_a"], "handoff": { "msg_a": 1 }, "inboxMoved": [] }));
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
    home.beta(&["msg_a", "msg_wake"], json!({ "paused": true }));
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
fn a_beta_gone_back_to_has_what_waits_and_what_it_did_holds() {
    let home = Home::new();
    home.on_trial(true);
    let messages = home.start();
    keeps(&messages, &["msg_a", "msg_b", "msg_c"]);
    assert_eq!(home.filed(), ["msg_a", "msg_b", "msg_c"]);
    // One goes on to its agent's line, whose own file has it: it's in one place in both.
    messages.change_blocking(|db| line::set_messages(db, Of::Line, CHAT, &[Message { input: "{}".into(), ..message("msg_a", State::Waiting) }], &[])).unwrap();
    assert_eq!((waits(&messages, Of::Queue), waits(&messages, Of::Line)), (vec!["msg_b".into(), "msg_c".into()], vec!["msg_a".into()]));
    assert_eq!(home.filed(), ["msg_b", "msg_c"]);
    drop(messages);

    // Started again with nothing changed there: the database holds.
    let messages = home.start();
    assert_eq!(waits(&messages, Of::Queue), ["msg_b", "msg_c"]);
    drop(messages);

    // That beta sends one and is given another.
    home.beta(&["msg_c", "msg_d"], json!({ "paused": true }));
    home.tried_again();
    let messages = home.start();
    assert_eq!(waits(&messages, Of::Queue), ["msg_c", "msg_d"]);
    assert_eq!(waits(&messages, Of::Line), ["msg_a"], "the line's own file says what became of that");
    drop(messages);
    // It sends all of it, and forgets the queue.
    fs::write(home.run().join("queues.json"), "{}").unwrap();
    home.tried_again();
    let messages = home.start();
    assert_eq!(waits(&messages, Of::Queue), [""; 0]);
    keeps(&messages, &["msg_e"]);

    // The update stays: what waits is in the database alone.
    home.on_trial(false);
    assert_eq!(waits(&messages, Of::Queue), ["msg_e"]);
    assert!(!home.run().join("queues.json").exists() && !home.run().join("waiting").exists());
    drop(messages);
    home.on_trial(true);
    assert_eq!(waits(&home.start(), Of::Queue), ["msg_e"]);
}

// Kuvo ended between saving a change and writing the files. It starts again, or a beta takes over.
#[test]
fn files_that_are_behind_never_undo_what_was_saved() {
    let home = Home::new();
    home.on_trial(true);
    let messages = home.start();
    keeps(&messages, &["msg_a", "msg_b"]);
    let behind = fs::read(home.run().join("queues.json")).unwrap();
    let went = |messages: &Messages| messages.change_blocking(|db| {
        line::set_messages(db, Of::Line, CHAT, &[Message { input: "{}".into(), ..message("msg_a", State::Waiting) }], &[])?;
        line::set_whole(db, Of::Line, CHAT, Some(r#"{"behind":true}"#))
    }).unwrap();
    went(&messages);
    // (Not without it in the line's own file.)
    assert_eq!(home.filed(), ["msg_a", "msg_b"]);
    assert_eq!(fs::read(home.run().join("queues.json")).unwrap(), behind);
    drop(messages);
    let messages = home.start();
    assert_eq!((waits(&messages, Of::Queue), waits(&messages, Of::Line)), (vec!["msg_b".to_owned()], vec!["msg_a".to_owned()]));
    messages.change_blocking(|db| line::set_whole(db, Of::Line, CHAT, None)).unwrap();
    assert_eq!(home.filed(), ["msg_b"]);

    went(&messages);
    keeps(&messages, &["msg_b", "msg_c"]);
    drop(messages);
    // It goes back to a Kuvo that has this database: that goes by it too.
    home.on_trial(false);
    assert_eq!(waits(&home.start(), Of::Queue), ["msg_b", "msg_c"]);
}

// Kuvo ended before it wrote the files, and the beta it went back to runs: what that one changed
// holds. What it never had was never answered, and is taken as new when it's sent again.
#[test]
fn a_beta_that_went_on_from_files_that_are_behind_says_what_waits() {
    for its in [None, Some(["msg_b", "msg_c"])] {
        let home = Home::new();
        home.on_trial(true);
        let messages = home.start();
        keeps(&messages, &["msg_a", "msg_b"]);
        // (No file in the folder can be written.)
        let waiting = home.run().join("waiting");
        fs::remove_dir_all(&waiting).unwrap();
        fs::write(&waiting, "").unwrap();
        keeps(&messages, &["msg_a", "msg_b", "msg_late"]);
        fs::remove_file(&waiting).unwrap();
        drop(messages);
        if let Some(its) = its {
            home.beta(&its, json!({ "paused": true }));
        }
        home.tried_again();
        let messages = home.start();
        let expected: &[_] = if its.is_some() { &["msg_b", "msg_c"] } else { &["msg_a", "msg_b", "msg_late"] };
        assert_eq!(waits(&messages, Of::Queue), expected);
        assert_eq!(messages.read_blocking(|db| line::known(db, CHAT, "msg_late")).unwrap(), its.is_none());
        keeps(&messages, &["msg_b"]);
        assert_eq!(home.filed(), ["msg_b"]);
    }
}

// One conversation's own file can't be written: only what's said of that one stays as it was.
#[test]
fn a_line_that_is_behind_holds_back_no_other_conversation() {
    let home = Home::new();
    home.on_trial(true);
    let messages = home.start();
    keeps(&messages, &["msg_a"]);
    messages.change_blocking(|db| {
        line::set_whole(db, Of::Line, CHAT, Some(r#"{"behind":true}"#))?;
        line::set_messages(db, Of::Queue, CHAT, &[], &["msg_a".into()])?;
        line::set_messages(db, Of::Queue, "ses_other", &[message("msg_o", State::Kept)], &[])?;
        line::set_whole(db, Of::Queue, "ses_other", Some("{}"))
    }).unwrap();
    assert_eq!(home.filed(), ["msg_a"]);
    let index = fs::read_to_string(home.run().join("queues.json")).unwrap();
    assert!(index.contains("msg_o"), "{index}");
    messages.change_blocking(|db| line::set_whole(db, Of::Line, CHAT, None)).unwrap();
    assert!(home.filed().is_empty());
}

// A beta put back by hand after the update stayed knows nothing of what waits here: that stays, with
// what came there, and nothing that was sent here waits again.
#[test]
fn a_beta_installed_by_hand_never_loses_what_waits_here() {
    let home = Home::new();
    let messages = home.start();
    keeps(&messages, &["msg_sent", "msg_a"]);
    messages.change_blocking(|db| line::set_messages(db, Of::Queue, CHAT, &[message("msg_a", State::Kept)], &["msg_sent".into()])).unwrap();
    drop(messages);
    home.beta(&["msg_sent", "msg_b"], json!({ "paused": true }));
    assert_eq!(waits(&home.start(), Of::Queue), ["msg_a", "msg_b"]);
}

#[test]
fn a_queue_that_cant_be_read_isnt_said_to_be_empty() {
    let home = Home::new();
    let file = home.run().join("queues.json");
    fs::write(&file, "{").unwrap();
    assert!(home.start().read_blocking(|db| line::messages(db, Of::Queue, CHAT)).is_err());
    assert!(Path::new(&file).exists());
    home.beta(&["msg_a"], json!({}));
    assert_eq!(waits(&home.start(), Of::Queue), ["msg_a"]);
}
