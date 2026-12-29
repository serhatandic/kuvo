//! A bot's own chat: everything it wrote apart is a message, with its face beside it and its time below,
//! without what it did or what started it, and while it works there's the one live line. Through the real window, against the
//! stand-in box.

use base64::Engine as _;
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

/// The first visible part of each message has a face beside it.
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
    assert_eq!(faces(&view, cx), ["answer#1", "report#1"], "its face at each");
    let (face, time, answer, report) = (at(cx, "face-answer#1"), at(cx, "message-time-answer#1"), at(cx, "words-answer"), at(cx, "words-report"));
    let composer = at(cx, "composer-card");
    assert_eq!(face.left(), composer.left(), "the face lines up with the composer");
    assert_eq!(answer.left(), face.right() + px(10.), "its words stand past it");
    assert!((face.center().y - answer.top() - kuvo_ui::TextRole::Reading.line_height() / 2.).abs() <= px(1.));
    assert!(time.left() >= at(cx, "message-quote-answer#1").right());
    assert_eq!(answer.right(), composer.right());
    assert_eq!(report.left(), answer.left());
    assert!(time.top() > answer.bottom());
}

#[gpui::test]
fn actions_clear_the_bubble_and_the_next_message(cx: &mut TestAppContext) {
    use kuvo_ui::TextSize;
    let (view, cx) = open(BOT, &two_turns(), false, cx);
    for size in [TextSize::Small, TextSize::Default, TextSize::Large, TextSize::Larger] {
        cx.update(|window, cx| { TextSize::set(size, cx); window.refresh(); });
        cx.run_until_parked();
        let rows = RowPositions::record(&view, cx);
        let first = at(cx, "words-answer").top() + kuvo_ui::TextRole::Reading.line_height() / 2.;
        assert!((at(cx, "face-answer#1").center().y - first).abs() <= px(1.));
        assert!(at(cx, "message-time-you").right() <= at(cx, "message-copy-you").left());
        for (body, key, next) in [("bubble-0", "you", "words-answer"), ("words-answer", "answer#1", "words-report"), ("words-report", "report#1", "composer-card")] {
            let body = at(cx, body);
            point(cx, body.center());
            rows.check(cx);
            for action in ["copy", "quote"] {
                let button = at(cx, &format!("message-{action}-{key}"));
                point(cx, button.center());
                rows.check(cx);
                assert!(button.top() >= body.bottom() + px(4.), "{size:?} {key}: {body:?}, {button:?}");
                assert!(button.bottom() + px(4.) <= at(cx, next).top());
            }
        }
    }
    cx.update(|_, cx| TextSize::set(TextSize::Default, cx));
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

fn hear(conversation: &mut Conversation, kind: &str, data: Value) {
    let mut all = json!({ "sessionID": BOT });
    all.as_object_mut().unwrap().extend(data.as_object().unwrap().clone());
    conversation.apply(&json!({ "type": kind, "data": all }));
}

/// What its box says a turn is doing: `unasked`, one it's at by itself.
fn doing(conversation: &mut Conversation, order: u64, unasked: bool, look: &str) {
    let mut activity = json!({ "phase": "running", "mark": "make", "title": "Reading", "steps": 1, "order": order,
        "line": { "step": format!("s{order}"), "verb": "Reading", "object": "the build", "running": true, "look": look, "nods": 1 } });
    if unasked { activity["unasked"] = json!(true); }
    hear(conversation, "session.activity.updated", json!({ "activity": activity }));
}

/// Its chat, open, and the turn it starts by itself, as its box tells it: whether you wait for it,
/// and why it works, is known before the first frame of it.
fn by_itself(cx: &mut TestAppContext) -> (Conversation, Entity<ConversationView>, &mut VisualTestContext) {
    let (view, cx) = open(BOT, &two_turns()[..3], false, cx);
    let mut talk = conversation(BOT, &two_turns()[..3], false);
    hear(&mut talk, "session.execution.started", json!({ "turn": "t1", "unasked": true, "why": WHY }));
    (talk, view, cx)
}

const WHY: &str = "Working for Neon";

/// Whether its line is a quiet one, which says why it works; none where there's no line.
fn quiet(view: &Entity<ConversationView>, cx: &mut VisualTestContext) -> Option<Option<String>> {
    let said = view.read_with(cx, |view, _| match view.entries().last() {
        Some(Entry::Working(live)) => Some(live.why.as_ref().map(|why| why.to_string())),
        _ => None,
    });
    assert_eq!(shown(cx, "entry-working"), said.is_some());
    assert_eq!(shown(cx, "working-why"), said.as_ref().is_some_and(Option::is_some));
    said
}

fn after(cx: &mut VisualTestContext, ms: u64) {
    cx.executor().advance_clock(std::time::Duration::from_millis(ms));
    cx.run_until_parked();
}

fn quietly() -> Option<Option<String>> {
    Some(Some(WHY.to_owned()))
}

/// At work by itself, its line says why. What's above slides up to make room for it and back when
/// it's gone, and nothing else moves: neither as it works or waits on you, nor the title.
#[gpui::test]
fn at_work_by_itself_its_line_says_why_and_the_chat_stays_as_it_was(cx: &mut TestAppContext) {
    let (mut talk, view, cx) = by_itself(cx);
    let places = |cx: &mut VisualTestContext| (at(cx, "entry-answer#1"), at(cx, "window-title"), at(cx, "window-context"));
    let still = places(cx);
    take(&view, talk.clone(), cx);
    assert_eq!(quiet(&view, cx), None, "it only just began");
    let slides = |view: &Entity<ConversationView>, cx: &mut VisualTestContext, frames: usize| {
        let mut was = (at(cx, "words-answer").top(), quiet(view, cx));
        for frame in 0..frames {
            next_frame(cx);
            let now = (at(cx, "words-answer").top(), quiet(view, cx));
            // (Its room is there by the time the line comes. And as it goes: `its_line_never_flashes`.)
            let most = if now.1.is_none() || was.1.is_some() { px(10.) } else { px(0.6) };
            assert!((now.0 - was.0).abs() < most, "frame {frame} jumps from {was:?} to {now:?}");
            was = now;
        }
    };
    slides(&view, cx, 130);
    let (made, line) = (places(cx), at(cx, "entry-working"));
    assert_eq!((made.1, made.2), (still.1, still.2));
    assert!(made.0.bottom() <= line.top());
    for order in 1..4 {
        assert_eq!(quiet(&view, cx), quietly(), "{order}");
        assert_eq!((places(cx), at(cx, "entry-working")), (made, line), "{order}");
        doing(&mut talk, order, true, "work");
        take(&view, talk.clone(), cx);
    }
    // A card of its waits on you: the card says so, and the line why it works still.
    let mut permission = kuvo::stand_in::redis_permission();
    permission["session"] = json!(BOT);
    view.update(cx, |view, cx| view.take_asks(serde_json::from_value(json!({ "asks": [permission] })).unwrap(), cx));
    cx.run_until_parked();
    assert!(shown(cx, "ask-card"));
    assert_eq!(quiet(&view, cx), quietly());
    view.update(cx, |view, cx| view.take_asks(Default::default(), cx));
    cx.run_until_parked();

    // Its computer goes offline, and comes back.
    let mut away = talk.clone();
    away.away = Some(serde_json::from_value(json!({ "computer": { "id": "cmp_mini", "name": "studio-mini" } })).unwrap());
    take(&view, away, cx);
    assert_eq!(view.read_with(cx, |view, cx| view.working_instead(cx).map(|(_, words)| words.to_string())), Some("studio-mini is offline".into()));
    take(&view, talk.clone(), cx);
    assert_eq!(quiet(&view, cx), quietly());

    hear(&mut talk, "session.execution.succeeded", json!({}));
    take(&view, talk, cx);
    // (It came just before that, so it stays its second first.)
    slides(&view, cx, 90);
    assert_eq!(quiet(&view, cx), None);
    assert_eq!(places(cx), still);
}

/// Where a line's face is, and where its words begin.
fn line_at(cx: &mut VisualTestContext) -> (Bounds<Pixels>, Pixels) {
    let words = bounds(cx, "working-why").unwrap_or_else(|| at(cx, "working-word"));
    (at(cx, "working-face"), words.left())
}

fn near(a: Pixels, b: f32) -> bool {
    (a - px(b)).abs() < px(0.6)
}

/// The face is as far under the bot's words as the usual line's is under your bubble, and either
/// line takes the other's place with nothing moving in any frame. The message's buttons stay where
/// they are, clear of it.
#[gpui::test]
fn its_line_stands_where_the_usual_one_does(cx: &mut TestAppContext) {
    for appearance in [Appearance::Light, Appearance::Dark] {
        let (mut talk, view, cx) = by_itself(cx);
        cx.update(|_, cx| Theme::set_appearance(appearance, cx));
        let copy = |cx: &mut VisualTestContext| at(cx, "message-copy-answer#1").top() - at(cx, "words-answer").bottom();
        let buttons = copy(cx);
        doing(&mut talk, 1, true, "work");
        take(&view, talk.clone(), cx);
        after(cx, 3_000);
        assert_eq!(quiet(&view, cx), quietly());
        let (line, composer) = (line_at(cx), at(cx, "composer-card"));
        // (A line of words has 2.5 clear under its letters: 34 between what's seen of them.)
        let under = line.0.top() - at(cx, "words-answer").bottom();
        assert!(near(under, 31.5), "{under:?}");
        assert!(near(composer.top() - line.0.bottom(), 46.), "{composer:?} {line:?}");
        assert_eq!((line.0.left(), line.1), (composer.left(), composer.left() + px(30.)));

        let rows = RowPositions::record(&view, cx);
        let words = at(cx, "words-answer").center();
        point(cx, words);
        rows.check(cx);
        assert_eq!(copy(cx), buttons);
        assert!(at(cx, "message-copy-answer#1").bottom() + px(3.) <= line.0.top());

        // It becomes yours with nothing new above it (you answered its card), and is its own again.
        for (next, says) in [(conversation(BOT, &two_turns()[..3], true), Some(None)), (talk.clone(), quietly())] {
            take(&view, next, cx);
            for frame in 0..40 {
                assert_eq!((quiet(&view, cx), line_at(cx)), (says.clone(), line), "frame {frame}");
                rows.check(cx);
                next_frame(cx);
            }
        }

        // You write.
        let composer = view.read_with(cx, |view, _| view.composer().clone());
        cx.update(|window, cx| window.focus(&gpui::Focusable::focus_handle(composer.read(cx), cx), cx));
        cx.simulate_input("How far is it?");
        cx.simulate_keystrokes("enter");
        for frame in 0..120 {
            assert_eq!((quiet(&view, cx), line_at(cx)), (Some(None), line), "frame {frame}");
            next_frame(cx);
        }
    }
}

/// In a narrow window a long reason is cut at the line's end, which stands as it does anywhere.
#[gpui::test]
fn a_long_reason_in_a_narrow_window(cx: &mut TestAppContext) {
    let (view, cx) = open(BOT, &two_turns()[..3], false, cx);
    cx.simulate_resize(size(px(440.), px(700.)));
    cx.run_until_parked();
    let mut talk = conversation(BOT, &two_turns()[..3], false);
    hear(&mut talk, "session.execution.started", json!({ "turn": "t1", "unasked": true, "why": "Reading the report from “Move every settings page onto the new theme”" }));
    doing(&mut talk, 1, true, "work");
    take(&view, talk, cx);
    after(cx, 3_000);
    let (line, composer, row) = (line_at(cx), at(cx, "composer-card"), at(cx, "working-row"));
    assert_eq!((line.0.left(), line.1), (composer.left(), composer.left() + px(30.)));
    assert!(near(line.0.top() - at(cx, "words-answer").bottom(), 31.5));
    assert!(near(composer.top() - line.0.bottom(), 46.));
    assert!(at(cx, "working-why").right() <= row.right() && row.right() <= composer.right());
}

/// Under something without buttons, a group chat's line, it stands as the usual line would.
#[gpui::test]
fn its_line_under_a_row_without_buttons(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.list_group_chats(&[("group_chat_price", "Pricing", json!({ "state": "resting", "status": "", "end": "decided" }))]);
    let mut all = two_turns()[..3].to_vec();
    all.extend([groups_turn("price", 60_000., "group_chat_price", "Pricing"), said_with("priced", 59_000., json!([words("I gave my view.")])), over("over3", 58_000.)]);
    let (view, cx) = opened_with(stand_in, BOT, &all, false, true, cx);
    let still = at(cx, "words-answer");
    let mut talk = conversation(BOT, &all, false);
    hear(&mut talk, "session.execution.started", json!({ "turn": "t1", "unasked": true, "why": WHY }));
    take(&view, talk.clone(), cx);
    after(cx, 3_000);
    assert_eq!(quiet(&view, cx), quietly());
    let (line, group, composer) = (line_at(cx), at(cx, "group-group_chat_price:keyA"), at(cx, "composer-card"));
    assert!(near(line.0.top() - group.bottom(), 22.), "{group:?} {line:?}");
    assert!(near(composer.top() - line.0.bottom(), 46.));
    hear(&mut talk, "session.execution.succeeded", json!({}));
    take(&view, talk, cx);
    after(cx, 1_000);
    for _ in 0..30 { next_frame(cx); }
    assert_eq!((quiet(&view, cx), at(cx, "words-answer")), (None, still));
}

/// With nothing said in its chat yet, the page that says who it is stays, and the line comes under it.
#[gpui::test]
fn its_line_in_a_chat_without_messages(cx: &mut TestAppContext) {
    let (view, cx) = open(BOT, &[], false, cx);
    let (page, name) = (at(cx, "conversation-empty"), at(cx, "conversation-empty-words"));
    let mut talk = conversation(BOT, &[], false);
    hear(&mut talk, "session.execution.started", json!({ "turn": "t1", "unasked": true, "why": WHY }));
    take(&view, talk.clone(), cx);
    let mut seen = 0;
    for frame in 0..260 {
        if frame == 180 {
            hear(&mut talk, "session.execution.succeeded", json!({}));
            take(&view, talk.clone(), cx);
        }
        next_frame(cx);
        assert_eq!((at(cx, "conversation-empty"), at(cx, "conversation-empty-words")), (page, name), "frame {frame}");
        if let Some(says) = quiet(&view, cx) {
            seen += 1;
            assert_eq!(says.as_deref(), Some(WHY));
            let (line, composer) = (line_at(cx), at(cx, "composer-card"));
            assert!(near(composer.top() - line.0.bottom(), 46.) && line.0.left() == composer.left());
        }
    }
    assert!(seen > 30, "{seen}");
    assert_eq!(quiet(&view, cx), None);
}

/// A turn of a second or so is never seen. One that ends just after its line came keeps it for long
/// enough to be read, and one that follows it goes on in it.
#[gpui::test]
fn its_line_never_flashes(cx: &mut TestAppContext) {
    let (mut talk, view, cx) = by_itself(cx);
    let turn = |talk: &mut Conversation, id: &str| hear(talk, "session.execution.started", json!({ "turn": id, "unasked": true, "why": WHY }));
    let ends = |talk: &mut Conversation| hear(talk, "session.execution.succeeded", json!({}));
    take(&view, talk.clone(), cx);
    after(cx, 1_900);
    assert_eq!(quiet(&view, cx), None);
    ends(&mut talk);
    take(&view, talk.clone(), cx);
    after(cx, 5_000);
    assert_eq!(quiet(&view, cx), None, "a short turn");

    turn(&mut talk, "t2");
    take(&view, talk.clone(), cx);
    after(cx, 1_990);
    assert_eq!(quiet(&view, cx), None, "each waits anew");
    after(cx, 10);
    let line = (quiet(&view, cx), at(cx, "entry-working"));
    assert_eq!(line.0, quietly());
    after(cx, 100);
    ends(&mut talk);
    take(&view, talk.clone(), cx);
    after(cx, 890);
    assert_eq!((quiet(&view, cx), at(cx, "entry-working")), line, "still there to be read");
    let words = at(cx, "words-answer");
    after(cx, 10);
    assert_eq!(quiet(&view, cx), None, "and then gone");
    assert_eq!(at(cx, "words-answer"), words, "its room closes from what it was");

    turn(&mut talk, "t3");
    take(&view, talk.clone(), cx);
    after(cx, 5_000);
    ends(&mut talk);
    take(&view, talk.clone(), cx);
    after(cx, 300);
    assert_eq!((quiet(&view, cx), at(cx, "entry-working")), line);
    turn(&mut talk, "t4");
    take(&view, talk.clone(), cx);
    after(cx, 300);
    assert_eq!((quiet(&view, cx), at(cx, "entry-working")), line, "the next goes on in it");
    ends(&mut talk);
    take(&view, talk, cx);
    after(cx, 390);
    assert_eq!(quiet(&view, cx), quietly());
    after(cx, 10);
    assert_eq!(quiet(&view, cx), None);
}

/// Its chat opened while it's at work by itself says so from the start, why where its computer
/// knows; a box from before says nothing of whose the turn is, and its line is the usual one.
#[gpui::test]
fn opened_while_at_work_by_itself(cx: &mut TestAppContext) {
    for (unasked, why, says) in [(true, Some(WHY), quietly()), (true, None, Some(Some("Working on its own".to_owned()))), (false, None, Some(None))] {
        let (view, cx) = open(BOT, &two_turns()[..3], true, cx);
        let mut read = Conversation::new(BOT, Where::Agents);
        let mut activity = json!({ "phase": "running", "mark": "make", "title": "Reading", "order": 5, "line": { "verb": "Reading", "running": true } });
        if unasked { activity["unasked"] = json!(true); }
        if let Some(why) = why { activity["why"] = json!(why); }
        let run: kuvo_box::messages::Run = serde_json::from_value(json!({ "running": true, "turn": "t1", "activity": activity })).unwrap();
        read.catch_up(two_turns()[..3].iter().rev().map(|row| serde_json::from_value(row.clone()).unwrap()).collect(), None, &[], Some(run));
        take(&view, read, cx);
        assert_eq!(quiet(&view, cx), says);
    }
}

fn next_frame(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(std::time::Duration::from_millis(16));
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
}

/// Compare all drawn rows, including any that enter or leave the viewport.
struct RowPositions(Vec<(&'static str, Option<Bounds<Pixels>>)>);

impl RowPositions {
    fn record(view: &Entity<ConversationView>, cx: &mut VisualTestContext) -> Self {
        let keys = view.read_with(cx, |view, _| view.entries().iter().map(|row| format!("entry-{}", row.key())).collect::<Vec<_>>());
        Self(keys.into_iter().map(|key| {
            let selector: &'static str = Box::leak(key.into_boxed_str());
            (selector, cx.debug_bounds(selector))
        }).collect())
    }

    #[track_caller]
    fn check(&self, cx: &mut VisualTestContext) {
        for (key, before) in &self.0 {
            assert_eq!(cx.debug_bounds(key), *before, "{key} moved");
        }
    }
}

fn point(cx: &mut VisualTestContext, position: gpui::Point<Pixels>) {
    cx.simulate_mouse_move(position, None, Modifiers::default());
    cx.run_until_parked();
}

fn point_at_each_row(view: &Entity<ConversationView>, cx: &mut VisualTestContext) {
    let away = at(cx, "composer-card").center();
    point(cx, away);
    let rows = RowPositions::record(view, cx);
    let top = view.read_with(cx, |view, _| view.list().list_state().viewport_bounds().top());
    let bottom = at(cx, "composer-stack").top();
    let mut visited = 0;
    for (_, row) in &rows.0 {
        let Some(row) = row.filter(|row| row.center().y > top && row.center().y < bottom) else { continue };
        point(cx, row.center());
        rows.check(cx);
        point(cx, away);
        rows.check(cx);
        visited += 1;
    }
    assert!(visited > 1);
}

/// Enough turns that the list follows its end, including when the message box is one line.
fn pointing(session: &str, cx: &mut TestAppContext) {
    use futures::{FutureExt as _, StreamExt as _};
    // Count redraws from the chat without the bot faces animating on their own.
    cx.update(|cx| cx.set_reduce_motion(true));
    let mut messages = Vec::new();
    for i in 0..10 {
        let age = (10 - i) as f64 * 60_000.;
        messages.extend([
            you(&format!("question-{i}"), age),
            said_with(&format!("answer-{i}"), age - 1000., json!([words("The build passed.")])),
            over(&format!("over-{i}"), age - 2000.),
        ]);
    }
    let (view, cx) = open(session, &messages, false, cx);
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    let list = view.read_with(cx, |view, _| view.list().clone());
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    let suggest = |cx: &mut VisualTestContext, text: Option<&str>| {
        let offer = text.map(|text| kuvo_box::suggestion::Suggestion { id: "answer-9".into(), text: text.into() });
        composer.update(cx, |composer, cx| composer.set_suggestion(offer, cx));
        cx.run_until_parked();
        at(cx, "composer-field").size.height
    };
    let rows = RowPositions::record(&view, cx);
    let one = at(cx, "composer-field").size.height;
    assert_eq!(suggest(cx, Some("Run the tests.")), one);
    rows.check(cx);
    point_at_each_row(&view, cx);
    let pair = "Check the release notes.\nThen run the tests.";
    let two = suggest(cx, Some(pair));
    assert!(two > one + px(10.));
    rows.check(cx);
    let five = "Check the release notes.\nThen run the tests.\nOn desktop.\nAnd mobile.\nReport back.";
    assert_eq!(suggest(cx, Some(five)), two);
    rows.check(cx);
    assert_eq!(suggest(cx, None), one);
    rows.check(cx);
    assert_eq!(suggest(cx, Some(pair)), two);
    rows.check(cx);
    let away = at(cx, "composer-card").center();
    let words = at(cx, "words-answer-9");
    point(cx, words.center());
    rows.check(cx);
    let stack = at(cx, "composer-stack");
    for button in ["message-copy-answer-9", "message-quote-answer-9"] {
        let bounds = at(cx, button);
        assert!(bounds.bottom() <= stack.top(), "{button} clear of the composer: {bounds:?} {stack:?}");
        point(cx, bounds.center());
        rows.check(cx);
    }
    point(cx, away);
    rows.check(cx);

    // A stationary pointer near the edge used to cross the row boundary on every frame.
    let mut y = words.center().y;
    while y <= stack.top() {
        point(cx, gpui::point(words.center().x, y));
        let mut changed = cx.notifications(&view);
        for _ in 0..20 {
            next_frame(cx);
            cx.update(|window, cx| window.draw(cx).clear(cx));
            rows.check(cx);
        }
        assert!(changed.next().now_or_never().is_none(), "the chat kept redrawing at {y:?}");
        y += px(1.);
    }
    {
        // In either chat the actions stay in the tab order without the pointer.
        point(cx, away);
        cx.update(|window, cx| window.focus(&gpui::Focusable::focus_handle(field.read(cx), cx), cx));
        for key in ["shift-tab", "shift-tab", "enter"] {
            cx.simulate_keystrokes(key);
            cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse(key).unwrap() });
            cx.run_until_parked();
            rows.check(cx);
        }
        assert_eq!(view.read_with(cx, |view, _| view.copied_row()).as_deref(), Some("answer-9"));
    }
    point_at_each_row(&view, cx);
    list.scroll_by(px(-240.));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(!list.is_following());
    point_at_each_row(&view, cx);
    let reading = RowPositions::record(&view, cx);
    assert_eq!(suggest(cx, Some(five)), two);
    reading.check(cx);
    assert_eq!(suggest(cx, None), one);
    reading.check(cx);
    list.jump_to_latest();
    assert_eq!(suggest(cx, Some(five)), two);
    point_at_each_row(&view, cx);
    assert_eq!(suggest(cx, None), one);
    point_at_each_row(&view, cx);

    let wrap = "Check the release notes and run the final tests before we ship.";
    assert_eq!(suggest(cx, Some(wrap)), one);
    cx.simulate_resize(size(px(650.), px(900.)));
    cx.run_until_parked();
    assert_eq!(at(cx, "composer-field").size.height, two);
    cx.update(|_, cx| kuvo_ui::TextSize::set(kuvo_ui::TextSize::Larger, cx));
    cx.run_until_parked();
    let narrow = RowPositions::record(&view, cx);
    let tall = suggest(cx, Some("One\nTwo"));
    assert!(tall > two);
    narrow.check(cx);
    assert_eq!(suggest(cx, Some(&wrap.repeat(4))), tall);
    narrow.check(cx);
    suggest(cx, None);
    narrow.check(cx);
    cx.update(|_, cx| kuvo_ui::TextSize::set(kuvo_ui::TextSize::Default, cx));
    suggest(cx, Some(wrap));
    point_at_each_row(&view, cx);
    let last = at(cx, "words-answer-9");
    point(cx, last.center());
    click(cx, "message-copy-answer-9");
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("The build passed."));
    click(cx, "message-quote-answer-9");
    assert_eq!(composer.read_with(cx, |composer, _| composer.quotes().len()), 1);
    composer.update(cx, |composer, cx| composer.unquote_all(cx));
    cx.simulate_resize(size(px(1080.), px(900.)));
    suggest(cx, None);
    field.update(cx, |field, cx| field.set_text("One\nTwo\nThree\nFour\nFive", cx));
    cx.run_until_parked();
    point_at_each_row(&view, cx);
    let file = tempfile::NamedTempFile::new().unwrap();
    composer.update(cx, |composer, cx| composer.attach([file.path().to_owned()], cx));
    cx.run_until_parked();
    assert!(shown(cx, "attachments"));
    point_at_each_row(&view, cx);

    messages.push(you("again", 500.));
    take(&view, conversation(session, &messages, true), cx);
    assert!(shown(cx, "entry-working"));
    point_at_each_row(&view, cx);
    let queue = json!({"paused": false, "bar": {"idle": {}, "running": {}}, "items": [{"id":"wake", "words":"Watch the build", "delivery":"steer", "on":"engine", "shownIn":"composer", "held":true}]});
    view.update(cx, |view, cx| view.take_queue(serde_json::from_value(queue).unwrap(), cx));
    cx.run_until_parked();
    assert!(shown(cx, "queued-wake"));
    point_at_each_row(&view, cx);
    let mut permission = kuvo::stand_in::redis_permission();
    permission["session"] = json!(session);
    view.update(cx, |view, cx| view.take_asks(serde_json::from_value(json!({ "asks": [permission] })).unwrap(), cx));
    cx.run_until_parked();
    // An ask that arrives while typing is folded until Shift-Tab opens it.
    cx.update(|window, cx| window.focus(&gpui::Focusable::focus_handle(field.read(cx), cx), cx));
    cx.simulate_keystrokes("shift-tab");
    cx.run_until_parked();
    assert!(shown(cx, "ask-card"));
    point_at_each_row(&view, cx);
}

#[gpui::test]
fn pointing_at_a_bots_messages_keeps_the_chat_still(cx: &mut TestAppContext) {
    pointing(BOT, cx);
}

#[gpui::test]
fn pointing_at_a_sessions_messages_keeps_the_chat_still(cx: &mut TestAppContext) {
    pointing(SESSION, cx);
}

/// You write while it's at work by itself, before its line has come or after: from the frame your
/// message is in, the usual line is right under it and stays there, through what was said just before
/// and still comes, up to its answer.
#[gpui::test]
fn every_frame_as_its_own_turn_becomes_yours(cx: &mut TestAppContext) {
    for waited in [500, 2_500] {
        let (mut talk, view, cx) = by_itself(cx);
        doing(&mut talk, 1, true, "work");
        take(&view, talk.clone(), cx);
        after(cx, waited);
        assert_eq!(quiet(&view, cx), (waited > 2_000).then(quietly).flatten());

        hear(&mut talk, "session.inbox.delivered", json!({ "inboxID": "again", "unasked": false, "message": you("again", 500.) }));
        take(&view, talk.clone(), cx);
        let places = |cx: &mut VisualTestContext| (at(cx, "entry-again"), at(cx, "working-row"));
        let still = places(cx);
        assert!(still.0.bottom() <= still.1.top());
        for frame in 0..200 {
            // (Said before your message came, and heard after it.)
            if frame == 3 { doing(&mut talk, 2, true, "work"); }
            if frame == 9 { doing(&mut talk, 3, false, "work"); }
            if frame < 30 { take(&view, talk.clone(), cx); }
            next_frame(cx);
            assert_eq!((places(cx), quiet(&view, cx)), (still, Some(None)), "frame {frame}");
        }
        // Its next turn, by itself again, is quiet again.
        hear(&mut talk, "session.execution.succeeded", json!({}));
        take(&view, talk.clone(), cx);
        assert_eq!(quiet(&view, cx), None, "yours is over at once");
        hear(&mut talk, "session.execution.started", json!({ "turn": "t2", "unasked": true, "why": WHY }));
        take(&view, talk, cx);
        assert_eq!(quiet(&view, cx), None);
        after(cx, 2_000);
        assert_eq!(quiet(&view, cx), quietly());
    }
}

/// Sent from here, your message has the usual line under it at once, before the bot has read it, and
/// in no frame is there none, two, or one that moves.
#[gpui::test]
fn what_you_send_brings_its_line_at_once(cx: &mut TestAppContext) {
    for waited in [500, 2_500] {
        let (mut talk, view, cx) = by_itself(cx);
        doing(&mut talk, 1, true, "work");
        take(&view, talk.clone(), cx);
        after(cx, waited);
        let composer = view.read_with(cx, |view, _| view.composer().clone());
        cx.update(|window, cx| window.focus(&gpui::Focusable::focus_handle(composer.read(cx), cx), cx));
        cx.simulate_input("How far is it?");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let sent = view.read_with(cx, |view, _| view.entries().iter().any(|entry| matches!(entry, Entry::Outgoing { failed: None, .. })));
        assert!(sent);
        // (Your words fly up from the message box first.)
        after(cx, 1_000);
        let still = at(cx, "working-row");
        for frame in 0..150 {
            if frame == 20 { doing(&mut talk, 2, true, "work"); take(&view, talk.clone(), cx); }
            next_frame(cx);
            assert_eq!((quiet(&view, cx), at(cx, "working-row")), (Some(None), still), "frame {frame}");
        }
    }
}

#[gpui::test]
fn while_it_works_there_is_one_line_with_its_face_and_nothing_to_open(cx: &mut TestAppContext) {
    let mut messages = two_turns();
    let working = json!({ "type": "assistant", "id": "now", "time": { "created": NOW - 1_000. }, "agent": "build", "content": [ran("first"), words("The box half is in."), ran("second")] });
    messages.extend([you("again", 2_000.), working]);
    let (view, cx) = open(BOT, &messages, true, cx);
    assert!(shown(cx, "entry-working"));
    assert!(!shown(cx, "steps-now") && !shown(cx, "tool-now:0") && !shown(cx, "tool-now:2"), "no count and no steps");
    assert_eq!(faces(&view, cx), ["answer#1", "report#1", "now#1"], "what it said so far is a message already");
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

    // The reply comes: the line is gone, and what it said before stays.
    let last = messages.len() - 1;
    messages[last] = said_with("now", 1_000., json!([ran("first"), words("The box half is in."), ran("second"), words("And so is the page.")]));
    messages.push(over("over3", 500.));
    take(&view, conversation(BOT, &messages, false), cx);
    assert!(!shown(cx, "entry-working") && !shown(cx, "steps-now"));
    assert_eq!(faces(&view, cx), ["answer#1", "report#1", "now#1", "now#3"]);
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
    let key = faces(&view, cx).pop().unwrap();
    assert!(at(cx, &format!("message-time-{key}")).top() > at(cx, "words-now").bottom());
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
        "metadata": { "kuvo": { "person": false, "note": { "from": "Group Chat", "line": name }, "groupTurn": { "groupChat": { "host": "keyA", "id": chat }, "name": name, "kind": "plan" } } } })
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
        "metadata": { "kuvo": { "person": false, "note": { "from": "Group Chat", "line": "Beta" }, "groupResult": { "groupChat": { "host": "keyA", "id": "group_chat_beta" }, "result": "r" } } } });
    let (view, cx) = open(BOT, &[you("you", 90_000.), groups_turn("beta", 80_000., "group_chat_beta", "Beta"), over("over1", 79_000.), result, said_with("told", 50_000., json!([words("We ship on Friday.")])), over("over2", 49_000.)], false, cx);
    assert_eq!(faces(&view, cx), ["told"]);
    assert!(!shown(cx, "letter-result-0-line"));
}

/// A turn as busy as they get: short words between its steps, pictures with and without words, and
/// the answer. Each is a message, with its own time, while it works and after; every word stays.
fn busy() -> Vec<Value> {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(320, 200).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let png = base64::engine::general_purpose::STANDARD.encode(png.into_inner());
    let picture = |id: &str| json!({ "type": "tool", "id": id, "name": "generate_image", "state": { "status": "completed", "input": { "prompt": "The page" },
        "content": [{ "type": "file", "mime": "image/png", "uri": format!("data:image/png;base64,{png}"), "name": "page.png" }] } });
    vec![
        you("you", 1_500_000.),
        said_with("drafts", 1_400_000., json!([picture("p1")])),
        said_with("verdict", 1_200_000., json!([words("The verdict is in: yes."), ran("read")])),
        said_with("out", 1_000_000., json!([words("It goes out now."), ran("push")])),
        said_with("light", 700_000., json!([picture("p2")])),
        said_with("answer", 690_000., json!([words("Right, none of those lines come back.")])),
        over("over", 680_000.),
    ]
}

#[gpui::test]
fn everything_it_wrote_apart_is_a_message_with_its_time(cx: &mut TestAppContext) {
    let all = busy();
    let (view, cx) = open(BOT, &all[..4], true, cx);
    assert_eq!(faces(&view, cx), ["drafts", "verdict", "out"], "while it works");
    assert!(shown(cx, "message-time-drafts") && !shown(cx, "message-copy-drafts"), "a picture on its own");
    let line = at(cx, "entry-working");
    assert!(at(cx, "words-out").bottom() + px(20.) <= line.top() + px(1.), "the line of what it's doing is under the last");

    take(&view, conversation(BOT, &all, false), cx);
    assert_eq!(faces(&view, cx), ["drafts", "verdict", "out", "light"], "and after");
    let apart = |cx: &mut VisualTestContext, words: &str, next: &str| at(cx, &format!("face-{next}")).center().y - px(11.) - at(cx, words).bottom();
    for (one, next) in [("words-verdict", "out"), ("words-out", "light")] {
        assert!((apart(cx, one, next) - px(32.)).abs() <= px(1.), "{one}: {:?}", apart(cx, one, next));
    }
    assert!(shown(cx, "message-time-answer") && !shown(cx, "message-time-light"), "one time, under the words");
    assert!(!shown(cx, "face-answer") && at(cx, "words-answer").top() > at(cx, "face-light").bottom(), "pictures and their words are one");

    // Copy is of the one message.
    let row = at(cx, "words-out").center();
    cx.simulate_mouse_move(row, None, Modifiers::default());
    cx.run_until_parked();
    click(cx, "message-copy-out");
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("It goes out now."));
    let last = at(cx, "words-answer").center();
    cx.simulate_mouse_move(last, None, Modifiers::default());
    cx.run_until_parked();
    click(cx, "message-copy-answer");
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("Right, none of those lines come back."), "not the whole turn");
}

/// What it says comes under what it said, which stays where it is.
#[gpui::test]
fn what_it_said_stays_as_its_next_words_come(cx: &mut TestAppContext) {
    let mut all = vec![you("you", 90_000.), said_with("on", 80_000., json!([words("I'm looking at the first one."), ran("check")]))];
    all[1]["finish"] = json!("tool-calls");
    let (view, cx) = open(BOT, &all, true, cx);
    view.update(cx, |view, cx| {
        let mut live = conversation(BOT, &all, true);
        live.apply(&json!({ "type": "session.step.started", "data": { "sessionID": BOT, "assistantMessageID": "answer", "started": NOW } }));
        // (As a computer with an earlier version says it.)
        live.apply(&json!({ "type": "session.text.started", "data": { "sessionID": BOT, "assistantMessageID": "answer", "ordinal": 0, "folded": { "on": [0] } } }));
        live.apply(&json!({ "type": "session.text.delta", "data": { "sessionID": BOT, "assistantMessageID": "answer", "ordinal": 0, "delta": "Half" } }));
        view.take(ConversationUpdate::Conversation(live), cx);
    });
    cx.run_until_parked();
    assert_eq!(faces(&view, cx), ["on", "answer"]);
    assert!(shown(cx, "message-time-answer"));
    assert!(shown(cx, "message-copy-on") && !shown(cx, "message-copy-answer"), "one that's still coming can't be copied");
    let gap = at(cx, "face-answer").center().y - px(11.) - at(cx, "words-on").bottom();
    assert!((gap - px(32.)).abs() <= px(1.), "{gap:?}");
}

/// One from another day says so, and in a narrow window it keeps to its line.
#[gpui::test]
fn a_message_from_another_day_says_so(cx: &mut TestAppContext) {
    const DAY: f64 = 86_400_000.;
    let (view, cx) = open(BOT, &[you("you", DAY + 90_000.), said_with("answer", DAY, json!([words("Halfway.")])), over("over1", DAY - 1_000.), said_with("report", 1_000., json!([words("Done.")])), over("over2", 500.)], false, cx);
    assert_eq!(faces(&view, cx), ["answer", "report"]);
    let (before, today) = (at(cx, "message-time-answer"), at(cx, "message-time-report"));
    assert!(before.size.width > today.size.width * 2., "Yesterday at …: {before:?}, {today:?}");
    cx.simulate_resize(size(px(420.), px(700.)));
    cx.run_until_parked();
    let narrow = at(cx, "message-time-answer");
    assert_eq!(narrow.size.height, before.size.height);
    assert!(narrow.top() > at(cx, "words-answer").bottom());
    assert!(narrow.right() <= at(cx, "entry-answer").right());
}

/// Held with nothing in it but what others told it, the queue says so on one line, with Resume.
#[gpui::test]
fn a_held_queue_with_nothing_of_yours_says_so(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.pause_queue(BOT, true);
    stand_in.queue_line(BOT, Some("Queue paused"));
    let (_view, cx) = opened_with(stand_in.clone(), BOT, &two_turns(), false, true, cx);
    let (says, resume) = (at(cx, "queue-says"), at(cx, "queue-resume"));
    assert!((says.center().y - resume.center().y).abs() <= px(1.) && says.right() < resume.left());
    assert!(!shown(cx, "queue-line"), "once");
    click(cx, "queue-resume");
    assert_eq!(stand_in.seen_at("POST", &format!("kuvo/sessions/{BOT}/queue/resume")).len(), 1);
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Reading {
    Job,
    Middle,
    Paragraph,
    End,
}

fn watch_width(session: &str, reading: Reading, cx: &mut TestAppContext) {
    use kuvo::panel::Kind;
    let end = reading == Reading::End;
    let long = "The reports include where the problem first appeared and how to check it. Try this in a wide window and again in a narrow one. ".repeat(9);
    let change = kuvo::stand_in::proposals::job_line("prp_job", ("bot_mira", "Mira"), "Job changed", Some("Send a short summary"), NOW - 60_000., &[("Send a ", "full", "short", " summary.")]);
    let mut messages = vec![
        you("first", 100_000.),
        said_with("earlier", 95_000., json!([words(&long)])), over("done", 90_000.),
        you("question", 80_000.),
        said_with("above", 70_000., json!([words(&long)])),
        said_with("change", 60_000., json!([{ "type":"tool", "id":"job", "name":"kuvo_set_job",
            "state":{ "status":"completed", "input":{}, "content":[words("ok")] }, "changed":[change] }])),
    ];
    if !end {
        messages.push(said_with("below", 50_000., json!([words(&long.repeat(5))])));
    }
    if reading == Reading::Paragraph {
        messages[4] = said_with("above", 70_000., json!([words(&long.repeat(5))]));
    }
    let (view, cx) = open(session, &messages, true, cx);
    let workspace = cx.update(|window, _| window.root::<Workspace>().flatten().unwrap());
    let (list, text) = view.read_with(cx, |view, _| (view.list().clone(), view.selection().clone()));
    if !end {
        let above = view.read_with(cx, |view, _| view.entries().iter().position(|e| e.key() == "above").unwrap());
        let offset = match reading {
            Reading::Paragraph => px(580.),
            Reading::Middle => px(100.),
            _ => px(44.),
        };
        list.list_state().scroll_to(gpui::ListOffset { item_ix: above, offset_in_item: offset });
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
    }
    let viewport = list.list_state().viewport_bounds();
    let spot = matches!(reading, Reading::Paragraph | Reading::Middle).then(|| {
        let mut at = text.spot_at(gpui::point(viewport.left(), viewport.top() + px(0.5))).unwrap();
        assert_eq!(at.unit.row.as_ref(), "above");
        assert!(at.offset > if reading == Reading::Paragraph { 500 } else { 20 });
        // Just inside the word, away from the boundary shared by two lines.
        at.offset += 1;
        at
    });
    let position = |cx: &mut VisualTestContext| {
        assert_eq!(list.is_following(), end);
        match &spot {
            Some(at) => text.point_for(&at.unit, at.offset).unwrap().y,
            None if end => at(cx, "working-row").top(),
            None => at(cx, "changed-prp_job").top(),
        }
    };
    let before = position(cx);
    let check = |cx: &mut VisualTestContext, stage: &str, frame: usize| {
        cx.run_until_parked();
        for next in [false, true] {
            if next {
                cx.executor().advance_clock(std::time::Duration::from_millis(16));
                cx.update(|window, cx| window.simulate_next_frame(cx));
                cx.run_until_parked();
            }
            let y = position(cx);
            assert!((y - before).abs() <= px(1.), "{session} {reading:?}, {stage} {frame}: {before:?} to {y:?}");
        }
    };
    if reading == Reading::Paragraph {
        workspace.update_in(cx, |workspace, window, cx| workspace.preview_file("/project/README.md", window, cx));
    } else if reading == Reading::Middle {
        workspace.update(cx, |workspace, cx| workspace.show_panel(Kind::New, cx));
    } else {
        click(cx, "changed-prp_job");
        assert!(shown(cx, "job-text"));
    }
    check(cx, "open", 0);
    assert!(list.list_state().viewport_bounds().size.width < viewport.size.width);
    workspace.update(cx, |workspace, cx| workspace.start_resize(px(600.), cx));
    for (frame, i) in (1..=20).chain((0..20).rev()).enumerate() {
        workspace.update(cx, |workspace, cx| workspace.resize_to(px(600. + i as f32 * 8.), px(1080.), cx));
        if frame == 12 {
            messages.push(said_with("later", 40_000., json!([words(&long)])));
            take(&view, conversation(session, &messages, true), cx);
        }
        check(cx, "drag", frame);
    }
    workspace.update(cx, |workspace, cx| workspace.end_resize(cx));
    for (frame, i) in (1..=20).chain((0..20).rev()).enumerate() {
        cx.simulate_resize(size(px(1080. + i as f32 * 12.), px(900.)));
        check(cx, "resize", frame);
    }
    for frame in 0..3 {
        workspace.update(cx, |workspace, cx| workspace.toggle_panel(cx));
        check(cx, "toggle", frame);
    }
}

#[gpui::test]
fn every_frame_opening_a_job_in_bot_history(cx: &mut TestAppContext) {
    watch_width(BOT, Reading::Job, cx);
}

#[gpui::test]
fn every_frame_opening_a_job_in_session_history(cx: &mut TestAppContext) {
    watch_width(SESSION, Reading::Job, cx);
}

#[gpui::test]
fn every_frame_opening_a_job_at_the_end_of_a_bot_chat(cx: &mut TestAppContext) {
    watch_width(BOT, Reading::End, cx);
}

#[gpui::test]
fn every_frame_opening_a_job_at_the_end_of_a_session(cx: &mut TestAppContext) {
    watch_width(SESSION, Reading::End, cx);
}

#[gpui::test]
fn every_frame_opening_a_tab_in_bot_history(cx: &mut TestAppContext) {
    watch_width(BOT, Reading::Middle, cx);
}

#[gpui::test]
fn every_frame_opening_a_tab_in_session_history(cx: &mut TestAppContext) {
    watch_width(SESSION, Reading::Middle, cx);
}

#[gpui::test]
fn every_frame_reading_a_paragraph_in_a_bot_chat(cx: &mut TestAppContext) {
    watch_width(BOT, Reading::Paragraph, cx);
}

#[gpui::test]
fn every_frame_reading_a_paragraph_in_a_session(cx: &mut TestAppContext) {
    watch_width(SESSION, Reading::Paragraph, cx);
}
