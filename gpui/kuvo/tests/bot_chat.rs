//! A bot's own chat: open text beside its face, one message a turn, without what it did or what
//! started it, and while it works there's the one live line. Through the real window, against the
//! stand-in box.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::conversation::ConversationView;
use kuvo::entries::Entry;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::{BoxClient, Conversation, ConversationUpdate, Where};
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const BOT: &str = "ses_mira";
const SESSION: &str = "ses_dark";

fn words(text: &str) -> Value {
    json!({ "type": "text", "text": text })
}

fn ran(id: &str) -> Value {
    json!({ "type": "tool", "id": id, "name": "shell", "state": { "status": "completed", "input": { "command": format!("make {id}") }, "content": [words("ok")] } })
}

fn you(id: &str, at: f64) -> Value {
    json!({ "type": "user", "id": id, "time": { "created": NOW - at }, "text": "How far is it?", "metadata": { "kuvo": { "person": true } } })
}

fn said_with(id: &str, at: f64, content: Value) -> Value {
    json!({ "type": "assistant", "id": id, "time": { "created": NOW - at, "completed": NOW - at + 1. }, "agent": "build", "finish": "stop", "content": content })
}

fn over(id: &str, at: f64) -> Value {
    json!({ "type": "idle", "id": id, "time": { "created": NOW - at }, "outcome": "succeeded" })
}

fn woke(id: &str, at: f64) -> Value {
    json!({ "type": "user", "id": id, "time": { "created": NOW - at }, "text": "[Wake-up] Look at the nightly build.",
        "metadata": { "kuvo": { "person": false, "wake": { "summary": "Check the nightly build", "note": "Look at the nightly build." } } } })
}

fn reported(id: &str, at: f64) -> Value {
    json!({ "type": "user", "id": id, "time": { "created": NOW - at }, "text": "[From &Parser] It's in.", "metadata": { "kuvo": { "person": false, "parts": { "words": "It's in.", "mail": { "name": "Parser", "session": "ses_parser" } } } } })
}

fn sent_on(id: &str) -> Value {
    json!({ "type": "tool", "id": id, "name": "kuvo-browser_send_message", "title": "Sent a message", "sendResult": { "outcome": "sent", "target": "Parser", "words": "Sent." },
        "state": { "status": "completed", "input": { "to": "Parser", "text": "Go on." }, "content": [words("Sent to Parser.")] } })
}

/// You ask and it answers after a command; then, to something of its own, what it says to you.
fn two_turns() -> Vec<Value> {
    vec![
        you("you", 90_000.), said_with("answer", 80_000., json!([ran("check"), words("Halfway.")])), over("over1", 79_000.),
        said_with("report", 50_000., json!([ran("nightly"), words("The nightly build passed.")])), over("over2", 49_000.),
    ]
}

fn conversation(session: &str, messages: &[Value], running: bool) -> Conversation {
    let mut conversation = Conversation::new(session, Where::Agents);
    conversation.working_title = Some("Working…".into());
    let newest_first = messages.iter().rev().map(|message| serde_json::from_value(message.clone()).unwrap()).collect();
    conversation.catch_up(newest_first, None, &[], Some(running));
    if running {
        conversation.apply(&json!({ "type": "session.activity.updated", "data": { "sessionID": session, "assistantMessageID": "answer",
            "activity": { "phase": "running", "mark": "make", "title": "Working", "steps": 2, "order": 1,
                "line": { "step": "check", "verb": "Reading", "object": "the build", "running": true, "look": "work", "nods": 2 } } } }));
    }
    conversation
}

fn take(view: &Entity<ConversationView>, conversation: Conversation, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation), cx));
    cx.run_until_parked();
}

fn open<'a>(session: &str, messages: &[Value], running: bool, cx: &'a mut TestAppContext) -> (Entity<ConversationView>, &'a mut VisualTestContext) {
    opened(session, messages, running, true, cx)
}

/// `read`: the lists (the bots' among them) have come.
fn opened<'a>(session: &str, messages: &[Value], running: bool, read: bool, cx: &'a mut TestAppContext) -> (Entity<ConversationView>, &'a mut VisualTestContext) {
    opened_with(StandIn::at(Replies::Never, NOW), session, messages, running, read, cx)
}

fn opened_with<'a>(stand_in: StandIn, session: &str, messages: &[Value], running: bool, read: bool, cx: &'a mut TestAppContext) -> (Entity<ConversationView>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1080.), px(900.)));
    let bots = session == BOT;
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        if read {
            workspace.read_at_once(cx);
        }
        if bots {
            workspace.show_area(Area::Bots, window, cx);
            workspace.open_bot_chat("bot_mira", BOT, None, window, cx);
        } else {
            workspace.open_read_at_once(SESSION, window, cx);
        }
    });
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| if bots { workspace.bot_chat().unwrap().1.clone() } else { workspace.conversation().unwrap().clone() });
    take(&view, conversation(session, messages, running), cx);
    (view, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn at(cx: &mut VisualTestContext, selector: &str) -> Bounds<Pixels> {
    bounds(cx, selector).unwrap_or_else(|| panic!("{selector} is not drawn"))
}

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    bounds(cx, selector).is_some()
}

/// The rows a face stands at.
fn faces(view: &Entity<ConversationView>, cx: &mut VisualTestContext) -> Vec<String> {
    let keys: Vec<String> = view.read_with(cx, |view, _| view.entries().iter().map(|entry| entry.key().to_owned()).collect());
    keys.into_iter().filter(|key| shown(cx, &format!("face-{key}"))).collect()
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = at(cx, selector).center();
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn every_message_starts_at_the_bots_face(cx: &mut TestAppContext) {
    let (view, cx) = open(BOT, &two_turns(), false, cx);
    assert_eq!(faces(&view, cx), ["answer#1", "report#1"], "a face a turn, at its first words");
    let (face, answer, report) = (at(cx, "face-answer#1"), at(cx, "words-answer"), at(cx, "words-report"));
    let composer = at(cx, "composer-card");
    assert_eq!(face.left(), composer.left(), "the face lines up with the composer");
    assert_eq!(answer.left(), face.right() + px(10.), "its words stand beside it");
    assert_eq!(answer.right(), composer.right());
    assert_eq!(report.left(), answer.left());
    assert!((face.center().y - (answer.top() + px(10.))).abs() <= px(1.), "level with the first line");
}

/// Neither what it did, nor what came to it, nor what it sent on: not in the chat, nor under a
/// message, nor from the keyboard. (An older computer still sends all of it.)
#[gpui::test]
fn it_shows_only_what_was_said(cx: &mut TestAppContext) {
    let mut all = two_turns();
    all.insert(3, woke("wake", 60_000.));
    all.insert(4, reported("letter", 55_000.));
    all[5]["content"] = json!([ran("nightly"), sent_on("sent"), words("The nightly build passed.")]);
    let (view, cx) = open(BOT, &all, false, cx);
    assert_eq!(faces(&view, cx), ["answer#1", "report#2"]);
    let row = at(cx, "words-report").center();
    cx.simulate_mouse_move(row, None, Modifiers::default());
    cx.run_until_parked();
    assert!(shown(cx, "message-time-report#2") && shown(cx, "message-copy-report#2") && shown(cx, "message-quote-report#2"));
    for gone in ["steps-answer", "steps-report", "tool-report:0", "entry-wake", "entry-letter", "letter-report:1-0", "letter-wake-0-line"] {
        assert!(!shown(cx, gone), "{gone}");
    }
    assert!(view.read_with(cx, |view, _| view.entries().iter().all(|entry| !matches!(entry, Entry::Count(_) | Entry::Sent { .. }))));
    let units: Vec<String> = view.read_with(cx, |view, _| view.units().iter().flat_map(|(_, units)| units).map(|unit| unit.text.to_string()).collect());
    assert_eq!(units, ["How far is it?", "Halfway.", "The nightly build passed."], "nor by selecting it");
}

/// A turn that shows nothing yet, or at all: its working line, which goes as it ends.
#[gpui::test]
fn a_turn_of_its_own_has_its_line_and_leaves_nothing(cx: &mut TestAppContext) {
    let all = &two_turns()[..3];
    let (view, cx) = open(BOT, all, true, cx);
    assert!(shown(cx, "entry-working"));
    assert_eq!(faces(&view, cx), ["answer#1"], "what it said before keeps its face");
    take(&view, conversation(BOT, all, false), cx);
    assert!(!shown(cx, "entry-working") && shown(cx, "words-answer"));
}

#[gpui::test]
fn while_it_works_there_is_one_line_with_its_face_and_nothing_to_open(cx: &mut TestAppContext) {
    let mut messages = two_turns();
    let working = json!({ "type": "assistant", "id": "now", "time": { "created": NOW - 1_000. }, "agent": "build", "content": [ran("first"), words("The box half is in."), ran("second")] });
    messages.extend([you("again", 2_000.), working]);
    let (view, cx) = open(BOT, &messages, true, cx);
    assert!(shown(cx, "entry-working"));
    assert!(!shown(cx, "steps-now") && !shown(cx, "tool-now:0") && !shown(cx, "tool-now:2"), "no count and no steps");
    assert_eq!(faces(&view, cx), ["answer#1", "report#1"], "its face is on the line that says what it's doing");
    let (said, line) = (at(cx, "words-now"), at(cx, "entry-working"));
    assert!(said.bottom() <= line.top());
    assert_eq!(said.left(), at(cx, "words-report").left());

    // Nor while a command waits for your permission: the line says so, and its card what it is.
    let mut permission = kuvo::stand_in::redis_permission();
    permission["session"] = json!(BOT);
    view.update(cx, |view, cx| view.take_asks(serde_json::from_value(json!({ "asks": [permission] })).unwrap(), cx));
    cx.run_until_parked();
    assert!(shown(cx, "ask-card") && !shown(cx, "waits-for-you") && !shown(cx, "tool-now:2"));
    view.update(cx, |view, cx| view.take_asks(Default::default(), cx));

    // The reply comes: the line is gone, and the message has its face.
    let last = messages.len() - 1;
    messages[last] = said_with("now", 1_000., json!([ran("first"), words("The box half is in."), ran("second"), words("And so is the page.")]));
    messages.push(over("over3", 500.));
    take(&view, conversation(BOT, &messages, false), cx);
    assert!(!shown(cx, "entry-working") && !shown(cx, "steps-now"));
    assert_eq!(faces(&view, cx).len(), 3);
}

#[gpui::test]
fn what_went_wrong_stays_in_view(cx: &mut TestAppContext) {
    let failed = json!({ "type": "assistant", "id": "now", "time": { "created": NOW - 80_000., "completed": NOW - 79_000. }, "agent": "build", "finish": "error",
        "error": { "type": "provider", "message": "The model is overloaded." }, "content": [ran("first")],
        "metadata": { "kuvo": { "stopped": { "title": "Stopped", "line": "The model is overloaded." } } } });
    let end = json!({ "type": "idle", "id": "end", "time": { "created": NOW - 78_000. }, "outcome": "failed", "line": "The turn didn’t finish", "tone": "danger" });
    let (view, cx) = open(BOT, &[you("you", 90_000.), failed, end], false, cx);
    assert!(at(cx, "words-now").size.height >= px(20.), "why it stopped");
    assert!(!shown(cx, "ended-end"), "said once");
    assert!(!shown(cx, "tool-now:0"));
    assert_eq!(faces(&view, cx).len(), 1);
}

/// A bot's chat opened before the bots are read (Kuvo just started) reads as one from the start.
#[gpui::test]
fn it_is_a_bots_chat_before_the_bots_are_read(cx: &mut TestAppContext) {
    let (view, cx) = opened(BOT, &two_turns(), false, false, cx);
    assert_eq!(faces(&view, cx), ["answer#1", "report#1"]);
    let answer = at(cx, "words-answer");
    assert_eq!(answer.right(), at(cx, "composer-card").right());
}

#[gpui::test]
fn a_session_keeps_its_steps_line(cx: &mut TestAppContext) {
    let mut all = two_turns();
    all.insert(3, woke("wake", 60_000.));
    let (view, cx) = open(SESSION, &all, false, cx);
    assert!(faces(&view, cx).is_empty());
    let (line, words, composer) = (at(cx, "steps-report"), at(cx, "words-report"), at(cx, "composer-card"));
    assert_eq!((words.left(), words.right()), (composer.left(), composer.right()));
    assert!(line.top() >= words.bottom());
    assert!(at(cx, "entry-wake").center().x == composer.center().x);
}

fn groups_turn(id: &str, at: f64, chat: &str, name: &str) -> Value {
    json!({ "type": "user", "id": id, "time": { "created": NOW - at }, "text": "[Group Chat] As leader, frame the points.",
        "metadata": { "kuvo": { "person": false, "informationOnly": true, "note": { "from": "Group Chat", "line": name }, "groupTurn": { "groupChat": { "host": "keyA", "id": chat }, "name": name, "kind": "plan" } } } })
}

/// A group chat is one line where the bot's part in it began, however many turns it had there: what
/// it's told and does for it says nothing here, until you write to the bot yourself.
#[gpui::test]
fn a_group_chat_is_one_line_in_the_bots_own_chat(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.list_group_chats(&[("group_chat_beta", "The next beta", json!({ "status": "Foreman is answering…" })), ("group_chat_price", "Pricing", json!({ "state": "resting", "status": "", "end": "decided" }))]);
    let all = [
        you("you", 90_000.), said_with("answer", 80_000., json!([ran("check"), words("Halfway.")])), over("over1", 79_000.),
        groups_turn("beta1", 70_000., "group_chat_beta", "Beta"), said_with("framed", 69_000., json!([ran("plan"), words("I framed the points.")])), over("over2", 68_000.),
        groups_turn("price", 60_000., "group_chat_price", "Pricing"), said_with("priced", 59_000., json!([words("I gave my view.")])), over("over3", 58_000.),
        said_with("report", 49_000., json!([words("The nightly build failed.")])), over("over4", 48_000.),
        groups_turn("beta2", 40_000., "group_chat_beta", "Beta"), said_with("chose", 39_000., json!([ran("choose"), words("I chose Foreman.")])),
    ];
    let (view, cx) = opened_with(stand_in, BOT, &all[..5], true, true, cx);
    let keys = |view: &Entity<ConversationView>, cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.entries().iter().map(|entry| entry.key().to_owned()).collect::<Vec<_>>());
    assert_eq!(keys(&view, cx).last().unwrap(), "group-group_chat_beta:keyA", "its line says it works");
    take(&view, conversation(BOT, &all, true), cx);
    assert_eq!(keys(&view, cx), ["you", "answer", "answer#1", "group-group_chat_beta:keyA", "group-group_chat_price:keyA", "report", "working"]);
    assert_eq!(faces(&view, cx), ["answer#1", "report"], "no face at a group chat's line");
    let (one, other) = (at(cx, "group-group_chat_beta:keyA"), at(cx, "group-group_chat_price:keyA"));
    assert_eq!(one.bottom(), other.top(), "one under the other");

    // You write while it's at that: from there on it's your conversation.
    let mut yours = all.to_vec();
    yours.extend([you("you2", 30_000.), said_with("reply", 29_000., json!([ran("look"), words("Yes.")])), over("over5", 28_000.)]);
    take(&view, conversation(BOT, &yours, false), cx);
    assert_eq!(keys(&view, cx)[6..], ["you2", "reply", "reply#1"]);

    // It failed there: said here too. Stopped, only there.
    for (outcome, tone, said) in [("failed", "danger", true), ("interrupted", "quiet", false)] {
        let mut ended = all.to_vec();
        ended.push(json!({ "type": "idle", "id": "end", "time": { "created": NOW - 30_000. }, "outcome": outcome, "line": "It ended", "tone": tone }));
        take(&view, conversation(BOT, &ended, false), cx);
        assert_eq!(keys(&view, cx).last().unwrap() == "end", said, "{outcome}");
    }

    click(cx, "group-group_chat_beta:keyA");
    assert!(shown(cx, "group-chat-status") || !shown(cx, "entry-you"), "it opens the group chat");
}

/// The result you asked this bot for is a message of its own.
#[gpui::test]
fn a_group_chats_result_is_the_bots_own_message(cx: &mut TestAppContext) {
    let result = json!({ "type": "user", "id": "result", "time": { "created": NOW - 60_000. }, "text": "[Group Chat] The group chat “Beta” has its result.",
        "metadata": { "kuvo": { "person": false, "informationOnly": true, "note": { "from": "Group Chat", "line": "Beta" }, "groupResult": { "groupChat": { "host": "keyA", "id": "group_chat_beta" }, "result": "r" } } } });
    let (view, cx) = open(BOT, &[you("you", 90_000.), groups_turn("beta", 80_000., "group_chat_beta", "Beta"), over("over1", 79_000.), result, said_with("told", 50_000., json!([words("We ship on Friday.")])), over("over2", 49_000.)], false, cx);
    assert_eq!(faces(&view, cx), ["told"]);
    assert!(!shown(cx, "letter-result-0-line"));
}

/// What it said along the way goes as its next words start.
#[gpui::test]
fn words_along_the_way_go_as_the_next_come(cx: &mut TestAppContext) {
    let along = "Two of its tests fail. I'm looking at the first one.";
    let mut all = vec![you("you", 90_000.), said_with("on", 80_000., json!([words(along), ran("check")])), said_with("answer", 70_000., json!([words("Halfway.")]))];
    all[1]["finish"] = json!("tool-calls");
    let (view, cx) = open(BOT, &all[..2], true, cx);
    assert!(shown(cx, "entry-on"), "the latest it said");
    view.update(cx, |view, cx| {
        let mut live = conversation(BOT, &all[..2], true);
        live.apply(&json!({ "type": "session.step.started", "data": { "sessionID": BOT, "assistantMessageID": "answer" } }));
        live.apply(&json!({ "type": "session.text.started", "data": { "sessionID": BOT, "assistantMessageID": "answer", "ordinal": 0, "folded": { "on": [0] } } }));
        live.apply(&json!({ "type": "session.text.delta", "data": { "sessionID": BOT, "assistantMessageID": "answer", "ordinal": 0, "delta": "Half" } }));
        view.take(ConversationUpdate::Conversation(live), cx);
    });
    cx.run_until_parked();
    assert!(shown(cx, "entry-answer") && !shown(cx, "note-on:0"));
    let words = |view: &Entity<ConversationView>, cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.entries().iter().filter(|entry| matches!(entry, Entry::Words { .. })).count());
    assert_eq!(words(&view, cx), 1);

    all[1]["metadata"] = json!({ "kuvo": { "folded": [0] } });
    all.push(over("over1", 60_000.));
    take(&view, conversation(BOT, &all, false), cx);
    assert_eq!(words(&view, cx), 1);
    assert!(!shown(cx, "note-on:0") && !shown(cx, "tool-on:1"));
}
