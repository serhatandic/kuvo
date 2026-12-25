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
    assert_eq!((kept.held.as_slice(), kept.in_turn, &kept.cancelled_handoffs["msg_c"]), (&["msg_a".to_owned()][..], true, &json!("handoff")));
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
async fn a_kuvo_gone_back_to_has_what_waits_and_what_it_did_holds() {
    let mut home = Home::new(agent(&["msg_a", "msg_b"])).await;
    home.on_trial(true);
    home.sends("msg_c").await;
    assert_eq!(home.filed(), ["msg_a", "msg_b", "msg_c"]);
    assert_eq!(home.agent()["threads"]["codex-cli"]["state"]["codexThread"], "thr_1");
    // Its turn is only starting: a Kuvo that ends now finds it first in line, whichever it is.
    let starts = Start { agent: "codex-cli".into(), handed: Vec::new() };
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
