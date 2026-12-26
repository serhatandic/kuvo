use super::*;
use crate::{
    inbox::{Delivery, Left, Start},
    session_store::SessionStore,
};
use serde_json::json;
use std::fs;

const CHAT: &str = "ses_line";

/// A computer's home, and the Kuvo that runs there.
struct Home {
    folder: tempfile::TempDir,
    store: SessionStore,
}

impl Home {
    /// Its conversation's `agent.json` is what an earlier Kuvo left.
    async fn new(agent: Value) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let store = Self::started(folder.path());
        let header = json!({"id": CHAT, "location": {"directory": folder.path()}, "model": {"providerID": "codex-cli", "id": "one"}});
        store.create(header.as_object().unwrap().clone()).await.unwrap();
        let home = Self { folder, store };
        home.write(agent);
        home
    }

    fn started(home: &Path) -> SessionStore {
        SessionStore::new(home.join("agents/sessions"))
    }

    fn restart(&mut self) {
        // (The one before is gone first: this one is started for the trial there is now.)
        self.store = Self::started(&self.folder.path().join("nowhere"));
        self.store = Self::started(self.folder.path());
    }

    fn on_trial(&self, is: bool) {
        let mark = self.folder.path().join("run/previous");
        if is {
            fs::create_dir_all(mark.parent().unwrap()).unwrap();
            fs::write(mark, "versions/before/bin").unwrap();
        } else {
            fs::remove_file(mark).unwrap();
        }
    }

    fn file(&self) -> PathBuf {
        self.folder.path().join("agents/sessions").join(CHAT).join("agent.json")
    }

    fn write(&self, agent: Value) {
        fs::write(self.file(), agent.to_string()).unwrap();
    }

    fn agent(&self) -> Value {
        serde_json::from_slice(&fs::read(self.file()).unwrap()).unwrap()
    }

    /// What the file says waits.
    fn filed(&self) -> Vec<String> {
        self.agent()["inbox"].as_array().into_iter().flatten().map(|input| input["id"].as_str().unwrap().to_owned()).collect()
    }

    /// The update went back, and is tried again.
    fn tried_again(&self) {
        self.on_trial(false);
        std::thread::sleep(std::time::Duration::from_millis(20));
        self.on_trial(true);
    }

    /// An earlier Kuvo runs: what waits is as `change` leaves it.
    fn earlier(&self, change: impl FnOnce(&mut Vec<Value>)) {
        let mut agent = self.agent();
        let mut inbox = agent["inbox"].as_array().cloned().unwrap_or_default();
        change(&mut inbox);
        agent["inbox"] = json!(inbox);
        self.write(agent);
    }

    async fn sends(&self, id: &str) {
        let input = input(id);
        self.store.edit_line(CHAT, |line| (line.inputs.push(input), true)).await.unwrap().unwrap();
    }

    /// Its file can't be written.
    async fn sends_unfiled(&self, id: &'static str) {
        let before = self.agent();
        fs::remove_file(self.file()).unwrap();
        fs::create_dir(self.file()).unwrap();
        self.sends(id).await;
        fs::remove_dir(self.file()).unwrap();
        self.write(before);
    }

    async fn leaves(&self, id: &'static str, how: Left) {
        assert!(self.store.edit_line(CHAT, move |line| (line.leave(id, &how), true)).await.unwrap().unwrap());
    }

    async fn waits(&self) -> Vec<String> {
        self.store.line(CHAT).await.unwrap().unwrap().into_iter().map(|input| input.id).collect()
    }

    async fn knows(&self, id: &str) -> bool {
        let id = id.to_owned();
        self.store.kept_lines.database.read(move |db| rows::known(db, CHAT, &id)).await.unwrap()
    }
}

fn input(id: &str) -> Input {
    Input::new(id.into(), format!("The words of {id}"), Vec::new(), Delivery::Queue)
}

fn agent(inbox: &[&str]) -> Value {
    json!({
        "inbox": inbox.iter().map(|id| input(id)).collect::<Vec<_>>(),
        "threads": {"codex-cli": {"state": {"codexThread": "thr_1"}}},
    })
}

#[tokio::test]
async fn restart_reads_only_waiting_or_starting_lines_and_files_that_could_not_be_read() {
    let home = Home::new(agent(&["msg_waiting"])).await;
    assert_eq!(home.waits().await, ["msg_waiting"]);
    home.store.kept_lines.database.change(|db| {
        for n in 0..350 {
            rows::note(db, &format!("ses_quiet{n}"), "msg_old")?;
        }
        for (id, of, state) in [
            ("ses_start", Of::Line, State::Starting),
            ("ses_queue", Of::Queue, State::Kept),
            ("ses_unread", Of::Line, State::Unread),
        ] {
            let message = Message { id: "msg_next".into(), state, input: json!(input("msg_next")).to_string() };
            rows::set_messages(db, of, id, &[message], &[])?;
        }
        set_whole(db, "ses_file", &Whole { unread: true, ..Whole::default() })
    }).await.unwrap();
    let sessions = home.store.waiting_sessions().await.unwrap();
    assert_eq!(sessions, HashSet::from([CHAT.into(), "ses_start".into(), "ses_file".into()]));
}

#[tokio::test]
async fn what_waited_in_a_file_is_taken_in_once_and_the_file_loses_it() {
    let mut before = agent(&["msg_a", "msg_b"]);
    before["inboxHeld"] = json!(["msg_a"]);
    before["inboxInTurn"] = json!(true);
    before["cancelledPromptHandoffs"] = json!({"msg_c": "handoff"});
    before["unreadInputs"] = json!([input("msg_unread")]);
    before["nativeCompletionAdmissions"] = json!(["msg_done"]);
    let mut home = Home::new(before).await;
    assert_eq!(home.waits().await, ["msg_a", "msg_b"]);
    let kept = home.store.edit_line(CHAT, |line| (line.clone(), false)).await.unwrap().unwrap();
    assert_eq!(kept.cancelled_handoffs["msg_c"], json!("handoff"));
    assert_eq!(kept.unread.iter().map(|input| input.id.as_str()).collect::<Vec<_>>(), ["msg_unread"]);
    assert!(home.store.confirm_completion(CHAT, "msg_done").await.unwrap());

    home.store.unfile_lines().await.unwrap();
    assert_eq!(home.agent(), json!({"threads": {"codex-cli": {"state": {"codexThread": "thr_1"}}}}));
    home.leaves("msg_a", Left::Began).await;
    home.restart();
    assert_eq!(home.waits().await, ["msg_b"]);
    assert!(home.store.confirm_completion(CHAT, "msg_done").await.unwrap());
    assert_eq!(home.filed(), [] as [&str; 0]);
}

#[tokio::test]
async fn stop_that_won_the_line_edit_refuses_a_late_native_write() {
    let home = Home::new(agent(&["msg_a"])).await;
    home.store.write_messages(CHAT, vec![input("msg_a").row()]).await.unwrap();
    let start = Start { agent: "codex-cli".into(), ..Start::default() };
    home.store.edit_line(CHAT, |line| (line.find_mut("msg_a").unwrap().starts = Some(start), true)).await.unwrap();
    home.leaves("msg_a", Left::Starts("codex-cli".into())).await;
    // Stop owns the line first. The running adapter has passed its
    // cancellation check, but has not yet recorded the native write.
    home.store.edit_line(CHAT, |line| ((), line.stop_start("msg_a"))).await.unwrap();
    assert_eq!(home.agent()["missedPrompts"], json!(["msg_a"]));
    let attempt = Start { agent: "codex-cli".into(), handed: vec!["msg_a".into()], ..Start::default() };
    let write = home.store.start_handing(CHAT, "msg_a", attempt, false).await;
    assert_eq!(write.unwrap_err().kind(), std::io::ErrorKind::Interrupted);
}

#[tokio::test]
async fn a_kuvo_gone_back_to_has_what_waits_and_what_it_did_holds() {
    let mut home = Home::new(agent(&["msg_a", "msg_b"])).await;
    home.on_trial(true);
    home.restart();
    home.sends("msg_c").await;
    assert_eq!(home.filed(), ["msg_a", "msg_b", "msg_c"]);
    assert_eq!(home.agent()["threads"]["codex-cli"]["state"]["codexThread"], "thr_1");
    // Its turn is only starting: a Kuvo that ends now finds it first in line, whichever it is.
    let starts = Start { agent: "codex-cli".into(), handed: Vec::new(), ..Start::default() };
    home.store.edit_line(CHAT, |line| (line.find_mut("msg_a").unwrap().starts = Some(starts), true)).await.unwrap();
    home.leaves("msg_a", Left::Starts("codex-cli".into())).await;
    assert_eq!(home.waits().await, ["msg_b", "msg_c"]);
    assert_eq!(home.filed(), ["msg_a", "msg_b", "msg_c"]);
    assert!(home.agent().get("starting").is_none());

    // It goes back. That Kuvo sends the first two and is given another.
    home.on_trial(false);
    home.earlier(|inbox| {
        inbox.drain(..2);
        inbox.push(json!(input("msg_d")));
    });
    home.on_trial(true);
    home.restart();
    assert_eq!(home.waits().await, ["msg_c", "msg_d"]);
    assert!(!home.store.start_left(CHAT).await);
    assert!(home.knows("msg_a").await && home.knows("msg_b").await);

    // It goes back again, and sends all of it.
    home.leaves("msg_c", Left::Began).await;
    home.earlier(Vec::clear);
    home.tried_again();
    home.restart();
    assert_eq!(home.waits().await, [] as [&str; 0]);

    // The update stays: what waits is in the database alone, then and after the next one.
    home.sends("msg_e").await;
    home.on_trial(false);
    home.store.unfile_lines().await.unwrap();
    assert!(home.agent().get("inbox").is_none());
    home.on_trial(true);
    home.restart();
    assert_eq!(home.waits().await, ["msg_e"]);
}

// Kuvo ended between saving a change and writing its file, or couldn't write it. Whatever reads the
// file next in the same trial goes by what was saved, and the file has that too before long.
#[tokio::test]
async fn a_file_that_is_behind_never_undoes_what_was_saved() {
    let mut home = Home::new(agent(&["msg_a"])).await;
    home.on_trial(true);
    home.restart();
    assert_eq!(home.waits().await, ["msg_a"]);
    let before = home.agent();
    fs::remove_file(home.file()).unwrap();
    fs::create_dir(home.file()).unwrap();
    home.sends("msg_b").await;
    home.leaves("msg_a", Left::Began).await;
    fs::remove_dir(home.file()).unwrap();
    home.write(before);
    assert_eq!(Home::started(home.folder.path()).line(CHAT).await.unwrap().unwrap().len(), 1);
    home.restart();
    assert_eq!(home.waits().await, ["msg_b"]);
    assert_eq!(home.filed(), ["msg_a"]);
    home.store.catch_files_up().await.unwrap();
    assert_eq!(home.filed(), ["msg_b"]);
    assert_eq!(home.agent()["threads"]["codex-cli"]["state"]["codexThread"], "thr_1");

    // It goes back instead. What that Kuvo never had waits, without beginning by itself: nobody
    // knows here that it didn't. What had left the line stays gone.
    let mut before = home.agent();
    fs::remove_file(home.file()).unwrap();
    fs::create_dir(home.file()).unwrap();
    home.sends("msg_c").await;
    home.leaves("msg_b", Left::Began).await;
    fs::remove_dir(home.file()).unwrap();
    before["inbox"].as_array_mut().unwrap().push(json!({"id": "msg_d", "text": "msg_d", "files": [], "delivery": "queue"}));
    home.write(before);
    home.tried_again();
    home.restart();
    assert_eq!(home.waits().await, ["msg_d", "msg_c"]);
    let line = home.store.line(CHAT).await.unwrap().unwrap();
    assert_eq!(line.iter().map(crate::inbox::Input::begins_unanswered).collect::<Vec<_>>(), [false, true]);
}

// This version was up before the next one was tried, or its last trial's files were never cleared:
// no earlier Kuvo went on from them.
#[tokio::test]
async fn what_waits_goes_on_to_the_next_update() {
    for left in [false, true] {
        let mut home = Home::new(agent(&["msg_a"])).await;
        if left {
            home.on_trial(true);
            home.restart();
            assert_eq!(home.waits().await, ["msg_a"]);
            home.sends_unfiled("msg_b").await;
            home.on_trial(false);
            home.restart();
            assert_eq!(home.waits().await, ["msg_a", "msg_b"]);
        } else {
            home.sends("msg_b").await;
            home.store.unfile_lines().await.unwrap();
        }
        home.on_trial(true);
        home.sends_unfiled("msg_c").await;
        home.restart();
        assert_eq!(home.waits().await, ["msg_a", "msg_b", "msg_c"], "{left}");
        home.store.catch_files_up().await.unwrap();
        home.sends("msg_d").await;
        assert_eq!(home.filed(), ["msg_a", "msg_b", "msg_c", "msg_d"], "{left}");
    }
}

// BETA ONLY. A beta gone back to moved a message from the queue to the line, whose file was behind.
#[tokio::test]
async fn what_a_beta_moved_to_the_line_waits_there() {
    let mut home = Home::new(agent(&["msg_a"])).await;
    home.on_trial(true);
    home.restart();
    assert_eq!(home.waits().await, ["msg_a"]);
    home.store.kept_lines.database.change(|db| {
        let kept = json!({"shown": {"id": "msg_x", "text": "msg_x"}, "message": {"id": "msg_x", "text": "msg_x"}});
        rows::set_messages(db, Of::Queue, CHAT, &[Message { id: "msg_x".into(), state: State::Kept, input: kept.to_string() }], &[])?;
        rows::set_whole(db, Of::Queue, CHAT, Some("{}"))
    }).await.unwrap();
    home.sends_unfiled("msg_b").await;
    let index = home.folder.path().join("run/queues.json");
    assert!(fs::read_to_string(&index).unwrap().contains("msg_x"));

    home.earlier(|inbox| inbox.push(json!(input("msg_x"))));
    fs::write(index, json!({CHAT: {"formatVersion": 1}}).to_string()).unwrap();
    home.tried_again();
    home.restart();
    assert_eq!(home.waits().await, ["msg_a", "msg_x", "msg_b"]);
}

// A turn was starting as its file could no longer be written, and the update goes back.
#[tokio::test]
async fn a_start_that_kuvo_may_have_made_too_isnt_made_again() {
    for (id, handed, beta_took_it) in [
        ("msg_a", vec![], true),
        ("msg_a", vec!["msg_a".to_owned()], true),
        ("msg_a", vec!["msg_a".to_owned()], false),
        ("msg_late", vec![], false),
        ("msg_late", vec!["msg_late".to_owned()], false),
    ] {
        let mut home = Home::new(agent(&["msg_a", "msg_b"])).await;
        home.on_trial(true);
        home.restart();
        home.sends("msg_c").await;
        let before = home.agent();
        fs::remove_file(home.file()).unwrap();
        fs::create_dir(home.file()).unwrap();
        if id == "msg_late" {
            home.sends(id).await;
        }
        home.store.edit_line(CHAT, move |line| (line.find_mut(id).unwrap().starts = Some(Start::default()), true)).await.unwrap();
        home.leaves(id, Left::Starts("codex-cli".into())).await;
        home.store.edit_line(CHAT, |line| (line.starting.as_mut().unwrap().starts.as_mut().unwrap().handed = handed, true)).await.unwrap();
        fs::remove_dir(home.file()).unwrap();
        home.write(before);
        home.earlier(|inbox| inbox.retain(|input| !beta_took_it || input["id"] != id));
        home.tried_again();
        home.restart();
        let line = home.store.line(CHAT).await.unwrap().unwrap();
        let first = line.iter().find(|input| input.id == id);
        if beta_took_it {
            // Its own: it sent it, or a person took it out there.
            assert!(first.is_none(), "{first:?}");
            assert!(home.knows(id).await);
        } else {
            // Nobody can say, so it waits for the person.
            let first = first.unwrap();
            assert!(first.begins_unanswered() && first.starts.is_none(), "{first:?}");
        }
        assert_eq!(home.waits().await.iter().filter(|waits| *waits != id).collect::<Vec<_>>(), ["msg_a", "msg_b", "msg_c"].iter().filter(|other| **other != id).collect::<Vec<_>>());
    }
}

// The Kuvo it goes back to looks there before it takes a finished command in again.
#[tokio::test]
async fn a_finished_command_taken_in_on_trial_is_in_the_file() {
    let mut home = Home::new(agent(&[])).await;
    home.on_trial(true);
    home.restart();
    let done = crate::inbox::Input::new("msg_done".into(), "It's done.".into(), Vec::new(), Delivery::Queue);
    home.store.admit_completion(CHAT, done).await.unwrap();
    home.leaves("msg_done", Left::Began).await;
    assert_eq!(home.agent()["nativeCompletionAdmissions"], json!(["msg_done"]));
}

#[tokio::test]
async fn an_earlier_kuvo_installed_by_hand_never_loses_what_waits_here() {
    let mut home = Home::new(agent(&[])).await;
    home.sends("msg_a").await;
    home.store.unfile_lines().await.unwrap();
    home.leaves("msg_a", Left::Began).await;
    home.sends("msg_b").await;
    // It finds an empty line, and is given two more. One it sent already.
    home.earlier(|inbox| inbox.extend([json!(input("msg_a")), json!(input("msg_c"))]));
    home.on_trial(true);
    home.restart();
    assert_eq!(home.waits().await, ["msg_b", "msg_c"]);
}

#[tokio::test]
async fn what_waits_in_a_file_that_cant_be_read_isnt_said_to_be_nothing() {
    let mut home = Home::new(json!({"inbox": [{}]})).await;
    assert!(home.store.line(CHAT).await.is_err());
    home.restart();
    assert!(home.store.line(CHAT).await.is_err());
    home.write(agent(&["msg_a"]));
    assert_eq!(home.waits().await, ["msg_a"]);
}

#[tokio::test]
async fn a_conversation_that_goes_takes_what_is_known_of_its_messages_along() {
    let home = Home::new(agent(&["msg_a"])).await;
    home.sends("msg_b").await;
    assert!(home.store.delete(CHAT).await.unwrap());
    assert!(!home.knows("msg_a").await && !home.knows("msg_b").await);
}

#[tokio::test]
async fn outstanding_cut_after_staging_before_leaving_the_line() {
    let mut home = Home::new(agent(&["msg_a"])).await;
    let mut message = input("msg_a");
    message.text = "A whole paragraph. ".repeat(1600);
    let original = message.text.clone();
    let row = message.row();
    message.starts = Some(Start::default());
    home.store.edit_line(CHAT, move |line| (line.inputs[0] = message, true)).await.unwrap();
    home.store.write_messages(CHAT, vec![row]).await.unwrap();
    // Stop took the writer during snapshot capture. No leave or final event.
    home.store.edit_line(CHAT, |line| ((), line.stop_start("msg_a"))).await.unwrap();
    home.restart();
    assert!(home.waits().await.is_empty(), "a staged copy blocked the next message");
    let next = home.store.handover(CHAT, "codex-cli", "msg_b", true, None).await.unwrap();
    assert_eq!(next.history.unwrap_or_default().matches(&original).count(), 1);
}

#[tokio::test]
async fn outstanding_cut_after_a_continuation_carried_a_new_request() {
    use crate::session::{Outcome, PromptDelivery, TurnResult};
    let mut home = Home::new(agent(&[])).await;
    let store = &home.store;
    let requests = [input("msg_steer"), input("msg_another")];
    let mut rows = vec![input("msg_first").row()];
    rows.extend(requests.iter().map(Input::row));
    store.write_messages(CHAT, rows).await.unwrap();
    let result = TurnResult {
        outcome: Outcome::AgentExited(None),
        took_prompt: true,
        missed: requests.iter().map(|input| input.id.clone()).collect(),
    };
    store.note_seen(CHAT, "claude-code", "msg_first", "msg_another", &result, None, PromptDelivery::Sent).await.unwrap();
    let next = store.handover(CHAT, "claude-code", "msg_first", false, None).await.unwrap();
    assert!(next.carries);
    let attempt = Start { agent: "claude-code".into(), handed: vec!["msg_continuation".into()], ..Start::default() };
    store.start_handing(CHAT, "msg_first", attempt, true).await.unwrap();
    store.unconfirmed_start(CHAT, "msg_first").await.unwrap();
    home.restart();
    let line = home.store.line_after_restart(CHAT).await.unwrap().unwrap();
    let next = home.store.handover(CHAT, "codex-cli", "msg_new", true, None).await.unwrap();
    let history = next.history.unwrap_or_default();
    for request in &requests {
        assert!(!history.contains(&request.text), "Unconfirmed words were repeated");
        assert!(line.iter().any(|m| m.id == request.id && m.listed(CHAT)["unconfirmed"] == true));
    }
    // The first reply isn't proof. A receipt for the continuation is,
    // even if the resident ends before it can release the waiting inputs.
    let start = line[0].starts.as_ref().unwrap();
    assert!(!home.store.carrier_confirmed(CHAT, start).await.unwrap());
    home.store.confirm_start(CHAT, "claude-code", "msg_first").await.unwrap();
    home.restart();
    for input in home.store.line_after_restart(CHAT).await.unwrap().unwrap() {
        assert!(home.store.carrier_confirmed(CHAT, input.starts.as_ref().unwrap()).await.unwrap());
    }
    home.store.start_settled(CHAT, "msg_first", false).await.unwrap();
    assert!(home.waits().await.is_empty());
    assert!(home.agent().get("missedPrompts").is_none());
}
