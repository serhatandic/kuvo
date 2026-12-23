//! A bot's own chat: open text beside its face, one message a turn. What started it is said over it,
//! what it did opens from its actions, and while it works there's the one live line. Through the
//! real window, against the stand-in box.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::conversation::ConversationView;
use kuvo::entries::{Entry, Fold};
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

/// You ask and it answers after a command; then a wake-up, and what it says to that.
fn two_turns() -> Vec<Value> {
    vec![
        you("you", 90_000.), said_with("answer", 80_000., json!([ran("check"), words("Halfway.")])), over("over1", 79_000.),
        woke("wake", 60_000.), said_with("report", 50_000., json!([ran("nightly"), words("The nightly build passed.")])), over("over2", 49_000.),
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

/// A key pressed and let go, as a person does.
fn key(name: &'static str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(name);
    cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse(name).unwrap() });
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = at(cx, selector).center();
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn every_message_starts_at_the_bots_face_and_says_what_started_it(cx: &mut TestAppContext) {
    let (view, cx) = open(BOT, &two_turns(), false, cx);
    assert_eq!(faces(&view, cx), ["answer#1", "wake"], "a face a turn, at its first row");
    let (face, answer, line, report) = (at(cx, "face-answer#1"), at(cx, "words-answer"), at(cx, "entry-wake"), at(cx, "words-report"));
    let composer = at(cx, "composer-card");
    assert_eq!(face.left(), composer.left(), "the face lines up with the composer");
    assert_eq!(answer.left(), face.right() + px(10.), "its words stand beside it");
    assert_eq!(answer.right(), composer.right());
    assert_eq!(report.left(), answer.left());
    assert!((face.center().y - (answer.top() + px(10.))).abs() <= px(1.), "level with the first line");
    assert!(report.top() - line.top() <= px(30.), "what started it stands right over it");
    assert!(!shown(cx, "tool-answer:0") && !shown(cx, "tool-report:0"), "what it did waits to be asked for");

    // What started it opens to all it said, and closes again.
    click(cx, "letter-wake-0-line");
    assert!(shown(cx, "letter-wake-0-said"));
    assert_eq!(faces(&view, cx), ["answer#1", "wake"]);
    click(cx, "letter-wake-0-line");
    assert!(!shown(cx, "letter-wake-0-said"));
}

#[gpui::test]
fn what_it_did_opens_from_the_replys_actions_which_stay_where_they_are(cx: &mut TestAppContext) {
    let (_, cx) = open(BOT, &two_turns(), false, cx);
    let row = at(cx, "words-report").center();
    cx.simulate_mouse_move(row, None, Modifiers::default());
    cx.run_until_parked();
    let (time, steps) = (at(cx, "message-time-report#1"), at(cx, "steps-report"));
    assert!((time.center().y - steps.center().y).abs() <= px(1.) && time.right() < steps.left(), "Steps is in the row with the time");
    assert!(time.top() >= at(cx, "words-report").bottom());

    click(cx, "steps-report");
    assert!(shown(cx, "tool-report:0") && !shown(cx, "tool-answer:0"), "its own steps only");
    assert_eq!(at(cx, "steps-report"), steps, "what was pressed stays under the pointer");
    click(cx, "steps-report");
    assert!(!shown(cx, "tool-report:0"));
    assert_eq!(at(cx, "steps-report"), steps);
}

#[gpui::test]
fn the_keyboard_reaches_a_replys_steps_and_what_started_it(cx: &mut TestAppContext) {
    let (view, cx) = open(BOT, &two_turns(), false, cx);
    cx.update(|window, cx| {
        let composer = view.read(cx).composer().clone();
        window.focus(&gpui::Focusable::focus_handle(composer.read(cx), cx), cx);
    });
    cx.run_until_parked();
    // From the message box, back to the last of the reply's actions right over it.
    key("shift-tab", cx);
    for name in ["enter", "space"] {
        key(name, cx);
        assert!(shown(cx, "tool-report:0"), "{name} opens them");
        key(name, cx);
        assert!(!shown(cx, "tool-report:0"), "and closes them");
    }
    // Past Quote and Copy, what started it.
    for _ in 0..3 {
        key("shift-tab", cx);
    }
    key("enter", cx);
    assert!(shown(cx, "letter-wake-0-said"));
}

#[gpui::test]
fn while_it_works_there_is_one_line_with_its_face_and_nothing_to_open(cx: &mut TestAppContext) {
    let mut messages = two_turns();
    let working = json!({ "type": "assistant", "id": "now", "time": { "created": NOW - 1_000. }, "agent": "build", "content": [ran("first"), words("The box half is in."), ran("second")] });
    messages.extend([you("again", 2_000.), working]);
    let (view, cx) = open(BOT, &messages, true, cx);
    assert!(shown(cx, "entry-working"));
    assert!(!shown(cx, "steps-now") && !shown(cx, "tool-now:0") && !shown(cx, "tool-now:2"), "no count and no steps");
    assert_eq!(faces(&view, cx), ["answer#1", "wake"], "its face is on the line that says what it's doing");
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

    // The reply comes: the line is gone, and the message has its face and its steps.
    let last = messages.len() - 1;
    messages[last] = said_with("now", 1_000., json!([ran("first"), words("The box half is in."), ran("second"), words("And so is the page.")]));
    messages.push(over("over3", 500.));
    take(&view, conversation(BOT, &messages, false), cx);
    assert!(!shown(cx, "entry-working") && shown(cx, "steps-now"));
    assert_eq!(faces(&view, cx).len(), 3);
}

#[gpui::test]
fn what_went_wrong_stays_in_view_and_a_wordless_turn_still_has_its_steps(cx: &mut TestAppContext) {
    let failed = json!({ "type": "assistant", "id": "now", "time": { "created": NOW - 80_000., "completed": NOW - 79_000. }, "agent": "build", "finish": "error",
        "error": { "type": "provider", "message": "The model is overloaded." }, "content": [ran("first")],
        "metadata": { "kuvo": { "stopped": { "title": "Stopped", "line": "The model is overloaded." } } } });
    let end = json!({ "type": "idle", "id": "end", "time": { "created": NOW - 78_000. }, "outcome": "failed", "line": "The turn didn’t finish", "tone": "danger" });
    let messages = [you("you", 90_000.), failed, end, you("again", 60_000.), said_with("quiet", 50_000., json!([ran("tidy")])), over("over", 49_000.)];
    let (view, cx) = open(BOT, &messages, false, cx);
    assert!(at(cx, "words-now").size.height >= px(20.), "why it stopped, with nothing opened");
    assert!(!shown(cx, "ended-end"), "said once");
    assert!(!shown(cx, "tool-now:0"));
    let faces = faces(&view, cx);
    assert_eq!(faces.len(), 2, "{faces:?}");
    let (face, steps) = (at(cx, &format!("face-{}", faces[1])), at(cx, "steps-quiet"));
    assert!((face.center().y - steps.center().y).abs() <= px(1.), "beside its steps");
    click(cx, "steps-quiet");
    assert!(shown(cx, "tool-quiet:0"));
}

/// A bot's chat opened before the bots are read (Kuvo just started) reads as one from the start.
#[gpui::test]
fn it_is_a_bots_chat_before_the_bots_are_read(cx: &mut TestAppContext) {
    let (view, cx) = opened(BOT, &two_turns(), false, false, cx);
    assert_eq!(faces(&view, cx), ["answer#1", "wake"]);
    let answer = at(cx, "words-answer");
    assert_eq!(answer.right(), at(cx, "composer-card").right());
}

#[gpui::test]
fn a_session_keeps_its_steps_line(cx: &mut TestAppContext) {
    let (view, cx) = open(SESSION, &two_turns(), false, cx);
    assert!(faces(&view, cx).is_empty());
    let (line, words, composer) = (at(cx, "steps-report"), at(cx, "words-report"), at(cx, "composer-card"));
    assert_eq!((words.left(), words.right()), (composer.left(), composer.right()));
    assert!(line.top() >= words.bottom());
    assert!(at(cx, "entry-wake").center().x == composer.center().x);
}

/// The end of a turn that's no message, as its box says it.
fn quiet(id: &str, at: f64, line: &str) -> Value {
    json!({ "type": "idle", "id": id, "time": { "created": NOW - at }, "outcome": "succeeded", "line": null, "metadata": { "kuvo": { "quiet": { "line": line } } } })
}

/// You ask and it answers; then three wake-ups that needed nobody.
fn quiet_turns() -> Vec<Value> {
    let mut all = vec![you("you", 90_000.), said_with("answer", 80_000., json!([ran("check"), words("Halfway.")])), over("over1", 79_000.)];
    for n in 1..=3 {
        let at = 70_000. - 10_000. * f64::from(n);
        all.extend([woke(&format!("wake{n}"), at), said_with(&format!("note{n}"), at - 1_000., json!([ran(&format!("nightly{n}")), words(&format!("Nightly {n} passed."))])), quiet(&format!("end{n}"), at - 2_000., &format!("Nightly {n} passed."))]);
    }
    all
}

#[gpui::test]
fn work_that_needs_nobody_is_one_line_and_opens_where_it_is(cx: &mut TestAppContext) {
    let all = quiet_turns();
    let (view, cx) = open(BOT, &all[..6], false, cx);
    assert!(shown(cx, "quiet-end1") && !shown(cx, "entry-wake1") && !shown(cx, "entry-note1#1"));
    assert_eq!(faces(&view, cx), ["answer#1"], "a line has no face");
    let line = at(cx, "quiet-end1");
    assert_eq!(line.left() + px(6.), at(cx, "entry-answer#1").left() + px(24.) + kuvo_ui::bot_message_inset(), "in line with its words");
    let before = line.top();
    click(cx, "quiet-end1");
    assert!(shown(cx, "entry-wake1") && shown(cx, "entry-note1#1"), "the whole turn");
    assert_eq!(faces(&view, cx), ["answer#1", "wake1"]);
    let after = at(cx, "quiet-end1").top();
    assert!(after <= before && at(cx, "entry-note1#1").bottom() < px(900.), "it goes up no further than what opened needs");
    click(cx, "quiet-end1");
    assert_eq!((at(cx, "quiet-end1").top(), shown(cx, "entry-wake1")), (before, false), "closed, it's as it was");

    // More of them: one line, which counts them and says what the last one did.
    take(&view, conversation(BOT, &all, false), cx);
    assert!(shown(cx, "updates-end1") && !shown(cx, "quiet-end1") && !shown(cx, "quiet-end3"));
    let counted = view.read_with(cx, |view, _| view.entries().iter().find_map(|entry| match entry { Entry::Updates { turns, line, whole, .. } => Some((turns.len(), line.clone(), *whole)), _ => None }));
    assert_eq!(counted, Some((3, "Nightly 3 passed.".to_owned(), true)));
    click(cx, "updates-end1");
    assert!((1..=3).all(|n| shown(cx, &format!("quiet-end{n}"))) && !shown(cx, "entry-wake2"), "a line each");
    click(cx, "quiet-end2");
    assert!(shown(cx, "entry-note2#1") && !shown(cx, "entry-note1#1"));

    // What comes meanwhile closes nothing, and a message to you stands on its own.
    let mut more = all.clone();
    more.extend([woke("wake4", 5_000.), said_with("report", 4_000., json!([words("The nightly build failed.")])), over("over4", 3_000.)]);
    take(&view, conversation(BOT, &more, false), cx);
    assert!(shown(cx, "entry-note2#1") && shown(cx, "entry-report"));
    click(cx, "updates-end1");
    assert!(!shown(cx, "quiet-end2") && !shown(cx, "entry-note2#1"), "closed with all in it");
    assert_eq!(faces(&view, cx), ["answer#1", "wake4"]);
    // (Opened again, each is its line.)
    click(cx, "updates-end1");
    assert!(shown(cx, "quiet-end2") && !shown(cx, "entry-note2#1"));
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
        woke("wake", 50_000.), said_with("report", 49_000., json!([words("The nightly build failed.")])), over("over4", 48_000.),
        groups_turn("beta2", 40_000., "group_chat_beta", "Beta"), said_with("chose", 39_000., json!([ran("choose"), words("I chose Foreman.")])),
    ];
    let (view, cx) = opened_with(stand_in, BOT, &all[..5], true, true, cx);
    let keys = |view: &Entity<ConversationView>, cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.entries().iter().map(|entry| entry.key().to_owned()).collect::<Vec<_>>());
    assert_eq!(keys(&view, cx).last().unwrap(), "group-group_chat_beta:keyA", "its line says it works");
    take(&view, conversation(BOT, &all, true), cx);
    assert_eq!(keys(&view, cx), ["you", "answer", "answer#1", "count-answer", "group-group_chat_beta:keyA", "group-group_chat_price:keyA", "wake", "report", "working"]);
    assert_eq!(faces(&view, cx), ["answer#1", "wake"], "no face at a group chat's line");
    let (one, other) = (at(cx, "group-group_chat_beta:keyA"), at(cx, "group-group_chat_price:keyA"));
    assert_eq!(one.bottom(), other.top(), "one under the other");

    // You write while it's at that: from there on it's your conversation.
    let mut yours = all.to_vec();
    yours.extend([you("you2", 30_000.), said_with("reply", 29_000., json!([ran("look"), words("Yes.")])), over("over5", 28_000.)]);
    take(&view, conversation(BOT, &yours, false), cx);
    assert_eq!(keys(&view, cx)[8..], ["you2", "reply", "reply#1", "count-reply"]);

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

/// The result you asked this bot for is a message of its own, under a line that opens the group chat.
#[gpui::test]
fn a_group_chats_result_is_the_bots_own_message(cx: &mut TestAppContext) {
    let result = json!({ "type": "user", "id": "result", "time": { "created": NOW - 60_000. }, "text": "[Group Chat] The group chat “Beta” has its result.",
        "metadata": { "kuvo": { "person": false, "informationOnly": true, "note": { "from": "Group Chat", "line": "Beta" }, "groupResult": { "groupChat": { "host": "keyA", "id": "group_chat_beta" }, "result": "r" } } } });
    let (view, cx) = open(BOT, &[you("you", 90_000.), groups_turn("beta", 80_000., "group_chat_beta", "Beta"), over("over1", 79_000.), result, said_with("told", 50_000., json!([words("We ship on Friday.")])), over("over2", 49_000.)], false, cx);
    assert_eq!(faces(&view, cx), ["result"]);
    assert!(shown(cx, "letter-result-0-line") && shown(cx, "open-result-0") && shown(cx, "entry-told"));
    click(cx, "letter-result-0-line");
    assert!(!shown(cx, "letter-result-0-said"), "what it was told says nothing more");
}

#[gpui::test]
fn the_keyboard_opens_quiet_work_and_a_link_to_it_does(cx: &mut TestAppContext) {
    let (view, cx) = open(BOT, &quiet_turns(), false, cx);
    let opens = |view: &Entity<ConversationView>, cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.units().iter().any(|(row, units)| row.as_ref() == "note2#1" && !units.is_empty()));
    assert!(!opens(&view, cx), "nothing to select in what's closed");
    for _ in 0..12 {
        key("shift-tab", cx);
        key("enter", cx);
        if shown(cx, "quiet-end2") { break; }
    }
    assert!(shown(cx, "quiet-end2"), "from the keyboard");
    click(cx, "updates-end1");
    view.update(cx, |view, cx| view.reveal_message("note2", cx));
    cx.run_until_parked();
    assert!(shown(cx, "entry-note2#1") && opens(&view, cx));
}

/// Until what's before them is read it isn't said how many there are.
#[gpui::test]
fn a_run_cut_by_the_page_isnt_counted(cx: &mut TestAppContext) {
    let (view, cx) = open(BOT, &[], false, cx);
    let mut cut = Conversation::new(BOT, Where::Agents);
    cut.catch_up(quiet_turns()[3..].iter().rev().map(|message| serde_json::from_value(message.clone()).unwrap()).collect(), Some("before".into()), &[], Some(false));
    take(&view, cut, cx);
    let whole = view.read_with(cx, |view, _| view.entries().iter().find_map(|entry| match entry { Entry::Updates { whole, .. } => Some(*whole), _ => None }));
    assert_eq!(whole, Some(false));
}

/// What it said along the way is among its steps, whole, and goes in with them as its next words start.
#[gpui::test]
fn words_along_the_way_are_among_its_steps(cx: &mut TestAppContext) {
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
    let turn = view.read_with(cx, |view, _| view.entries().iter().find_map(|entry| match entry { Entry::Count(count) => Some(count.turn.clone()), _ => None })).unwrap();
    view.update(cx, |view, cx| view.toggle(Fold::Turn(turn), cx));
    cx.run_until_parked();
    assert!(shown(cx, "note-on:0") && shown(cx, "tool-on:1"));
    assert!(view.read_with(cx, |view, _| view.units().iter().flat_map(|(_, units)| units).any(|unit| unit.text.as_str() == along)), "it can be selected");
}
