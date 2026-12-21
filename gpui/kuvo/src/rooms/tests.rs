//! Real workspace, clicks, keyboard, list, composer and transport client.
//! Extend the desktop stand-in with the protocol's frozen room fixtures.
use crate::{
    area::Area,
    stand_in::{Replies, StandIn},
    workspace::Workspace,
};
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use kuvo_box::{
    BoxClient, Result,
    transport::{Closer, Request, Response, Stream, Transport},
};
use kuvo_ui::{Appearance, Theme, theme::TextSize};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
struct Host {
    base: StandIn,
    state: Arc<Mutex<State>>,
}
struct State {
    directory: Value,
    detail: Value,
    writes: Vec<Request>,
}
const NOW: f64 = 1_794_650_000_000.;
fn fixture() -> Value {
    serde_json::from_str(include_str!("../../../../box/crates/kuvo_protocol/tests/rooms/detail.json")).unwrap()
}
impl Host {
    fn new() -> Self {
        let dir: Value = serde_json::from_str(include_str!("../../../../box/crates/kuvo_protocol/tests/rooms/directory.json")).unwrap();
        let mut directory = dir["body"].clone();
        let mut detail = fixture();
        for p in [
            &mut detail["members"][0]["person"],
            &mut directory["candidates"]["candidates"][0]["person"],
        ] {
            p["member"] = json!({"bot":"bot_mira"});
            p["name"] = "Mira".into();
        }
        let waiting = &mut directory["list"]["rooms"][0];
        waiting["leader"] = "bot_mira".into();
        waiting["room"]["id"] = "room_search".into();
        detail["summary"] = waiting.clone();
        detail["status"] = waiting["activity"].clone();
        detail["actions"] = json!({"send":true,"stop":true,"viewed":false,"startWork":false});
        detail["members"].as_array_mut().unwrap().truncate(1);
        for field in ["result", "purpose", "page"] {
            detail.as_object_mut().unwrap().remove(field);
        }
        let state = State {
            directory,
            detail,
            writes: vec![],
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
        if path == "kuvo/info" {
            let mut response = self.base.send(r)?;
            let mut info: Value = serde_json::from_slice(&response.body).unwrap();
            info["features"].as_array_mut().unwrap().push("rooms".into());
            response.body = serde_json::to_vec(&info).unwrap();
            return Ok(response);
        }
        if !path.starts_with("kuvo/rooms") {
            return self.base.send(r);
        }
        let mut state = self.state.lock().unwrap();
        let answer = match (r.method.as_str(), path) {
            ("GET", "kuvo/rooms") => state.directory["list"].clone(),
            ("GET", "kuvo/rooms/candidates") => state.directory["candidates"].clone(),
            ("GET", "kuvo/rooms/room_search") => {
                assert!(r.path.starts_with("kuvo/rooms/room_search?host=keyA&after="));
                state.detail.clone()
            }
            ("POST", _) => {
                let spec = kuvo_protocol::route("POST", path).unwrap();
                kuvo_protocol::check_shape(spec.body.unwrap(), r.body.as_ref()).unwrap();
                state.writes.push(r.clone());
                let request = r.body.as_ref().unwrap();
                let d = &mut state.detail;
                if path.ends_with("/send") && d["summary"]["state"] == "awaitingPurpose" {
                    d["summary"]["state"] = "discussing".into();
                    d["summary"]["revision"] = 2.into();
                    d["summary"]["name"] = "Offline search".into();
                    d["status"] = "Neon has the floor".into();
                    d["speaker"] = json!({"session":"ses_neon"});
                    d["purpose"] = request["text"].clone();
                    d["members"].as_array_mut().unwrap().push(fixture()["members"][1].clone());
                    d["page"] = json!({"after":0,"through":2,"more":false,"messages":[
                        {"sequence":1,"at":123,"timeWords":"Now","kind":"user","text":request["text"]},
                        {"sequence":2,"at":124,"timeWords":"Now","kind":"added","text":"Mira added Neon, a session on Atlas."}
                    ]});
                } else if path.ends_with("/stop") {
                    let saved = fixture();
                    for k in ["result", "actions", "page", "status", "summary"] {
                        d[k] = saved[k].clone();
                    }
                    d["summary"]["leader"] = "bot_mira".into();
                    d["status"] = "Stopped by you".into();
                    d["summary"]["end"] = "stopped".into();
                    d["result"]["end"] = "stopped".into();
                    d["actions"]["startWork"] = false.into();
                    d.as_object_mut().unwrap().remove("speaker");
                }
                json!({"operation":request["operation"],"room":d["summary"]["room"],"status":"accepted"})
            }
            _ => panic!("Unexpected room route {r:?}"),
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
    click(cx, "rail-bots");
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
    click(cx, "new-room");
    click(cx, "room-leader-0");
    click(cx, "room-create");
    let created = host.writes("kuvo/rooms");
    assert_eq!(created.len(), 1);
    assert_eq!(created[0]["leader"], "bot_mira");
    assert_eq!(created[0]["host"], "keyA");
    assert!(created[0].get("members").is_none());
    assert!(cx.debug_bounds("room-composer").is_some());
    cx.simulate_keystrokes("enter");
    assert!(host.writes("kuvo/rooms/room_search/send").is_empty());
    cx.simulate_input("What works offline?");
    click(cx, "new-room");
    click(cx, "room-room_search");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let sent = host.writes("kuvo/rooms/room_search/send");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["text"], "What works offline?");
    assert!(cx.debug_bounds("room-message-2").is_some());
    cx.simulate_input("@");
    cx.run_until_parked();
    cx.simulate_input("Neon");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.simulate_input("Check titles");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let sent = host.writes("kuvo/rooms/room_search/send");
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1]["mentions"], json!([{"session":"ses_neon"}]));
    assert_eq!(sent[1]["text"], "@Neon Check titles");
    click(cx, "room-stop");
    assert_eq!(host.writes("kuvo/rooms/room_search/stop").len(), 1);
    assert!(cx.debug_bounds("room-result").is_some());
    assert!(cx.debug_bounds("room-composer").is_none());
    assert_eq!(workspace.read_with(cx, |w, cx| w.title(cx).0.unwrap().to_string()), "Offline search");
    assert!(cx.debug_bounds("room-hand-out").is_none());
}

#[gpui::test]
fn handing_out_the_saved_result_uses_the_projected_revision(cx: &mut TestAppContext) {
    let host = Host::new();
    {
        let mut state = host.state.lock().unwrap();
        let mut detail = fixture();
        detail["summary"]["leader"] = "bot_mira".into();
        detail["members"][0]["person"] = state.detail["members"][0]["person"].clone();
        detail["page"]["after"] = 0.into();
        detail["page"]["messages"].as_array_mut().unwrap().splice(0..0, [
            json!({"sequence":1,"at":120,"timeWords":"Earlier","kind":"question","author":{"bot":"bot_mira"},"text":"Which parts need a network?"}),
            json!({"sequence":2,"at":121,"timeWords":"Earlier","kind":"speech","author":{"session":"ses_neon"},"text":"Only file contents."}),
        ]);
        state.detail = detail;
    }
    let (_workspace, cx) = open(cx, host.clone(), Appearance::Dark);
    cx.simulate_resize(size(px(860.), px(920.)));
    click(cx, "room-room_search");
    assert_eq!(host.writes("kuvo/rooms/room_search/viewed")[0]["through"], 3);
    assert!(cx.debug_bounds("room-result").is_some());
    assert!(cx.debug_bounds("room-message-3").is_none());
    click(cx, "room-hand-out");
    let work = host.writes("kuvo/rooms/room_search/start-work");
    assert_eq!(work.len(), 1);
    assert_eq!(work[0]["revision"], 9);
    assert_eq!(work[0]["resultId"], "result_search");
}

#[gpui::test]
fn a_card_opens_the_referenced_room_even_on_a_narrow_screen(cx: &mut TestAppContext) {
    let host = Host::new();
    host.base.add_message(
        "ses_dark",
        json!({"type":"user","id":"linked","time":{"created":NOW},"text":"Offline search",
        "metadata":{"kuvo":{"room":{"host":"keyA","id":"room_search"}}}}),
    );
    let (workspace, cx) = open(cx, host.clone(), Appearance::Dark);
    cx.simulate_resize(size(px(840.), px(850.)));
    workspace.update_in(cx, |w, window, cx| {
        TextSize::set(TextSize::Larger, cx);
        w.open_read_at_once("ses_dark", window, cx);
    });
    cx.run_until_parked();
    click(cx, "open-room");
    assert_eq!(workspace.read_with(cx, |w, _| w.area()), Area::Bots);
    assert!(cx.debug_bounds("room-composer").is_some());
    click(cx, "room-roster");
    assert!(cx.debug_bounds("room-choice-0").is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("room-choice-0").is_none());
    assert!(host.writes("kuvo/rooms/room_search/send").is_empty());
}

#[gpui::test]
fn old_computer_keeps_group_chats_without_exposing_rooms(cx: &mut TestAppContext) {
    let host = StandIn::at(Replies::Never, NOW);
    host.set_lacks(&["rooms"]);
    let (_, cx) = open(cx, host.clone(), Appearance::Light);
    assert!(cx.debug_bounds("new-group").is_some());
    assert!(cx.debug_bounds("new-room").is_none());
    assert!(host.seen_at("GET", "kuvo/rooms").is_empty());
}

#[gpui::test]
fn stale_snapshot_keeps_the_last_messages_and_draft_without_claiming_a_live_floor(cx: &mut TestAppContext) {
    let host = Host::new();
    let (workspace, cx) = open(cx, host.clone(), Appearance::Dark);
    click(cx, "room-room_search");
    cx.simulate_input("Which titles?");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(cx.debug_bounds("room-message-2").is_some());
    cx.simulate_input("What about tags?");
    click(cx, "new-room");
    {
        let mut state = host.state.lock().unwrap();
        let detail = &mut state.detail;
        detail.as_object_mut().unwrap().remove("page");
        detail["summary"]["freshness"] = "stale".into();
        detail["actions"]["send"] = false.into();
        detail["actions"]["stop"] = false.into();
    }
    click(cx, "room-room_search");
    assert!(cx.debug_bounds("room-stale").is_some());
    assert!(cx.debug_bounds("room-message-2").is_some());
    cx.simulate_keystrokes("enter");
    click(cx, "room-stop");
    assert_eq!(host.writes("kuvo/rooms/room_search/send").len(), 1);
    assert!(host.writes("kuvo/rooms/room_search/stop").is_empty());
    click(cx, "new-room");
    {
        let mut state = host.state.lock().unwrap();
        state.detail = fixture();
        state.detail["summary"]["freshness"] = "stale".into();
        state.detail["summary"]["leader"] = "bot_mira".into();
    }
    click(cx, "room-room_search");
    assert!(cx.debug_bounds("room-result").is_some());
    assert!(cx.debug_bounds("room-hand-out").is_none());
    assert!(cx.debug_bounds("room-unsent").is_some());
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
    click(cx, "new-room");
    assert!(cx.debug_bounds("computer-0").is_some());
    click(cx, "room-leader-0");
    click(cx, "room-create");
    assert!(host.writes("kuvo/rooms").is_empty());
}

#[gpui::test]
fn watching_a_pass_and_a_wait_never_sends_a_turn(cx: &mut TestAppContext) {
    let host = Host::new();
    {
        let mut state = host.state.lock().unwrap();
        let d = &mut state.detail;
        d["summary"]["state"] = "waitingForEvidence".into();
        d["status"] = "Waiting for the offline test".into();
        d["wait"] =
            json!({"reason":"The offline test is running.","neededBy":1800000000000u64,"computer":{"key":"keyB","name":"Atlas","freshness":"fresh"}});
        d["purpose"] = "What should people be able to find without Wi-Fi?".into();
        d["members"].as_array_mut().unwrap().push(fixture()["members"][1].clone());
        d["page"] = json!({"after":0,"through":2,"more":false,"messages":[
            {"sequence":1,"at":123,"timeWords":"Now","kind":"request","author":{"session":"ses_neon"},"text":"Neon asked to speak."},
            {"sequence":2,"at":124,"timeWords":"Now","kind":"pass","author":{"session":"ses_neon"},"text":"Neon passed."}
        ]});
    }
    let (_workspace, cx) = open(cx, host.clone(), Appearance::Light);
    let bot = cx.debug_bounds("bot-bot_mira").expect("leader");
    let room = cx.debug_bounds("room-room_search").expect("nested room");
    assert!(room.origin.x > bot.origin.x && room.origin.y >= bot.bottom());
    click(cx, "room-room_search");
    for id in ["room-message-1", "room-message-2", "room-wait", "room-stop", "room-composer"] {
        assert!(cx.debug_bounds(id).is_some(), "missing {id}");
    }
    assert!(host.writes("kuvo/rooms/room_search/send").is_empty());
}
