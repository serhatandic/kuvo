//! Real workspace, clicks, keyboard, list, composer and transport client.
//! Extend the desktop stand-in with the protocol's frozen group chat fixtures.
use crate::{
    area::Area,
    stand_in::{Pieces, Replies, StandIn},
    workspace::Workspace,
};
use gpui::{AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use kuvo_box::{
    BoxClient, Result,
    transport::{Closer, Request, Response, Stream, Transport},
};
use kuvo_ui::{
    ActiveTheme as _, Appearance, Theme,
    selection::{self, Spot, UnitId},
    theme::TextSize,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, mpsc};

#[derive(Clone)]
struct Host {
    base: StandIn,
    state: Arc<Mutex<State>>,
}
struct State {
    directory: Value,
    detail: Value,
    writes: Vec<Request>,
    /// Its box offers group chats with a leader; it has some made before them.
    offers: bool,
    /// Its computer takes an answer at once.
    confirms: bool,
    takes_files: bool,
}
const NOW: f64 = 1_794_650_000_000.;
fn fixture() -> Value {
    serde_json::from_str(include_str!("../../../../box/crates/kuvo_protocol/tests/group_chats/detail.json")).unwrap()
}
impl Host {
    fn new() -> Self {
        let dir: Value = serde_json::from_str(include_str!("../../../../box/crates/kuvo_protocol/tests/group_chats/directory.json")).unwrap();
        let mut directory = dir["body"].clone();
        let mut detail = fixture();
        for p in [
            &mut detail["members"][0]["person"],
            &mut directory["candidates"]["candidates"][0]["person"],
        ] {
            p["member"] = json!({"bot":"bot_mira"});
            p["name"] = "Mira".into();
        }
        let waiting = &mut directory["list"]["groupChats"][0];
        waiting["leader"] = "bot_mira".into();
        waiting["groupChat"]["id"] = "group_chat_search".into();
        detail["summary"] = waiting.clone();
        detail["status"] = waiting["activity"].clone();
        detail["actions"] = json!({"send":true,"stop":true,"viewed":false});
        detail["members"].as_array_mut().unwrap().truncate(1);
        for field in ["result", "rest", "purpose", "page", "asks"] {
            detail.as_object_mut().unwrap().remove(field);
        }
        detail["results"] = json!([]);
        let state = State {
            directory,
            detail,
            writes: vec![],
            offers: true,
            confirms: true,
            takes_files: false,
        };
        Self {
            base: StandIn::at(Replies::Never, NOW),
            state: Arc::new(Mutex::new(state)),
        }
    }
    fn writes(&self, path: &str) -> Vec<Value> {
        self.state
            .lock()
            .unwrap()
            .writes
            .iter()
            .filter(|r| r.path == path)
            .map(|r| r.body.clone().unwrap())
            .collect()
    }
}
impl Transport for Host {
    fn send(&self, r: &Request) -> Result<Response> {
        let path = r.route();
        if path == "kuvo/info" && self.state.lock().unwrap().offers {
            let mut response = self.base.send(r)?;
            let mut info: Value = serde_json::from_slice(&response.body).unwrap();
            let features = info["features"].as_array_mut().unwrap();
            features.push("group_chats".into());
            if self.state.lock().unwrap().takes_files {
                features.push("group_chats.files".into());
            }
            response.body = serde_json::to_vec(&info).unwrap();
            return Ok(response);
        }
        if !path.starts_with("kuvo/group_chats") {
            return self.base.send(r);
        }
        let mut state = self.state.lock().unwrap();
        let answer = match (r.method.as_str(), path) {
            ("GET", "kuvo/group_chats") if state.directory["list"].is_null() => return Err(kuvo_box::Error::NotRunning("no answer yet".into())),
            ("GET", "kuvo/group_chats") => state.directory["list"].clone(),
            ("GET", "kuvo/group_chats/candidates") => state.directory["candidates"].clone(),
            ("GET", "kuvo/group_chats/group_chat_grpsearch") => state.detail.clone(),
            ("GET", "kuvo/group_chats/group_chat_search") => {
                assert!(r.path.starts_with("kuvo/group_chats/group_chat_search?host=keyA&after="));
                state.detail.clone()
            }
            ("POST", _) => {
                let spec = kuvo_protocol::route("POST", path).unwrap();
                kuvo_protocol::check_shape(spec.body.unwrap(), r.body.as_ref()).unwrap();
                state.writes.push(r.clone());
                let request = r.body.as_ref().unwrap();
                let confirms = state.confirms;
                let d = &mut state.detail;
                if path.ends_with("/send") && d["summary"]["state"] == "awaitingPurpose" {
                    d["summary"]["state"] = "discussing".into();
                    d["summary"]["revision"] = 2.into();
                    d["summary"]["name"] = "Offline search".into();
                    d["status"] = "Neon is answering…".into();
                    d["speaker"] = json!({"session":"ses_neon"});
                    d["purpose"] = request["text"].clone();
                    d["members"].as_array_mut().unwrap().push(fixture()["members"][1].clone());
                    d["page"] = json!({"after":0,"through":2,"more":false,"messages":[
                        {"sequence":1,"at":123,"timeWords":"Now","kind":"user","text":request["text"]},
                        {"sequence":2,"at":124,"timeWords":"Now","kind":"added","text":"Mira added Neon, a session on Atlas."}
                    ]});
                    // As a box keeps them.
                    if let Some(files) = request["files"].as_array() {
                        d["page"]["messages"][0]["files"] = files.iter().map(|file| {
                            let name = file["name"].as_str().unwrap();
                            json!({"id":"a1","name":name,"size":4,"kind":"pdf","kindLabel":"PDF","computer":"Studio",
                                "path":format!("/kept/{name}"),"uri":format!("file:///kept/{name}")})
                        }).collect();
                    }
                } else if path.ends_with("/stop") {
                    d["summary"]["state"] = "resting".into();
                    d["summary"]["revision"] = 3.into();
                    d["status"] = "Stopped by you".into();
                    d["rest"] = json!({"reason":"stopped","at":125});
                    d["actions"]["stop"] = false.into();
                    d["page"] = json!({"after":2,"through":3,"more":false,"messages":[
                        {"sequence":3,"at":125,"timeWords":"Now","kind":"notice","text":"You stopped the chat before Neon answered."}
                    ]});
                    d.as_object_mut().unwrap().remove("speaker");
                } else if path.ends_with("/answer") && confirms {
                    d["asks"].as_array_mut().unwrap().retain(|ask| ask["id"] != request["ask"]);
                    if let Some(text) = request.get("text") {
                        for result in ["result", "results"] {
                            let result = if result == "result" { &mut d["result"] } else { &mut d["results"][0] };
                            result["open"][0].as_object_mut().unwrap().remove("forYou");
                            result["open"][0]["answer"] = json!({"text":text,"by":"You","at":126,"timeWords":"now"});
                        }
                        d["page"] = json!({"after":3,"through":4,"more":false,"messages":[
                            {"sequence":4,"at":126,"timeWords":"Now","kind":"user","text":text,"answers":"How long is it kept?"}
                        ]});
                    }
                }
                if confirms {
                    json!({"operation":request["operation"],"groupChat":d["summary"]["groupChat"],"status":"accepted","sequence":1})
                } else {
                    json!({"operation":request["operation"],"groupChat":d["summary"]["groupChat"],"status":"pending"})
                }
            }
            _ => panic!("Unexpected group chat route {r:?}"),
        };
        let body = serde_json::to_vec(&answer).unwrap();
        kuvo_protocol::check_answer(&r.method, &r.path, 200, "application/json", &body).unwrap();
        Ok(Response {
            status: 200,
            body,
            content_type: Some("application/json".into()),
        })
    }
    fn streams(&self) -> bool {
        false
    }
    fn here(&self) -> bool {
        true
    }
    fn open(&self, r: &Request, hold: &dyn Fn(Closer) -> bool) -> Result<Stream> {
        self.base.open(r, hold)
    }
    fn describe(&self) -> String {
        "Studio".into()
    }
}
fn open(cx: &mut TestAppContext, host: impl Transport + 'static, appearance: Appearance) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(appearance, cx);
        crate::bind_keys(cx);
    });
    let window = cx.add_window(move |window, cx| Workspace::new(BoxClient::new(host), false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1180.), px(920.)));
    workspace.update_in(cx, |w, _, cx| {
        w.set_now(NOW, cx);
        w.read_at_once(cx);
    });
    cx.run_until_parked();
    workspace.update_in(cx, |w, window, cx| w.show_area(crate::area::Area::Bots, window, cx));
    cx.run_until_parked();
    (workspace, cx)
}
fn click(cx: &mut VisualTestContext, id: &'static str) {
    let bounds = cx.debug_bounds(id).unwrap_or_else(|| panic!("Missing {id}"));
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn leader_alone_first_message_member_picker_and_result(cx: &mut TestAppContext) {
    let host = Host::new();
    let (workspace, cx) = open(cx, host.clone(), Appearance::Light);
    assert!(cx.debug_bounds("new-group").is_none());
    click(cx, "new-menu");
    click(cx, "menu-item-New Group Chat");
    assert_eq!(workspace.read_with(cx, |w, cx| w.title(cx).0.unwrap().to_string()), "Create Group Chat");
    click(cx, "group-chat-leader-0");
    click(cx, "group-chat-create");
    let created = host.writes("kuvo/group_chats");
    assert_eq!(created.len(), 1);
    assert_eq!(created[0]["leader"], "bot_mira");
    assert_eq!(created[0]["host"], "keyA");
    assert!(created[0].get("members").is_none());
    assert!(cx.debug_bounds("composer-card").is_some());
    assert!(cx.debug_bounds("composer-attach").is_some());
    assert!(cx.debug_bounds("group-chat-stop").is_none());
    cx.simulate_keystrokes("enter");
    assert!(host.writes("kuvo/group_chats/group_chat_search/send").is_empty());
    cx.simulate_input("What works offline?");
    click(cx, "new-menu");
    click(cx, "menu-item-New Group Chat");
    click(cx, "group-group_chat_search");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let sent = host.writes("kuvo/group_chats/group_chat_search/send");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["text"], "What works offline?");
    assert!(cx.debug_bounds("group-chat-message-2").is_some());
    assert!(cx.debug_bounds("group-chat-status").unwrap().origin.y >= cx.debug_bounds("group-chat-message-2").unwrap().bottom());
    assert!(cx.debug_bounds("working-row").is_some());
    assert_eq!(workspace.read_with(cx, |w, cx| w.title(cx).1.unwrap().to_string()), "Group Chat");
    cx.simulate_input("@");
    cx.run_until_parked();
    assert!(cx.debug_bounds("mention-list").is_some());
    cx.simulate_input("Neon");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.simulate_input("Check titles");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let sent = host.writes("kuvo/group_chats/group_chat_search/send");
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1]["mentions"], json!([{"session":"ses_neon"}]));
    assert_eq!(sent[1]["text"], "@Neon Check titles");
    click(cx, "composer-stop");
    assert_eq!(host.writes("kuvo/group_chats/group_chat_search/stop").len(), 1);
    // It's at rest, and the next message takes it up again.
    assert!(cx.debug_bounds("group-chat-message-3").is_some());
    assert!(cx.debug_bounds("composer-card").is_some());
    assert!(cx.debug_bounds("composer-stop").is_none());
    assert!(cx.debug_bounds("working-row").is_none());
    assert_eq!(workspace.read_with(cx, |w, cx| w.title(cx).0.unwrap().to_string()), "Offline search");
    assert!(cx.debug_bounds("group-chat-status").is_none(), "at rest nothing is said");
}

/// The chat at rest after its result, led by Mira.
fn rested(state: &State) -> Value {
    let mut detail = fixture();
    detail["summary"]["leader"] = "bot_mira".into();
    detail["members"][0]["person"] = state.detail["members"][0]["person"].clone();
    for ask in detail["asks"].as_array_mut().unwrap() {
        ask["shown"]["from"] = json!({"name":"Mira","bot":"bot_mira"});
    }
    detail["page"]["after"] = 0.into();
    detail["page"]["messages"].as_array_mut().unwrap().splice(0..0, [
        json!({"sequence":1,"at":120,"timeWords":"Earlier","kind":"question","author":{"bot":"bot_mira"},"text":"Which parts need a network?"}),
        json!({"sequence":2,"at":121,"timeWords":"Earlier","kind":"speech","author":{"session":"ses_neon"},"text":"Only file contents."}),
    ]);
    detail
}

#[gpui::test]
fn what_a_result_leaves_to_you_is_asked_over_the_message_box_then_the_work(cx: &mut TestAppContext) {
    let host = Host::new();
    {
        let mut state = host.state.lock().unwrap();
        state.detail = rested(&state);
    }
    let (workspace, cx) = open(cx, host.clone(), Appearance::Dark);
    click(cx, "group-group_chat_search");
    assert_eq!(host.writes("kuvo/group_chats/group_chat_search/viewed")[0]["through"], 3);
    let result = cx.debug_bounds("group-chat-message-3").unwrap();
    assert!(cx.debug_bounds("group-chat-status").is_none(), "at rest nothing is said");
    // One card for both, the question first.
    let ask = cx.debug_bounds("group-chat-ask-ask-card").unwrap();
    assert!(ask.top() >= result.bottom() && ask.bottom() <= cx.debug_bounds("composer-card").unwrap().top());
    assert!(cx.debug_bounds("group-chat-ask-ask-pager").is_some());
    click(cx, "group-chat-ask-ask-option-0");
    let answers = || host.writes("kuvo/group_chats/group_chat_search/answer");
    assert_eq!(answers().len(), 1);
    assert_eq!((&answers()[0]["ask"], &answers()[0]["yes"], &answers()[0]["text"]), (&json!("question:result_search:0"), &json!(true), &json!("Two weeks")));
    reread(&workspace, cx);
    // It's said in the chat with what it answers over it.
    assert!(cx.debug_bounds("group-chat-answers").unwrap().bottom() <= cx.debug_bounds("group-chat-message-4").unwrap().bottom());
    assert!(cx.debug_bounds("group-chat-ask-ask-pager").is_none());
    assert!(cx.debug_bounds("group-chat-ask-proposal-task_search").is_some());
    // (A press meant for the card before this one isn't this one's.)
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    click(cx, "group-chat-ask-proposal-accept");
    assert_eq!((&answers()[1]["ask"], &answers()[1]["yes"], answers()[1].get("text")), (&json!("split:result_search"), &json!(true), None));
    reread(&workspace, cx);
    assert!(cx.debug_bounds("group-chat-ask-ask-card").is_none());
    assert!(cx.debug_bounds("composer-card").is_some());
}

/// Its own computer is away: the answer waits there, and isn't asked again meanwhile.
#[gpui::test]
fn an_answer_that_waits_for_the_chats_computer_isnt_asked_again(cx: &mut TestAppContext) {
    let host = Host::new();
    {
        let mut state = host.state.lock().unwrap();
        state.detail = rested(&state);
        state.detail["asks"].as_array_mut().unwrap().truncate(1);
        state.confirms = false;
    }
    let (workspace, cx) = open(cx, host.clone(), Appearance::Light);
    click(cx, "group-group_chat_search");
    click(cx, "group-chat-ask-ask-option-0");
    reread(&workspace, cx);
    assert!(cx.debug_bounds("group-chat-ask-ask-card").is_none());
    let operation = host.writes("kuvo/group_chats/group_chat_search/answer")[0]["operation"].clone();
    {
        let mut state = host.state.lock().unwrap();
        let chat = state.detail["summary"]["groupChat"].clone();
        state.detail["deliveries"] = json!([{"operation":operation,"groupChat":chat,"status":"failed","words":"Studio couldn’t save the answer."}]);
    }
    reread(&workspace, cx);
    assert!(cx.debug_bounds("group-chat-ask-ask-card").is_some(), "it didn't get there, so it's asked again");
    assert!(cx.debug_bounds("group-chat-command-error").is_some());
}

#[gpui::test]
fn a_chat_says_who_it_waits_for_and_why(cx: &mut TestAppContext) {
    let host = Host::new();
    {
        let mut state = host.state.lock().unwrap();
        let d = &mut state.detail;
        d["summary"]["state"] = "discussing".into();
        d["summary"]["waiting"] = true.into();
        d["summary"]["waitsForYou"] = 0.into();
        d["status"] = "Neon is answering…".into();
        d["members"].as_array_mut().unwrap().push(fixture()["members"][1].clone());
        d["waiting"] = json!({"id":"turn_2","kind":"turn","member":{"session":"ses_neon"},"leads":false,"since":124,"sinceWords":"12:58",
            "why":"queued","whyWords":"it answers after its current task","goOn":true,"leaders":[]});
        d["page"] = page(&[("question", mira(), "Which titles?")]);
        state.directory["list"]["groupChats"][0] = d["summary"].clone();
    }
    let (workspace, cx) = open(cx, host.clone(), Appearance::Light);
    assert!(cx.debug_bounds("bot-avatar-waits").is_some(), "nobody works, so the list has no green");
    click(cx, "group-group_chat_search");
    let words = |cx: &mut VisualTestContext| {
        let chat = active(&workspace, cx);
        chat.read_with(cx, |chat, cx| {
            let data = chat.data.read(cx);
            data.status_words(data.detail.as_ref().unwrap())
        })
    };
    assert_eq!(words(cx), "Waiting for Neon since 12:58 · it answers after its current task");
    assert!(cx.debug_bounds("working-row").is_some());
    click(cx, "group-chat-go-on");
    assert_eq!(host.writes("kuvo/group_chats/group_chat_search/go-on")[0]["waiting"], "turn_2");
    // Its turn began: it's at work, until it says nothing for a while.
    let say = |why: &str, words: &str| {
        let mut state = host.state.lock().unwrap();
        state.detail["waiting"]["why"] = why.into();
        state.detail["waiting"]["whyWords"] = words.into();
    };
    say("noReply", "");
    reread(&workspace, cx);
    assert_eq!(words(cx), "Neon is answering…");
    say("noReply", "no reply yet");
    reread(&workspace, cx);
    assert_eq!(words(cx), "Waiting for Neon since 12:58 · no reply yet");
}

#[gpui::test]
fn every_frame_of_a_group_chats_steps(cx: &mut TestAppContext) {
    let host = Host::new();
    {
        let mut state = host.state.lock().unwrap();
        let d = &mut state.detail;
        d["summary"]["state"] = "discussing".into();
        d["summary"]["waitsForYou"] = 0.into();
        d["status"] = "Neon is answering…".into();
        d["members"].as_array_mut().unwrap().push(fixture()["members"][1].clone());
        d["speaker"] = json!({"session":"ses_neon"});
        d["page"] = page(&[("question", mira(), "Which titles?")]);
    }
    let (workspace, cx) = open(cx, host.clone(), Appearance::Light);
    click(cx, "group-group_chat_search");
    let data = active(&workspace, cx).read_with(cx, |chat, _| chat.data.clone());
    let read = |cx: &mut VisualTestContext| {
        data.update(cx, |data, cx| data.read(cx));
        cx.run_until_parked();
    };
    let next_frame = |cx: &mut VisualTestContext| {
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    };
    let top = |cx: &mut VisualTestContext| cx.debug_bounds("group-chat-message-1").unwrap().top();
    let start = top(cx);
    let line = cx.debug_bounds("working-row").unwrap();
    for n in 0..3 {
        for (verb, running, done) in [("Running", true, n), ("Ran", false, n + 1)] {
            host.state.lock().unwrap().detail["line"] = json!({
                "phase":"running", "mark":"make", "title":format!("{verb} several commands"), "order":n + done + 1,
                "line":{"step":format!("c{n}"), "verb":verb, "object":"several commands", "running":running, "look":"work"}
            });
            read(cx);
            for frame in 0..=16 {
                if frame != 0 {
                    next_frame(cx);
                }
                assert_eq!(top(cx), start, "{verb}, frame {frame}");
                assert_eq!(cx.debug_bounds("working-row").unwrap(), line);
            }
        }
    }
    {
        let mut state = host.state.lock().unwrap();
        let d = &mut state.detail;
        d["summary"]["state"] = "resting".into();
        d["actions"]["stop"] = false.into();
        d.as_object_mut().unwrap().remove("speaker");
        d.as_object_mut().unwrap().remove("line");
    }
    read(cx);
    assert!(cx.debug_bounds("working-row").is_none());
    assert_eq!(top(cx), start, "first frame");
    let mut last = start;
    for frame in 1..=20 {
        next_frame(cx);
        let here = top(cx);
        assert!(here >= last && here - last < px(10.), "frame {frame}: {last:?} to {here:?}");
        if frame == 3 {
            read(cx);
            assert_eq!(top(cx), here);
        }
        if frame >= 15 {
            assert_eq!(here - start, px(4.), "frame {frame}");
        }
        last = here;
    }
}

/// A member that stands still for you is asked for right there, and answered in its own conversation.
#[gpui::test]
fn what_the_member_at_work_asks_you_is_answered_in_the_chat(cx: &mut TestAppContext) {
    let host = Host::new();
    let line = |look: &str, words: &str| json!({"phase":"did","mark":"other","title":words,"order":1,"line":{"step":"group","object":words,"running":false,"look":look}});
    {
        let mut state = host.state.lock().unwrap();
        let d = &mut state.detail;
        d["summary"]["state"] = "discussing".into();
        d["summary"]["waitsForYou"] = 0.into();
        d["status"] = "Neon is answering…".into();
        d["members"].as_array_mut().unwrap().push(fixture()["members"][1].clone());
        d["speaker"] = json!({"session":"ses_neon"});
        d["line"] = line("work", "Reading files");
        d["page"] = page(&[("question", mira(), "Which titles?")]);
    }
    let mut ask = crate::stand_in::redis_permission();
    ask["session"] = "ses_neon".into();
    host.base.add_agent_session("ses_neon");
    host.base.set_asks("ses_neon", vec![ask]);
    let (workspace, cx) = open(cx, host.clone(), Appearance::Light);
    click(cx, "group-group_chat_search");
    const CARD: &str = "group-chat-ask-ses_neon-ask-card";
    assert!(cx.debug_bounds(CARD).is_none(), "nothing is followed while it works");
    host.state.lock().unwrap().detail["line"] = line("you", "Needs your answer");
    reread(&workspace, cx);
    let card = cx.debug_bounds(CARD).expect("its ask");
    assert!(card.bottom() <= cx.debug_bounds("composer-card").unwrap().top());
    assert!(cx.debug_bounds("group-chat-go-on").is_none());
    host.state.lock().unwrap().detail["line"] = line("work", "Running a command");
    reread(&workspace, cx);
    assert!(cx.debug_bounds(CARD).is_none());
}

/// The leader is missing: another bot can lead, and which one is yours to say.
#[gpui::test]
fn you_choose_who_leads_when_the_leader_is_missing(cx: &mut TestAppContext) {
    let host = Host::new();
    let bot = |id: &str, name: &str| {
        let mut member = fixture()["members"][0].clone();
        member["person"]["member"] = json!({"bot":id});
        member["person"]["name"] = name.into();
        member
    };
    {
        let mut state = host.state.lock().unwrap();
        let d = &mut state.detail;
        d["summary"]["state"] = "discussing".into();
        d["summary"]["waitsForYou"] = 0.into();
        d["members"].as_array_mut().unwrap().push(bot("bot_docs", "Docs Keeper"));
        d["waiting"] = json!({"id":"turn_3","kind":"turn","member":{"bot":"bot_mira"},"leads":true,"since":124,"sinceWords":"13:02",
            "why":"noReply","whyWords":"no reply yet","goOn":false,"leaders":[{"bot":"bot_docs"}]});
        d["page"] = page(&[("question", mira(), "Which titles?")]);
    }
    let (workspace, cx) = open(cx, host.clone(), Appearance::Dark);
    click(cx, "group-group_chat_search");
    click(cx, "group-chat-lead");
    let led = || host.writes("kuvo/group_chats/group_chat_search/lead");
    assert_eq!((&led()[0]["leader"], &led()[0]["waiting"]), (&json!("bot_docs"), &json!("turn_3")));
    // With more than one, you pick.
    {
        let mut state = host.state.lock().unwrap();
        state.detail["members"].as_array_mut().unwrap().push(bot("bot_wren", "Wren"));
        state.detail["waiting"]["leaders"] = json!([{"bot":"bot_docs"},{"bot":"bot_wren"}]);
    }
    reread(&workspace, cx);
    assert!(cx.debug_bounds("group-chat-lead").is_none());
    click(cx, "group-chat-choose-leader");
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    assert_eq!(led().last().unwrap()["leader"], "bot_wren");
    // At rest because the leader couldn't go on, it's offered all the same.
    {
        let mut state = host.state.lock().unwrap();
        let d = &mut state.detail;
        d.as_object_mut().unwrap().remove("waiting");
        d["summary"]["state"] = "resting".into();
        d["summary"]["attention"] = "Mira couldn’t go on: its sign-in has expired.".into();
        d["rest"] = json!({"reason":"failed","at":126,"member":{"bot":"bot_mira"},"leaders":[{"bot":"bot_docs"}]});
        d["members"].as_array_mut().unwrap().pop();
    }
    reread(&workspace, cx);
    click(cx, "group-chat-lead");
    assert_eq!((&led().last().unwrap()["leader"], led().last().unwrap().get("waiting")), (&json!("bot_docs"), None));
}

fn active(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<super::Chat> {
    workspace.read_with(cx, |w, cx| {
        let area = w.area_view(Area::Bots).unwrap().read(cx);
        area.group_chats().unwrap().read(cx).active.clone().unwrap()
    })
}
/// Reads the open chat again, as its feed does.
fn reread(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    active(workspace, cx).update(cx, |chat, cx| chat.show(false, cx));
    active(workspace, cx).update(cx, |chat, cx| chat.show(true, cx));
    cx.run_until_parked();
}

#[gpui::test]
fn its_line_in_a_members_own_chat_opens_it_even_on_a_narrow_screen(cx: &mut TestAppContext) {
    let host = Host::new();
    host.base.add_message(
        "ses_dark",
        json!({"type":"user","id":"turn","time":{"created":NOW},"text":"[Group Chat] Answer",
        "metadata":{"kuvo":{"person":false,"note":{"from":"Group Chat","line":"Offline search"},
            "groupTurn":{"groupChat":{"host":"keyA","id":"group_chat_search"},"name":"Offline search","kind":"speak"}}}}),
    );
    let (workspace, cx) = open(cx, host.clone(), Appearance::Dark);
    cx.simulate_resize(size(px(840.), px(850.)));
    workspace.update_in(cx, |w, window, cx| {
        TextSize::set(TextSize::Larger, cx);
        w.open_read_at_once("ses_dark", window, cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("group-chat-status").is_none());
    click(cx, "group-group_chat_search:keyA");
    assert_eq!(workspace.read_with(cx, |w, _| w.area()), Area::Bots);
    assert!(cx.debug_bounds("composer-card").is_some());
    click(cx, "group-chat-roster");
    assert!(cx.debug_bounds("group-chat-choice-0").is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("group-chat-choice-0").is_none());
    assert!(host.writes("kuvo/group_chats/group_chat_search/send").is_empty());
}

/// Where a member stopped at a sign-in, the chat's line leads to that member's own chat, whose bar
/// asks for it. Without a chat to lead to, it only says so.
#[gpui::test]
fn its_line_leads_to_the_member_that_waits_for_a_sign_in(cx: &mut TestAppContext) {
    let host = Host::new();
    let says = |open: Value| {
        let d = &mut host.state.lock().unwrap().detail;
        d.as_object_mut().unwrap().remove("waiting");
        d["summary"]["state"] = "resting".into();
        d["summary"]["attention"] = "Mira is signed out.".into();
        d["summary"]["open"] = open;
        if d["summary"]["open"].is_null() {
            d["summary"].as_object_mut().unwrap().remove("open");
        }
    };
    says(Value::Null);
    let (workspace, cx) = open(cx, host.clone(), Appearance::Light);
    click(cx, "group-group_chat_search");
    assert!(cx.debug_bounds("group-chat-status").is_some());
    assert!(cx.debug_bounds("group-chat-status-opens").is_none());
    says(json!({"session":"ses_dark"}));
    reread(&workspace, cx);
    click(cx, "group-chat-status-opens");
    assert_eq!(workspace.read_with(cx, |w, _| (w.area(), w.opened().map(str::to_owned))), (Area::Sessions, Some("ses_dark".into())));
}

/// One made for the chat is in no list of sessions, so its face, its name and its row among the
/// members each open its own conversation.
#[gpui::test]
fn a_members_own_conversation_opens_from_the_chat(cx: &mut TestAppContext) {
    let host = Host::new();
    {
        let detail = &mut host.state.lock().unwrap().detail;
        let mut neon = fixture()["members"][1].clone();
        neon["person"]["member"] = json!({"session":"ses_dark"});
        neon["person"]["name"] = "Neon".into();
        neon["person"].as_object_mut().unwrap().remove("conversation");
        detail["members"] = json!([detail["members"][0], neon]);
        detail["page"] = page(&[("speech", json!({"session":"ses_dark"}), "Titles first.")]);
    }
    let (workspace, cx) = open(cx, host.clone(), Appearance::Light);
    let at = |cx: &mut VisualTestContext| workspace.read_with(cx, |w, _| (w.area(), w.opened().map(str::to_owned)));
    for steps in [&["face-group-chat-message-1"][..], &["name-group-chat-message-1"], &["group-chat-roster", "group-chat-choice-1"], &["group-chat-roster", "key:down enter"]] {
        click(cx, "group-group_chat_search");
        assert_eq!(at(cx).0, Area::Bots);
        for step in steps {
            match step.strip_prefix("key:") {
                Some(keys) => { cx.simulate_keystrokes(keys); cx.run_until_parked(); }
                None => click(cx, step),
            }
        }
        assert_eq!(at(cx), (Area::Sessions, Some("ses_dark".into())), "{steps:?}");
    }
}

/// A notice from 0.7.2 names a group chat by the id it had there: it opens as it is today, also where the
/// list comes later, and one deleted since opens nothing.
#[gpui::test]
fn what_names_a_group_chat_as_0_7_2_did_opens_it(cx: &mut TestAppContext) {
    let host = Host::new();
    let list = {
        let mut state = host.state.lock().unwrap();
        state.directory["list"]["groupChats"][0]["groupChat"]["id"] = "group_chat_grpsearch".into();
        state.directory["list"].take()
    };
    let (workspace, cx) = open(cx, host.clone(), Appearance::Light);
    let picked = |cx: &mut VisualTestContext| workspace.read_with(cx, |w, cx| w.area_view(Area::Bots).unwrap().read(cx).selected().map(str::to_owned));
    workspace.update_in(cx, |w, window, cx| w.open_group("grp_search", window, cx));
    cx.run_until_parked();
    assert_eq!(picked(cx).as_deref(), Some("group:grp_search"), "not known yet");
    host.state.lock().unwrap().directory["list"] = list;
    workspace.update_in(cx, |w, _, cx| w.read_at_once(cx));
    cx.run_until_parked();
    assert_eq!(picked(cx).as_deref(), Some("group_chat:group_chat_grpsearch:keyA"));
    workspace.update_in(cx, |w, window, cx| w.open_group("grp_gone", window, cx));
    cx.run_until_parked();
    assert_eq!(picked(cx).as_deref(), Some("group_chat:group_chat_grpsearch:keyA"));
}

#[gpui::test]
fn an_old_computer_isnt_asked_for_group_chats_and_offers_none(cx: &mut TestAppContext) {
    let host = StandIn::at(Replies::Never, NOW);
    host.set_lacks(&["group_chats"]);
    let (_, cx) = open(cx, host.clone(), Appearance::Light);
    assert!(cx.debug_bounds("new-group").is_none());
    click(cx, "new-menu");
    assert!(cx.debug_bounds("menu-item-New Bot").is_some() && cx.debug_bounds("menu-item-New Group Chat").is_none());
    assert!(host.seen_at("GET", "kuvo/group_chats").is_empty());
}

#[gpui::test]
fn the_sidebar_says_nothing_of_computers_asleep_offline_or_outdated(cx: &mut TestAppContext) {
    let host = Host::new();
    let first = |host: &Host, cx: &mut TestAppContext| {
        let (_, cx) = open(cx, host.clone(), Appearance::Light);
        cx.debug_bounds("group-group_chat_search").unwrap()
    };
    let alone = first(&host, cx);
    {
        let mut state = host.state.lock().unwrap();
        let list = &mut state.directory["list"];
        for (key, name, freshness, notice) in [
            ("keyB", "Sandbox", "unavailable", "Asleep on Sandbox"),
            ("keyC", "Atlas", "unavailable", "Reconnecting to Atlas…"),
            ("keyD", "Mini", "unsupported", "Update Mini to join group chats."),
            ("keyE", "Lab", "checking", "Checking Lab…"),
        ] {
            list["computers"].as_array_mut().unwrap().push(json!({"key":key,"name":name,"freshness":freshness,"notice":notice}));
        }
        // What's known of a chat on one of them stays listed.
        let chat = &mut list["groupChats"][0];
        chat["freshness"] = "stale".into();
        chat["notice"] = "Asleep on Sandbox".into();
    }
    assert_eq!(first(&host, cx), alone, "the chats stay where they were");
}

/// The one made last on top. A chat whose computer doesn't say when it was
/// made comes after them, by name.
#[gpui::test]
fn the_group_chat_made_last_is_on_top(cx: &mut TestAppContext) {
    let host = Host::new();
    let day = 86_400_000.;
    {
        let mut state = host.state.lock().unwrap();
        let rows = state.directory["list"]["groupChats"].as_array_mut().unwrap();
        let row = rows.pop().unwrap();
        for (id, name, made) in [("old_b", "beta", None), ("old_a", "Alpha", None), ("b", "At once", Some(5.)), ("a", "Zebra", Some(5.)), ("new", "Yesterday", Some(1.))] {
            let mut row = row.clone();
            row["groupChat"]["id"] = format!("group_chat_{id}").into();
            row["name"] = name.into();
            // (What was said last moves nothing: here it's the other way round.)
            row["activityAt"] = json!((NOW - 100. * day + made.unwrap_or_default() * day) as u64);
            if let Some(made) = made {
                row["createdAt"] = json!((NOW - made * day) as u64);
            }
            rows.push(row);
        }
    }
    let (workspace, cx) = open(cx, host, Appearance::Light);
    let keys = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Bots).unwrap().read(cx).listed_keys(cx));
    let names: Vec<_> = keys.iter().filter(|key| key.starts_with("group")).map(|key| ["new", "chat_a", "chat_b", "old_a", "old_b"].into_iter().find(|id| key.contains(id)).unwrap_or(key)).collect();
    assert_eq!(names, ["new", "chat_a", "chat_b", "old_a", "old_b"]);
    assert!(keys[..keys.len() - 5].iter().all(|key| !key.starts_with("group")), "after the bots");
}

#[gpui::test]
fn a_group_chat_is_offered_only_where_one_can_be_kept(cx: &mut TestAppContext) {
    for offers in [true, false] {
        let host = Host::new();
        {
            let mut state = host.state.lock().unwrap();
            state.directory["list"]["groupChats"] = json!([]);
            state.offers = offers;
        }
        if !offers {
            host.base.set_lacks(&["group_chats"]);
        }
        let (_, cx) = open(cx, host, Appearance::Light);
        click(cx, "new-menu");
        assert_eq!(cx.debug_bounds("menu-item-New Group Chat").is_some(), offers);
    }
}

#[gpui::test]
fn stale_snapshot_keeps_the_last_messages_and_draft_without_claiming_a_live_floor(cx: &mut TestAppContext) {
    let host = Host::new();
    let (workspace, cx) = open(cx, host.clone(), Appearance::Dark);
    click(cx, "group-group_chat_search");
    cx.simulate_input("Which titles?");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(cx.debug_bounds("group-chat-message-2").is_some());
    cx.simulate_input("What about tags?");
    click(cx, "new-menu");
    click(cx, "menu-item-New Group Chat");
    {
        let mut state = host.state.lock().unwrap();
        let detail = &mut state.detail;
        detail.as_object_mut().unwrap().remove("page");
        detail["summary"]["freshness"] = "stale".into();
        detail["actions"]["send"] = false.into();
        detail["actions"]["stop"] = false.into();
    }
    click(cx, "group-group_chat_search");
    assert!(cx.debug_bounds("group-chat-stale").unwrap().origin.y >= cx.debug_bounds("group-chat-message-2").unwrap().bottom());
    assert!(cx.debug_bounds("group-chat-message-2").is_some());
    assert!(cx.debug_bounds("working-row").is_none());
    cx.simulate_keystrokes("enter");
    click(cx, "composer-stop");
    assert_eq!(host.writes("kuvo/group_chats/group_chat_search/send").len(), 1);
    assert!(host.writes("kuvo/group_chats/group_chat_search/stop").is_empty());
    click(cx, "new-menu");
    click(cx, "menu-item-New Group Chat");
    {
        let mut state = host.state.lock().unwrap();
        state.detail = fixture();
        state.detail["summary"]["freshness"] = "stale".into();
        state.detail["summary"]["leader"] = "bot_mira".into();
    }
    click(cx, "group-group_chat_search");
    assert!(cx.debug_bounds("group-chat-message-3").is_some());
    assert!(cx.debug_bounds("composer-card").is_some());
    assert_eq!(workspace.read_with(cx, |w, cx| w.title(cx).0.unwrap().to_string()), "Offline search");
}

#[gpui::test]
fn an_older_candidate_is_visible_but_cannot_lead(cx: &mut TestAppContext) {
    let host = Host::new();
    {
        let mut state = host.state.lock().unwrap();
        let candidates = &mut state.directory["candidates"];
        let old = json!({"key":"keyB","name":"Atlas","freshness":"unsupported"});
        candidates["computers"] = json!([old]);
        candidates["candidates"][0]["person"]["computer"] = old;
        candidates["candidates"][0]["canLead"] = false.into();
    }
    let (_workspace, cx) = open(cx, host.clone(), Appearance::Light);
    click(cx, "new-menu");
    click(cx, "menu-item-New Group Chat");
    assert!(cx.debug_bounds("computer-0").is_some());
    click(cx, "group-chat-leader-0");
    click(cx, "group-chat-create");
    assert!(host.writes("kuvo/group_chats").is_empty());
}

#[gpui::test]
fn a_session_speaks_with_its_provider_badge(cx: &mut TestAppContext) {
    let host = StandIn::at(Replies::Never, NOW);
    host.live_group_chat();
    let (_workspace, cx) = open(cx, host, Appearance::Dark);
    click(cx, "group-group_chat_search");
    let message = cx.debug_bounds("group-chat-message-2").unwrap();
    let badge = cx.debug_bounds("group-session-ses_neon-codex").expect("session author");
    assert!(message.contains(&badge.center()));
    let status = cx.debug_bounds("working-row").unwrap();
    assert_eq!(status.left(), message.left());
    assert!(cx.debug_bounds("working-word").is_some(), "its own line: what it does");
    assert!(status.top() >= cx.debug_bounds("group-chat-message-3").unwrap().bottom());
}

/// Everything down a chat stands on two lines, whatever kind of row it is and however wide the
/// window: what starts a row (a face, a logo, a mark) on one, its words on the other.
#[gpui::test]
fn every_rows_face_and_words_line_up(cx: &mut TestAppContext) {
    let kinds = [
        ("added", neon(), "Neon joined the group chat."), ("speech", neon(), "Titles only."), ("question", mira(), "Which titles?"),
        ("pass", mira(), "Mira passed."), ("request", mira(), "Mira asks for a review."), ("notice", Value::Null, "Argon couldn’t join."),
        ("result", mira(), "**No database.**\n\n**What happens now:** Neon measures it."), ("user", Value::Null, "Go on."),
    ];
    let host = Host::new();
    host.state.lock().unwrap().detail["waiting"] = json!({"id":"turn_2","kind":"turn","member":{"session":"ses_neon"},"leads":false,"since":124,"sinceWords":"12:58",
        "why":"noReply","whyWords":"no reply yet","goOn":true,"leaders":[]});
    let (_chat, cx) = talk(cx, &host, &kinds);
    lines_up(cx, &["message-1", "message-2", "message-3", "message-4", "message-5", "message-6", "message-7"]);
}

/// Checks that `rows` and the chat's last line start, and have their words, where one another do,
/// in a wide window and a narrow one.
fn lines_up(cx: &mut VisualTestContext, rows: &[&str]) {
    for width in [1180., 760.] {
        cx.simulate_resize(size(px(width), px(1300.)));
        cx.run_until_parked();
        let mut at = |id: String| cx.debug_bounds(Box::leak(id.clone().into_boxed_str())).unwrap_or_else(|| panic!("{id} at {width}"));
        let face = at("working-agent".into());
        for row in rows {
            let (starts, words) = (at(format!("starts-group-chat-{row}")), at(format!("words-group-chat-{row}")));
            assert_eq!((starts.left(), starts.size.width), (face.left(), face.size.width), "{row} at {width}");
            assert_eq!(words.left(), face.right() + px(8.), "{row}'s words at {width}");
        }
        assert_eq!(at("working-word".into()).left(), face.right() + px(8.), "the last line's words at {width}");
    }
}

/// A chat's row shows its leader large and the others small behind its edge, whoever they are,
/// all in the room a bot's face has: up to four, then three and how many more. The title bar shows
/// the same ones in a row.
#[gpui::test]
fn a_row_and_the_title_bar_show_who_is_in_a_chat(cx: &mut TestAppContext) {
    let host = StandIn::at(Replies::Never, NOW);
    let members = |count: usize| -> Vec<Value> { (1..count).map(|n| if n == 2 { json!({ "bot": "bot_docs" }) } else { json!({ "session": format!("ses_{n}") }) }).collect() };
    let names: Vec<String> = (1..=8).map(|count| format!("of{count}")).collect();
    let rows: Vec<(&str, &str, Value)> = names.iter().zip(1..).map(|(id, count)| {
        (id.as_str(), id.as_str(), json!({ "leader": "bot_mira", "otherMembers": members(count), "sessionProviders": { "ses_1": "codex", "ses_3": "crusoe" } }))
    }).collect();
    host.list_group_chats(&rows);
    host.group_chat_has(&[("bot_docs", "Docs"), ("bot_inbox", "Inbox")], &[("Neon", Some("codex")), ("Argon", None), ("Xenon", Some("grok-cli"))]);
    let (_workspace, cx) = open(cx, host, Appearance::Light);
    cx.simulate_resize(size(px(1180.), px(1500.)));
    cx.run_until_parked();
    let mut at = |id: String| cx.debug_bounds(Box::leak(id.into_boxed_str()));
    let bot = at("bot-bot_docs-avatar".into()).unwrap();
    for count in 1..=8 {
        let room = at(format!("group-of{count}-faces")).unwrap();
        assert_eq!((room.left(), room.size), (bot.left(), bot.size), "{count}: as a bot's face");
        let mut shown: Vec<_> = ["bot_mira", "ses_1", "bot_docs", "ses_3", "ses_4"].iter().filter_map(|id| at(format!("group-of{count}-face-{id}"))).collect();
        assert_eq!(shown.len(), if count > 4 { 3 } else { count }, "of {count}");
        assert_eq!(at(format!("group-of{count}-more-{}", count.saturating_sub(3))).is_some(), count > 4, "of {count}");
        shown.extend(at(format!("group-of{count}-more-{}", count.saturating_sub(3))));
        assert!(shown.iter().all(|face| face.left() >= room.left() && face.top() >= room.top() && face.right() <= room.right() && face.bottom() <= room.bottom() + px(0.5)), "{count}: {shown:?}");
        let sizes: Vec<f32> = shown.iter().map(|face| face.size.width.as_f32()).collect();
        let picked: &[f32] = match count { 1 => &[28.], 2 => &[30., 19.], 3 => &[29., 17., 17.], 4 => &[28., 16., 16., 16.], _ => &[28., 16., 16., 14.] };
        assert_eq!(sizes, picked, "of {count}");
        assert!(shown[1..].iter().all(|face| face.intersects(&shown[0])), "{count}: tucked in behind the leader: {shown:?}");
    }
    assert!(at("group-stack-ses_1-codex".into()).is_some(), "its agent's logo");
    assert!(at("group-stack-ses_3-bubble".into()).is_some(), "a name written out can't be read so small");
    assert!(at("group-stack-ses_4-bubble".into()).is_none(), "it's counted");

    click(cx, "group-group_chat_search");
    let mut at = |id: &str| cx.debug_bounds(Box::leak(format!("group-members-{id}").into_boxed_str()));
    let row = [at("face-bot_mira").unwrap(), at("face-bot_docs").unwrap(), at("face-bot_inbox").unwrap(), at("more-3").expect("the sessions are counted")];
    assert!(row.windows(2).all(|pair| pair[1].left() < pair[0].right() && pair[1].left() >= pair[0].right() - px(4.5)), "each lies over the edge of the next: {row:?}");
    assert!(row[1..].iter().all(|face| face.size.width < row[0].size.width), "{row:?}");
    assert_eq!(at("faces").unwrap().right(), row[3].right());
}

/// The large place is the leader's: another who leads from now on gets it, a session too, and a
/// member without a logo has a speech bubble in its own.
#[gpui::test]
fn the_large_place_goes_to_whoever_leads(cx: &mut TestAppContext) {
    let host = StandIn::at(Replies::Never, NOW);
    let led = |leader: &str, others: [Value; 2]| json!({ "leader": leader, "otherMembers": others, "sessionProviders": { "ses_neon": "codex" } });
    let (mira, docs, argon) = (json!({ "bot": "bot_mira" }), json!({ "bot": "bot_docs" }), json!({ "session": "ses_argon" }));
    host.list_group_chats(&[("beta", "Beta", led("bot_mira", [docs.clone(), argon.clone()]))]);
    let (workspace, cx) = open(cx, host.clone(), Appearance::Light);
    let size_of = |cx: &mut VisualTestContext, id: &str| cx.debug_bounds(Box::leak(format!("group-beta-face-{id}").into_boxed_str())).unwrap_or_else(|| panic!("{id}")).size.width;
    let (large, small) = (size_of(cx, "bot_mira"), size_of(cx, "bot_docs"));
    assert!(large > small && size_of(cx, "ses_argon") == small);
    assert!(cx.debug_bounds("group-stack-ses_argon-bubble").is_some());

    for (leader, others) in [("bot_docs", [mira.clone(), argon.clone()]), ("ses_neon", [mira, docs])] {
        host.list_group_chats(&[("beta", "Beta", led(leader, others))]);
        workspace.update_in(cx, |workspace, _, cx| workspace.read_bots_at_once(cx));
        cx.run_until_parked();
        assert_eq!((size_of(cx, leader), size_of(cx, "bot_mira")), (large, small), "{leader} leads");
    }
    assert!(cx.debug_bounds("group-stack-ses_neon-codex").is_some());
}

#[gpui::test]
fn watching_a_pass_and_a_wait_never_sends_a_turn(cx: &mut TestAppContext) {
    let host = Host::new();
    {
        let mut state = host.state.lock().unwrap();
        let d = &mut state.detail;
        d["summary"]["state"] = "waitingForEvidence".into();
        d["summary"]["otherMembers"] = json!([{"session":"ses_neon"}]);
        d["summary"]["sessionProviders"] = json!({"ses_neon":"codex"});
        d["status"] = "Waiting for the offline test".into();
        d["wait"] =
            json!({"reason":"The offline test is running.","neededBy":1800000000000u64,"computer":{"key":"keyB","name":"Atlas","freshness":"fresh"}});
        d["purpose"] = "What should people be able to find without Wi-Fi?".into();
        d["members"].as_array_mut().unwrap().push(fixture()["members"][1].clone());
        d["members"][1]["person"]["provider"] = "codex".into();
        d["page"] = json!({"after":0,"through":2,"more":false,"messages":[
            {"sequence":1,"at":123,"timeWords":"Now","kind":"request","author":{"session":"ses_neon"},"text":"Neon wants to add something."},
            {"sequence":2,"at":124,"timeWords":"Now","kind":"pass","author":{"session":"ses_neon"},"text":"Neon passed."}
        ]});
        state.directory["list"]["groupChats"][0] = d["summary"].clone();
    }
    let (_workspace, cx) = open(cx, host.clone(), Appearance::Light);
    assert!(cx.debug_bounds("group-group_chat_search-face-bot_mira").is_some());
    assert!(cx.debug_bounds("group-group_chat_search-face-ses_neon").is_some(), "its row shows its session too");
    click(cx, "group-group_chat_search");
    assert!(cx.debug_bounds("group-chat-status").unwrap().origin.y >= cx.debug_bounds("group-chat-message-2").unwrap().bottom());
    assert!(cx.debug_bounds("working-row").is_some());
    let roster = cx.debug_bounds("group-chat-roster").unwrap();
    assert!(roster.origin.y <= cx.debug_bounds("window-title").unwrap().bottom());
    click(cx, "group-chat-roster");
    assert!(cx.debug_bounds("group-chat-choice-1").is_some());
    assert!(cx.debug_bounds("group-session-ses_neon-codex").is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("group-chat-choice-1").is_none());
    for id in [
        "group-chat-message-1",
        "group-chat-message-2",
        "group-chat-wait",
        "composer-stop",
        "composer-card",
    ] {
        assert!(cx.debug_bounds(id).is_some(), "missing {id}");
    }
    assert!(host.writes("kuvo/group_chats/group_chat_search/send").is_empty());
}

#[gpui::test]
fn the_message_box_stands_on_the_pages_ground_corners_and_all(cx: &mut TestAppContext) {
    for appearance in [Appearance::Dark, Appearance::Light] {
        let (_, cx) = open(cx, Host::new(), appearance);
        click(cx, "group-group_chat_search");
        let (stack, card) = (cx.debug_bounds("composer-stack").expect("the stack"), cx.debug_bounds("composer-card").expect("the message box"));
        assert_eq!(stack.union(&card), stack);
        cx.update(|window, cx| {
            let (surface, stack) = (cx.theme().colors.surface, stack.scale(window.scale_factor()));
            assert!(window.painted_quads().iter().any(|quad| quad.background.as_solid() == Some(surface) && quad.bounds == stack && quad.corner_radii == Default::default()));
        });
    }
}

#[gpui::test]
fn stopping_from_the_composer_keeps_a_draft(cx: &mut TestAppContext) {
    let host = Host::new();
    let (_, cx) = open(cx, host.clone(), Appearance::Dark);
    click(cx, "group-group_chat_search");
    cx.simulate_input("What works offline?");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.simulate_input("Keep this for later");
    cx.run_until_parked();
    click(cx, "composer-stop");
    assert_eq!(host.writes("kuvo/group_chats/group_chat_search/stop").len(), 1);
    assert_eq!(host.writes("kuvo/group_chats/group_chat_search/send").len(), 1);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(host.writes("kuvo/group_chats/group_chat_search/send")[1]["text"], "Keep this for later");
}

/// As in its leader's own conversation (#6862): the queue asked is that conversation's.
#[gpui::test]
fn an_item_a_group_chat_names_opens_from_its_chip(cx: &mut TestAppContext) {
    let host = Host::new();
    let text = "Please check #234 and #866666.";
    host.base.work_item_fixture("wqi_234", json!({ "owner": "ses_mira" }), None);
    host.base.work_queue_mention_fixture(text, json!([
        { "start": 13, "end": 17, "number": 234 },
        { "start": 22, "end": 29, "number": 866666 },
    ]));
    {
        let mut state = host.state.lock().unwrap();
        let d = &mut state.detail;
        d["summary"]["state"] = "discussing".into();
        d["members"][0]["person"]["conversation"] = "ses_mira".into();
        d["page"] = json!({"after":0,"through":1,"more":false,"messages":[
            {"sequence":1,"at":123,"timeWords":"Now","kind":"user","text":text}
        ]});
    }
    let base = host.base.clone();
    let (workspace, cx) = open(cx, host, Appearance::Light);
    click(cx, "group-group_chat_search");
    assert!(base.seen().iter().any(|seen| seen.path.starts_with("kuvo/work-queue?owner=ses_mira&")));
    assert!(cx.debug_bounds("item-chip-866666").is_none());
    click(cx, "item-chip-234");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Queue);
    assert!(cx.debug_bounds("item-page").is_some());
}

#[gpui::test]
fn a_chat_that_goes_on_keeps_each_result_where_it_was_written(cx: &mut TestAppContext) {
    let host = Host::new();
    {
        let mut state = host.state.lock().unwrap();
        let mut d = fixture();
        d["summary"]["leader"] = "bot_mira".into();
        d["members"][0]["person"] = state.detail["members"][0]["person"].clone();
        let mut newer = d["result"].clone();
        newer["id"] = "result_search_2".into();
        d["results"].as_array_mut().unwrap().push(newer.clone());
        d["result"] = newer;
        let row = |n: u64, kind: &str, id: Option<&str>| {
            let mut row = json!({"sequence":n,"at":n,"timeWords":"Now","kind":kind,"text":"Tags too?"});
            if let Some(id) = id {
                row["resultId"] = id.into();
            }
            row
        };
        d["page"] = json!({"after":0,"through":4,"more":false,"messages":[
            row(1, "result", Some("result_search")), row(2, "user", None), row(3, "result", Some("result_search_2")), row(4, "user", None)
        ]});
        d["summary"]["state"] = "planning".into();
        d["status"] = "Mira is planning…".into();
        state.detail = d;
    }
    let (_, cx) = open(cx, host, Appearance::Light);
    cx.simulate_resize(size(px(1280.), px(1800.)));
    click(cx, "group-group_chat_search");
    let rows = ["group-chat-message-1", "group-chat-message-2", "group-chat-message-3", "group-chat-message-4", "working-row"]
        .map(|id| cx.debug_bounds(id).unwrap_or_else(|| panic!("missing {id}")).top());
    assert!(rows.is_sorted(), "{rows:?}");
    assert!(cx.debug_bounds("composer-card").is_some());
}

fn attach(cx: &mut TestAppContext, host: &Host, path: &std::path::Path) -> (Entity<super::Chat>, Entity<crate::composer::Composer>) {
    let (workspace, cx) = open(cx, host.clone(), Appearance::Light);
    click(cx, "group-group_chat_search");
    let chat = workspace.read_with(cx, |w, cx| {
        let area = w.area_view(Area::Bots).unwrap().read(cx);
        area.group_chats().unwrap().read(cx).active.clone().unwrap()
    });
    let composer = chat.read_with(cx, |chat, _| chat.composer.clone());
    composer.update(cx, |c, cx| {
        assert!(c.chip_label().is_none());
        c.attach_named([path.to_owned()], cx);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    (chat, composer)
}

#[gpui::test]
fn an_attached_file_goes_with_the_message_and_shows_as_the_box_keeps_it(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("Booking.pdf");
    std::fs::write(&path, b"%PDF").unwrap();
    let host = Host::new();
    host.state.lock().unwrap().takes_files = true;
    let (chat, composer) = attach(cx, &host, &path);
    let sent = &host.writes("kuvo/group_chats/group_chat_search/send")[0];
    assert_eq!(sent["files"], json!([{"uri":format!("file://{}", path.display()),"name":"Booking.pdf"}]));
    assert!(!sent["text"].as_str().unwrap().contains("is on"));
    assert!(composer.read_with(cx, |c, _| c.attached().is_empty()));
    let drawn = chat.read_with(cx, |chat, _| chat.rows.iter().find_map(|row| match &row.drawn {
        Some(kuvo_box::messages::Message::User(message)) => message.attachments.clone(),
        _ => None,
    }));
    let tile = &drawn.unwrap()[0];
    assert_eq!((tile.name.as_str(), tile.kind, tile.size), ("Booking.pdf", kuvo_box::attachments::TileKind::Pdf, Some(4)));
    assert_eq!(tile.path.as_deref(), Some("/kept/Booking.pdf"));
}

/// All of an answer too long for a message is under its beginning.
#[gpui::test]
fn an_answers_file_is_under_its_words(cx: &mut TestAppContext) {
    let host = Host::new();
    {
        let mut state = host.state.lock().unwrap();
        state.detail["summary"]["state"] = "discussing".into();
        state.detail["page"] = json!({"after":0,"through":1,"more":false,"messages":[
            {"sequence":1,"at":123,"timeWords":"Now","kind":"speech","author":{"bot":"bot_mira"},"text":"This is only the beginning.","files":[
                {"id":"a1","name":"Whole answer.md","size":4,"kind":"text","kindLabel":"Text","computer":"Studio","path":"/kept/Whole answer.md","uri":"file:///kept/Whole%20answer.md"}]}
        ]});
    }
    let (_, cx) = open(cx, host, Appearance::Light);
    click(cx, "group-group_chat_search");
    let (words, file) = (cx.debug_bounds("words-group-chat-message-1").unwrap(), cx.debug_bounds("sent-file-/kept/Whole answer.md").unwrap());
    assert!(file.top() >= words.bottom() && file.left() == words.left(), "{file:?} under {words:?}");
}

#[gpui::test]
fn a_file_that_cant_be_read_stays_with_the_message(cx: &mut TestAppContext) {
    let host = Host::new();
    host.state.lock().unwrap().takes_files = true;
    let (chat, composer) = attach(cx, &host, std::path::Path::new("/local/Booking.pdf"));
    assert!(host.writes("kuvo/group_chats/group_chat_search/send").is_empty());
    assert_eq!(chat.read_with(cx, |chat, _| chat.error.clone()).as_deref(), Some("“Booking.pdf” couldn’t be read."));
    assert_eq!(composer.read_with(cx, |c, _| c.attached().len()), 1);
}

#[gpui::test]
fn an_older_box_gets_the_file_name_and_location_without_a_local_path(cx: &mut TestAppContext) {
    let host = Host::new();
    let (_, composer) = attach(cx, &host, std::path::Path::new("/local/Booking.pdf"));
    let sent = host.writes("kuvo/group_chats/group_chat_search/send");
    let text = sent[0]["text"].as_str().unwrap();
    assert!(text.contains("Booking.pdf is on Studio"), "{text}");
    assert!(!text.contains("/local/"));
    assert!(sent[0].get("files").is_none());
    assert!(composer.read_with(cx, |c, _| c.attached().is_empty()));
}

/// A group chat under way, holding what Neon and Mira wrote, open.
fn talk<'a>(cx: &'a mut TestAppContext, host: &Host, words: &[(&str, Value, &str)]) -> (Entity<super::Chat>, &'a mut VisualTestContext) {
    {
        let mut state = host.state.lock().unwrap();
        let d = &mut state.detail;
        d["summary"]["state"] = "discussing".into();
        d["members"].as_array_mut().unwrap().push(fixture()["members"][1].clone());
        d["page"] = page(words);
    }
    let (workspace, cx) = open(cx, host.clone(), Appearance::Light);
    click(cx, "group-group_chat_search");
    let chat = workspace.read_with(cx, |w, cx| {
        let area = w.area_view(Area::Bots).unwrap().read(cx);
        area.group_chats().unwrap().read(cx).active.clone().unwrap()
    });
    (chat, cx)
}
fn page(words: &[(&str, Value, &str)]) -> Value {
    let messages: Vec<Value> = words
        .iter()
        .enumerate()
        .map(|(i, (kind, author, text))| {
            let mut message = json!({"sequence":i + 1,"at":123,"timeWords":"Now","kind":kind,"text":text});
            if !author.is_null() {
                message["author"] = author.clone();
            }
            message
        })
        .collect();
    json!({"after":0,"through":messages.len(),"more":false,"messages":messages})
}
fn neon() -> Value {
    json!({"session":"ses_neon"})
}
fn mira() -> Value {
    json!({"bot":"bot_mira"})
}
/// Those with nothing to do look towards whoever writes, and a second longer than that; one that joins
/// peeks in, and one whose result it is smiles. What was there as the chat was opened isn't acted.
#[gpui::test]
fn the_faces_of_a_group_chat_follow_who_writes(cx: &mut TestAppContext) {
    use kuvo_ui::bot::{Attention, Moment};
    let host = Host::new();
    host.state.lock().unwrap().detail["members"][0]["person"]["look"] = json!({ "color": "violet", "shape": "round", "face": "a" });
    let mut said = vec![("speech", mira(), "Titles first.")];
    let (chat, cx) = talk(cx, &host, &said);
    let does = |cx: &mut VisualTestContext| chat.read_with(cx, |chat, cx| chat.face_does("bot_mira", cx));
    let pass = |ms: u64, cx: &mut VisualTestContext| {
        for _ in 0..ms / 50 {
            cx.executor().advance_clock(std::time::Duration::from_millis(50));
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
        }
    };
    let read = |cx: &mut VisualTestContext| {
        chat.read_with(cx, |chat, _| chat.data.clone()).update(cx, |data, cx| data.read(cx));
        cx.run_until_parked();
    };
    let nothing = (None, None);
    assert_eq!(does(cx), nothing);
    let aside = (None, Some(Attention::Aside));
    host.state.lock().unwrap().detail["speaker"] = neon();
    host.state.lock().unwrap().detail["line"] = json!({ "phase": "writing", "mark": "make", "title": "Writing", "order": 1, "line": { "step": "t", "verb": "Writing", "running": true, "look": "work" } });
    read(cx);
    assert_eq!(does(cx), aside, "while another writes");
    host.state.lock().unwrap().detail.as_object_mut().unwrap().remove("line");
    said.push(("speech", neon(), "Titles only."));
    host.state.lock().unwrap().detail["page"] = page(&said);
    read(cx);
    pass(800, cx);
    assert_eq!(does(cx), aside, "a second longer");
    pass(400, cx);
    assert_eq!(does(cx), nothing);

    said.push(("result", mira(), "Both agree."));
    host.state.lock().unwrap().detail["page"] = page(&said);
    read(cx);
    pass(100, cx);
    assert_eq!(does(cx).0, Some(Moment::Done), "its own result: it smiles, once it's there");
    pass(3_000, cx);
    assert_eq!(does(cx), nothing);
    said.push(("added", mira(), "Mira joined the group chat."));
    host.state.lock().unwrap().detail["page"] = page(&said);
    read(cx);
    pass(100, cx);
    assert_eq!(does(cx).0, Some(Moment::Arrives));
}
/// From `from`'s start to `to`'s end, each a message and the path of the text in it.
fn select(chat: &Entity<super::Chat>, cx: &mut VisualTestContext, from: (&str, &[u32]), to: (&str, &[u32], usize)) {
    chat.update_in(cx, |chat, window, cx| {
        let spot = |row: &str, path: &[u32], at| Spot::new(UnitId::new(row.to_owned(), path), at);
        chat.selection.select(spot(from.0, from.1, 0), spot(to.0, to.1, to.2));
        window.focus(&chat.transcript, cx);
        cx.notify();
    });
    cx.run_until_parked();
}
fn copied(cx: &mut VisualTestContext) -> String {
    cx.dispatch_action(selection::Copy);
    cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default()
}
fn select_everything(chat: &Entity<super::Chat>, cx: &mut VisualTestContext) {
    // (In no row, it's every row.)
    chat.update_in(cx, |chat, window, cx| {
        chat.selection.clear();
        window.focus(&chat.transcript, cx);
    });
    cx.run_until_parked();
    cx.dispatch_action(selection::SelectAll);
}

#[gpui::test]
fn every_frame_resizing_a_members_long_reply_keeps_the_same_words(cx: &mut TestAppContext) {
    let host = Host::new();
    let reply = "The photographs in the report show where the labels were cut off and how to check them again. ".repeat(65);
    let (chat, cx) = talk(cx, &host, &[("question", mira(), "What was missing?"), ("speech", neon(), &reply)]);
    let (list, text) = chat.read_with(cx, |chat, _| (chat.list.clone(), chat.selection.clone()));
    list.list_state().scroll_to(gpui::ListOffset { item_ix: 1, offset_in_item: px(500.) });
    chat.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let at = list.list_state().viewport_bounds().origin;
    let spot = text.spot_at(at).unwrap();
    assert_eq!(spot.unit.row.as_ref(), "group-chat-message-2");
    assert!(spot.offset > 500);
    let y = || text.point_for(&spot.unit, spot.offset + 1).unwrap().y;
    let before = y();
    for i in (1..=20).chain((0..20).rev()) {
        cx.simulate_resize(size(px(1180. - 20. * i as f32), px(920.)));
        cx.run_until_parked();
        assert!((y() - before).abs() <= px(1.), "step {i}: {before:?} to {:?}", y());
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        assert!((y() - before).abs() <= px(1.));
    }
}

#[gpui::test]
fn members_words_are_formatted_and_copied_as_markdown_across_messages(cx: &mut TestAppContext) {
    let host = Host::new();
    let reply = "Titles are **ready**, see [the guide](https://example.org):\n\n- run `reset`\n- then sync\n\n```rust\nreset();\n```";
    let (chat, cx) = talk(cx, &host, &[("speech", neon(), reply), ("question", mira(), "What about *tags*?"), ("pass", neon(), "Neon passed **.")]);
    assert!(cx.debug_bounds("group-chat-message-1:0-code").is_some(), "the fence is a code block");
    // One message's words, without their symbols: its first paragraph, its list.
    select(&chat, cx, ("group-chat-message-1", &[0, 0]), ("group-chat-message-1", &[0, 1, 1, 0], 9));
    assert_eq!(copied(cx), "Titles are ready, see the guide:\n\n- run reset\n- then sync");
    // Across messages it's the Markdown they wrote; a line about the chat stays as it is.
    select_everything(&chat, cx);
    assert_eq!(copied(cx), format!("{reply}\n\nWhat about *tags*?\n\nNeon passed **."));
}

#[gpui::test]
fn a_group_message_has_its_time_after_its_actions(cx: &mut TestAppContext) {
    let host = Host::new();
    let (chat, cx) = talk(cx, &host, &[("speech", neon(), "Titles are **ready**."), ("question", mira(), "What about tags?")]);
    let words = cx.debug_bounds("words-group-chat-message-1").unwrap();
    cx.simulate_mouse_move(words.center(), None, Modifiers::default());
    cx.run_until_parked();
    let time = cx.debug_bounds("message-time-group-chat-message-1").unwrap();
    let quote = cx.debug_bounds("message-quote-group-chat-message-1").unwrap();
    assert!(quote.top() > words.bottom() && time.left() >= quote.right());
    let copy = cx.debug_bounds("message-copy-group-chat-message-1").unwrap();
    cx.simulate_click(copy.center(), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("Titles are **ready**."));
    assert_eq!(cx.debug_bounds("words-group-chat-message-1"), Some(words));
    cx.simulate_click(quote.center(), Modifiers::default());
    cx.run_until_parked();
    let text = chat.read_with(cx, |chat, cx| chat.composer.read(cx).quotes().first().map(|q| q.text.clone()));
    assert_eq!(text.as_deref(), Some("Titles are ready."));
}

#[gpui::test]
fn a_quote_sends_the_words_it_shows_ahead_of_the_message(cx: &mut TestAppContext) {
    let host = Host::new();
    let (chat, cx) = talk(cx, &host, &[("speech", neon(), "Titles are **ready**."), ("question", mira(), "What about *tags*?")]);
    select(&chat, cx, ("group-chat-message-1", &[0, 0]), ("group-chat-message-2", &[0, 0], 16));
    chat.update_in(cx, |chat, window, cx| chat.quote_selection(window, cx));
    cx.run_until_parked();
    cx.simulate_input("Tags too.");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.simulate_input("Go on");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let sent = host.writes("kuvo/group_chats/group_chat_search/send");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["text"], "> Titles are ready.\n>\n> What about tags?\n\nTags too.\n\n---\n\nGo on");
    assert!(chat.read_with(cx, |chat, cx| chat.composer.read(cx).quotes().is_empty()), "it went with the message");
}

#[gpui::test]
fn long_code_and_wide_tables_keep_to_the_column_and_a_new_message_leaves_the_rest_as_they_were(cx: &mut TestAppContext) {
    let host = Host::new();
    let cells = |word: &str| format!("|{}", format!(" {word} |").repeat(14));
    let wide = format!("```sh\n{}\n```\n\n{}\n{}\n{}", "x".repeat(600), cells("column"), cells("---"), cells("value"));
    let words = [("speech", neon(), "Short."), ("speech", neon(), wide.as_str())];
    let (chat, cx) = talk(cx, &host, &words);
    let short = cx.debug_bounds("group-chat-message-1").unwrap();
    let long = cx.debug_bounds("group-chat-message-2").unwrap();
    assert_eq!((long.left(), long.right()), (short.left(), short.right()));
    let code = cx.debug_bounds("group-chat-message-2:0-code").unwrap();
    assert!(code.left() >= long.left() && code.right() <= long.right(), "{code:?} in {long:?}");
    let more = [words[0].clone(), words[1].clone(), ("question", mira(), "**Done?**")];
    host.state.lock().unwrap().detail["page"] = page(&more);
    let data = chat.read_with(cx, |chat, _| chat.data.clone());
    data.update(cx, |data, cx| data.read(cx));
    cx.run_until_parked();
    // The list follows the latest: those before it move up together, as they were.
    assert!(cx.debug_bounds("group-chat-message-3").is_some());
    let (first, second) = (cx.debug_bounds("group-chat-message-1").unwrap(), cx.debug_bounds("group-chat-message-2").unwrap());
    assert_eq!((first.size, second.size), (short.size, long.size));
    assert_eq!(second.top() - first.top(), long.top() - short.top());
}

#[gpui::test]
fn a_picture_the_chat_cant_read_shows_as_its_words(cx: &mut TestAppContext) {
    let host = Host::new();
    let (_, cx) = talk(cx, &host, &[("speech", neon(), "Here:\n\n![The new form](/tmp/form.png)")]);
    assert!(cx.debug_bounds("group-chat-message-1").is_some());
    assert!(cx.debug_bounds("picture-group-chat-message-1:0~0").is_none(), "never as on its way");
}

/// A result is its leader's message like any other: formatted, selected and copied as they are.
#[gpui::test]
fn a_result_reads_as_its_leaders_message(cx: &mut TestAppContext) {
    let host = Host::new();
    {
        let mut state = host.state.lock().unwrap();
        state.detail = rested(&state);
        state.detail["asks"] = json!([]);
        state.detail["page"]["messages"][2]["author"] = json!({"bot":"bot_mira"});
    }
    let (workspace, cx) = open(cx, host, Appearance::Dark);
    click(cx, "group-group_chat_search");
    let chat = workspace.read_with(cx, |w, cx| {
        let area = w.area_view(Area::Bots).unwrap().read(cx);
        area.group_chats().unwrap().read(cx).active.clone().unwrap()
    });
    let left = |cx: &mut VisualTestContext, id| cx.debug_bounds(id).unwrap().left();
    assert_eq!(left(cx, "words-group-chat-message-3"), left(cx, "words-group-chat-message-1"));
    select_everything(&chat, cx);
    assert_eq!(copied(cx), "Which parts need a network?\n\nOnly file contents.\n\nStart with titles and tags.\n\n**What happens now:** Neon builds local search.\n\n**Your call:** How long is it kept?");
}

/// A chat's computer as its feed is: each follower gets pages from where it began to follow, the
/// first hundred messages at most.
#[derive(Clone)]
struct Feeding(Arc<Mutex<Fed>>, Host);
struct Fed {
    detail: Value,
    /// It gives the last page (`group_chats.newest`), or is from before that.
    newest: bool,
    /// Why it can't give the chat now.
    away: Option<&'static str>,
    messages: u64,
    followers: BTreeMap<u64, (u64, mpsc::Sender<String>)>,
    opened: u64,
    /// How often it was asked for while it couldn't be given.
    refused: u32,
}
impl Fed {
    /// What `asked` is answered with, and after which message that begins.
    fn answers(&self, asked: &Request) -> (u64, String) {
        let given = |name: &str| url::form_urlencoded::parse(asked.path.split_once('?').unwrap().1.as_bytes()).find(|(key, _)| key == name).map(|(_, value)| value.parse::<u64>().unwrap());
        let after = given("after").unwrap_or(0);
        if let Some(before) = given("before") {
            let start = before.saturating_sub(51);
            return (start, self.pages(start, before - 1, false));
        }
        assert!(self.newest || given("newest").is_none(), "a computer from before refuses what it doesn't know");
        let start = if given("newest").is_some() { after.max(self.messages.saturating_sub(50)) } else { after };
        (start, self.page(start))
    }
    fn page(&self, after: u64) -> String {
        let through = self.messages.min(after + 100);
        self.pages(after, through, through < self.messages)
    }
    fn pages(&self, after: u64, through: u64, more: bool) -> String {
        let rows: Vec<Value> = (after + 1..=through)
            .map(|n| json!({"sequence":n,"at":n,"timeWords":"Now","kind":"speech","author":neon(),"text":format!("Message {n}")}))
            .collect();
        let mut detail = self.detail.clone();
        detail["sequence"] = self.messages.into();
        detail["summary"]["revision"] = self.messages.into();
        detail["page"] = json!({"after":after,"through":through,"more":more,"messages":rows});
        detail.to_string()
    }
}
impl Feeding {
    fn writes_one(&self) {
        let mut fed = self.0.lock().unwrap();
        fed.messages += 1;
        for (after, follower) in fed.followers.values() {
            let _ = follower.send(fed.page(*after));
        }
    }
}
impl Transport for Feeding {
    fn send(&self, r: &Request) -> Result<Response> {
        if let Some(answer) = kuvo_box::line::by_routes::send(r) {
            return answer;
        }
        if r.route() == "kuvo/info" && self.0.lock().unwrap().newest {
            let mut response = self.1.send(r)?;
            let mut info: Value = serde_json::from_slice(&response.body).unwrap();
            info["features"].as_array_mut().unwrap().push("group_chats.newest".into());
            response.body = serde_json::to_vec(&info).unwrap();
            return Ok(response);
        }
        if !r.route().starts_with("kuvo/group_chats/") {
            return self.1.send(r);
        }
        assert_eq!(r.route(), "kuvo/group_chats/group_chat_search");
        let body = self.0.lock().unwrap().answers(r).1.into_bytes();
        kuvo_protocol::check_answer("GET", &r.path, 200, "application/json", &body).unwrap();
        Ok(Response { status: 200, body, content_type: Some("application/json".into()) })
    }
    fn open(&self, r: &Request, hold: &dyn Fn(Closer) -> bool) -> Result<Stream> {
        let me = self.clone();
        if let Some(line) = kuvo_box::line::by_routes::open(r, hold, Arc::new(move |r: &Request, hold: &dyn Fn(Closer) -> bool| me.open(r, hold))) {
            return line;
        }
        assert_eq!(r.route(), "kuvo/group_chats/group_chat_search/events");
        let (tell, told) = mpsc::channel();
        let mut fed = self.0.lock().unwrap();
        if let Some(why) = fed.away {
            fed.refused += 1;
            tell.send(json!({ "message": why }).to_string()).unwrap();
            return Ok(Stream { status: 503, content_type: Some("application/json".into()), reader: Box::new(Pieces::lines(told)), closer: Closer::new(|| {}) });
        }
        let ((from, first), id) = (fed.answers(r), fed.opened);
        tell.send(first).unwrap();
        fed.followers.insert(id, (from, tell));
        fed.opened += 1;
        let all = self.0.clone();
        let closer = Closer::new(move || drop(all.lock().unwrap().followers.remove(&id)));
        drop(fed);
        if !hold(closer.clone()) {
            closer.close();
        }
        Ok(Stream { status: 200, content_type: Some("application/x-ndjson".into()), reader: Box::new(Pieces::lines(told)), closer })
    }
    fn streams(&self) -> bool {
        true
    }
    fn here(&self) -> bool {
        true
    }
    fn describe(&self) -> String {
        "Studio".into()
    }
}

#[gpui::test]
fn a_chat_of_more_than_a_hundred_messages_goes_on_showing_new_ones(cx: &mut TestAppContext) {
    // Its feed comes on threads of its own.
    cx.executor().allow_parking();
    let host = Host::new();
    let detail = host.state.lock().unwrap().detail.clone();
    let feed = Feeding(Arc::new(Mutex::new(Fed { detail, newest: false, away: None, messages: 101, followers: BTreeMap::new(), opened: 0, refused: 0 })), host);
    let client = BoxClient::new(feed.clone());
    let group_chat = serde_json::from_value(json!({"host":"keyA","id":"group_chat_search"})).unwrap();
    let data = cx.new(|_| super::projection::Projection::new(client, group_chat, true, true));
    data.update(cx, |data, cx| data.read(cx));
    for count in 101..=102 {
        if count > 101 {
            feed.writes_one();
        }
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            let (shown, ready, problem) = data.read_with(cx, |data, _| (data.messages.len(), data.ready, data.problem.clone()));
            assert_eq!(problem, None);
            if shown == count && ready {
                break;
            }
            assert!(std::time::Instant::now() < until, "{shown} of {count} messages");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    let words = data.read_with(cx, |data, _| data.messages.iter().map(|m| m.text.clone()).collect::<Vec<_>>());
    assert_eq!(words, (1..=102).map(|n| format!("Message {n}")).collect::<Vec<_>>());
}

#[gpui::test]
fn a_long_chat_opens_at_its_end_and_reads_back_page_by_page(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let host = Host::new();
    let detail = host.state.lock().unwrap().detail.clone();
    let feed = Feeding(Arc::new(Mutex::new(Fed { detail, newest: true, away: Some("Studio isn’t connected. This opens once it’s back."), messages: 1_000, followers: BTreeMap::new(), opened: 0, refused: 0 })), host);
    let client = BoxClient::new(feed.clone());
    let group_chat = serde_json::from_value(json!({"host":"keyA","id":"group_chat_search"})).unwrap();
    let data = cx.new(|_| super::projection::Projection::new(client, group_chat, true, true));
    data.update(cx, |data, cx| data.read(cx));
    let until = |cx: &mut TestAppContext, what: &str, is: &dyn Fn(&super::projection::Projection) -> bool| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            if data.read_with(cx, |data, _| is(data)) {
                return;
            }
            assert!(std::time::Instant::now() < end, "{what}: {}", data.read_with(cx, |data, _| format!("{:?} {:?} {}", data.problem, data.earlier_failed, data.messages.len())));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    let said = |data: &super::projection::Projection| data.messages.iter().map(|m| m.sequence.as_u64().unwrap()).collect::<Vec<_>>();
    until(cx, "why it doesn't open", &|data| data.problem.as_deref() == Some("Studio isn’t connected. This opens once it’s back."));
    feed.0.lock().unwrap().away = None;
    cx.executor().advance_clock(std::time::Duration::from_secs(5));
    until(cx, "opened once it's back", &|data| data.ready && data.problem.is_none() && said(data) == (951..=1_000).collect::<Vec<_>>());
    for from in [901, 851] {
        data.update(cx, |data, cx| data.read_earlier(cx));
        until(cx, "the page before", &|data| said(data) == (from..=1_000).collect::<Vec<_>>() && data.has_earlier());
    }
    // One said since comes under them all.
    feed.writes_one();
    until(cx, "one more", &|data| data.ready && said(data) == (851..=1_001).collect::<Vec<_>>());
    // More than a page came while this window wasn't told: the last page again, and back from there.
    data.update(cx, |data, cx| data.pause(cx));
    feed.0.lock().unwrap().messages = 2_000;
    data.update(cx, |data, cx| data.read(cx));
    until(cx, "the last page again", &|data| data.ready && said(data) == (1_951..=2_000).collect::<Vec<_>>());
    data.update(cx, |data, cx| data.read_earlier(cx));
    until(cx, "back from there", &|data| said(data).first() == Some(&1_901));
}

/// Each time may go over the relay: less and less often, and at once when its computer is back.
#[gpui::test]
fn a_chat_that_cant_be_opened_is_asked_for_less_and_less_often(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let host = Host::new();
    let detail = host.state.lock().unwrap().detail.clone();
    let feed = Feeding(Arc::new(Mutex::new(Fed { detail, newest: true, away: Some("Studio is connected but didn’t answer. Try again."), messages: 10, followers: BTreeMap::new(), opened: 0, refused: 0 })), host);
    let client = BoxClient::new(feed.clone());
    let group_chat = serde_json::from_value(json!({"host":"keyA","id":"group_chat_search"})).unwrap();
    let data = cx.new(|_| super::projection::Projection::new(client, group_chat, true, true));
    data.update(cx, |data, cx| data.read(cx));
    let refused = || feed.0.lock().unwrap().refused;
    // How often it was asked for once it waits and nothing asks any more.
    let waits = |cx: &mut TestAppContext, more_than: u32| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            if refused() > more_than && data.read_with(cx, |data, _| data.waits) {
                std::thread::sleep(std::time::Duration::from_millis(200));
                return refused();
            }
            assert!(std::time::Instant::now() < end, "it isn't asked for again");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    let passes = |cx: &mut TestAppContext, seconds: u64| {
        cx.executor().advance_clock(std::time::Duration::from_secs(seconds));
        cx.run_until_parked();
    };
    let stays = |cx: &mut TestAppContext, asked: u32| {
        // (Longer than a box takes to open what's followed again.)
        std::thread::sleep(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        assert_eq!(refused(), asked, "asked for while it should wait");
    };
    data.update(cx, |data, cx| data.computer_is(true, cx));
    let mut asked = waits(cx, 0);
    for wait in [5, 10, 20, 40, 60, 60] {
        passes(cx, wait - 1);
        stays(cx, asked);
        passes(cx, 1);
        asked = waits(cx, asked);
    }
    // Told again that it's connected, it goes on waiting. Gone and back, it's asked at once, and then as at first.
    data.update(cx, |data, cx| data.computer_is(true, cx));
    stays(cx, asked);
    data.update(cx, |data, cx| data.computer_is(false, cx));
    data.update(cx, |data, cx| data.computer_is(true, cx));
    asked = waits(cx, asked);
    passes(cx, 5);
    waits(cx, asked);
    feed.0.lock().unwrap().away = None;
    passes(cx, 10);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !data.read_with(cx, |data, _| data.ready) {
        cx.run_until_parked();
        assert!(std::time::Instant::now() < end, "it doesn't open");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // Open, it's nobody's to ask for again.
    data.update(cx, |data, cx| data.computer_is(false, cx));
    data.update(cx, |data, cx| data.computer_is(true, cx));
    assert!(data.read_with(cx, |data, _| data.ready));
}

#[gpui::test]
fn work_that_hasnt_begun_can_be_stopped_while_the_chat_rests(cx: &mut TestAppContext) {
    let host = Host::new();
    {
        let mut state = host.state.lock().unwrap();
        state.detail = rested(&state);
        state.detail.as_object_mut().unwrap().remove("asks");
        state.detail["actions"]["stop"] = true.into();
        state.detail["summary"]["revision"] = 2.into();
    }
    let (workspace, cx) = open(cx, host.clone(), Appearance::Light);
    click(cx, "group-group_chat_search");
    assert!(cx.debug_bounds("working-row").is_none());
    click(cx, "composer-stop");
    assert_eq!(host.writes("kuvo/group_chats/group_chat_search/stop").len(), 1);
    reread(&workspace, cx);
    assert!(cx.debug_bounds("composer-stop").is_none());
}

/// The computer tells what you wrote from what you only passed on.
#[gpui::test]
fn what_you_paste_in_a_message_is_marked(cx: &mut TestAppContext) {
    let host = Host::new();
    let (_workspace, cx) = open(cx, host.clone(), Appearance::Light);
    click(cx, "group-group_chat_search");
    cx.simulate_input("Fix this: ");
    let log = (0..20).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(log.clone()));
    cx.simulate_keystrokes("secondary-v");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let sent = &host.writes("kuvo/group_chats/group_chat_search/send")[0];
    let text = sent["text"].as_str().unwrap();
    let (start, end) = (sent["pasted"][0]["start"].as_u64().unwrap() as usize, sent["pasted"][0]["end"].as_u64().unwrap() as usize);
    assert_eq!(text[start..end].trim(), log);
}

#[test]
fn a_black_or_white_bot_is_so_in_its_group_chats_too() {
    let mut person = fixture()["members"][0]["person"].clone();
    let color = |person: &Value| super::bot_look(&serde_json::from_value(person.clone()).unwrap()).unwrap().color;
    for paint in ["black", "white"] {
        person["look"] = json!({ "color": "graphite", "paint": paint, "shape": "gem", "face": "calm" });
        assert_eq!(color(&person), paint);
    }
    person["look"].as_object_mut().unwrap().remove("paint");
    assert_eq!(color(&person), "graphite");
}
