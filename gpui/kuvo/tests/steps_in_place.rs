//! What the agent did, in a session: each step stands between its words where it happened, while it
//! works, once it's done and in an old conversation. What you press or read stays where it is as
//! more comes, wherever you are in the chat. Against the stand-in box; presses go through the window.

use gpui::{Bounds, Entity, Modifiers, Pixels, Point, TestAppContext, VisualTestContext, px, size};
use kuvo::conversation::ConversationView;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo::yours::ReadAt;
use kuvo_box::messages::Message;
use kuvo_box::{BoxClient, Conversation, ConversationUpdate, Where};
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const SESSION: &str = "ses_dark";

fn asked(id: &str, at: f64) -> Value {
    json!({ "type": "user", "id": id, "time": { "created": NOW - at }, "text": "Check the release." })
}

fn step(id: &str, at: f64, finish: &str, content: Value) -> Value {
    json!({ "type": "assistant", "id": id, "time": { "created": NOW - at, "completed": NOW - at + 1.0 }, "agent": "build", "finish": finish, "content": content })
}

fn said(id: &str, at: f64, paragraphs: usize) -> Value {
    let text = (0..paragraphs).map(|n| format!("Paragraph {n} of what it found in the release notes.")).collect::<Vec<_>>().join("\n\n");
    step(id, at, "stop", json!([{ "type": "text", "text": text }]))
}

fn command(id: &str, status: &str) -> Value {
    let printed = (0..8).map(|n| format!("{id}: line {n}")).collect::<Vec<_>>().join("\n");
    json!({ "type": "tool", "id": id, "name": "shell", "state": { "status": status, "input": { "command": format!("make {id}") }, "content": [{ "type": "text", "text": printed }] } })
}

/// Commands `from..to`, each a step of its own.
fn did(from: usize, to: usize) -> Vec<Value> {
    (from..to).map(|n| step(&format!("did{n}"), 80_000.0 - n as f64, "tool-calls", json!([command(&format!("check-{n}"), "completed")]))).collect()
}

/// A turn of `steps` commands and a reply `reply` paragraphs long.
fn turn(steps: usize, reply: usize) -> Vec<Value> {
    [vec![asked("ask", 90_000.0)], did(0, steps), vec![said("reply", 50_000.0, reply)]].concat()
}

/// It, then another question and its answer.
fn and_then(mut messages: Vec<Value>) -> Vec<Value> {
    messages.extend([asked("next", 40_000.0), said("later", 30_000.0, 12)]);
    messages
}

fn conversation(messages: &[Value], running: bool, earlier: Option<&str>) -> Conversation {
    let mut conversation = Conversation::new(SESSION, Where::Engine);
    conversation.working_title = Some("Working…".into());
    let newest_first: Vec<Message> = messages.iter().rev().map(|message| serde_json::from_value(message.clone()).unwrap()).collect();
    conversation.catch_up(newest_first, earlier.map(str::to_owned), &[], Some(running));
    if running {
        // (Its computer says what it's doing.)
        let line = json!({ "step": "x", "verb": "Running", "object": "the checks", "running": true, "look": "work" });
        conversation.apply(&json!({ "type": "session.activity.updated", "data": { "sessionID": SESSION, "assistantMessageID": messages.last().unwrap()["id"],
            "activity": { "phase": "running", "mark": "make", "title": "Running the checks", "order": 1, "line": line } } }));
    }
    conversation
}

fn take(view: &Entity<ConversationView>, conversation: Conversation, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation), cx));
    cx.run_until_parked();
}

fn open(shown: Conversation, cx: &mut TestAppContext) -> (Entity<ConversationView>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(StandIn::at(Replies::Never, NOW));
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1080.), px(800.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_read_at_once(SESSION, window, cx);
    });
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    take(&view, shown, cx);
    (view, cx)
}

fn scroll(view: &Entity<ConversationView>, by: f32, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        view.list().scroll_by(px(by));
        cx.notify();
    });
    cx.run_until_parked();
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn at(cx: &mut VisualTestContext, selector: &str) -> Bounds<Pixels> {
    bounds(cx, selector).unwrap_or_else(|| panic!("{selector} is not drawn"))
}

fn press(at: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
}

fn following(view: &Entity<ConversationView>, cx: &mut VisualTestContext) -> bool {
    view.read_with(cx, |view, _| view.list().is_following())
}

/// Which of commands `0..of` have a row drawn.
fn listed(of: usize, cx: &mut VisualTestContext) -> Vec<usize> {
    (0..of).filter(|n| bounds(cx, &format!("tool-did{n}:0")).is_some()).collect()
}

/// Rows, each under the one before.
fn in_order(rows: &[&str], cx: &mut VisualTestContext) {
    let places: Vec<_> = rows.iter().map(|row| at(cx, row)).collect();
    assert!(places.is_sorted_by(|over, under| over.bottom() <= under.top()), "{rows:?}: {places:?}");
}

#[gpui::test]
fn words_and_steps_stand_in_the_order_they_happened_live_done_and_read_again(cx: &mut TestAppContext) {
    let text = |words: &str| json!({ "type": "text", "text": words });
    let thought = json!({ "type": "reasoning", "text": "It may be the old store.", "time": { "created": 1.0, "completed": 2.0 } });
    let mut messages = vec![
        asked("ask", 90_000.0),
        step("a", 80_000.0, "tool-calls", json!([text("I’ll look first."), command("one", "completed"), command("two", "completed")])),
        step("b", 70_000.0, "tool-calls", json!([thought, text("Found it."), command("three", "completed")])),
        step("c", 60_000.0, "tool-calls", json!([command("four", "completed"), text("Now the tests.")])),
    ];
    let order = ["entry-ask", "words-a", "tool-a:1", "tool-a:2", "think-b:0", "words-b", "tool-b:2", "tool-c:0", "words-c"];
    let (view, cx) = open(conversation(&messages, true, None), cx);
    in_order(&[&order[..], &["working-row"]].concat(), cx);
    // Close together, with more air to the words over and under them.
    let [words, one, two, thought, more] = ["words-a", "tool-a:1", "tool-a:2", "think-b:0", "words-b"].map(|row| at(cx, row));
    let close = two.top() - one.bottom();
    assert_eq!(thought.top() - two.bottom(), close, "thinking as a step, whichever message it came in");
    assert!(one.top() - words.bottom() >= close * 2. && more.top() - thought.bottom() >= close * 2., "{close:?}");

    // Done: the same rows, and nothing says them again.
    messages.push(said("reply", 50_000.0, 2));
    messages.push(json!({ "type": "idle", "id": "end", "time": { "created": NOW - 40_000.0 }, "outcome": "succeeded" }));
    let done = conversation(&messages, false, None);
    let order = [&order[..], &["words-reply", "message-actions-reply"]].concat();
    take(&view, done.clone(), cx);
    in_order(&order, cx);
    let rows = |view: &Entity<ConversationView>, cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.entries().len());
    assert_eq!(rows(&view, cx), 10, "your message, nine of the agent's, no line under them");
    assert!(bounds(cx, "working-row").is_none());
    let (view, cx) = open(done, cx);
    in_order(&order, cx);
    assert_eq!(rows(&view, cx), 10);
}

/// A reply that ends on a step has its buttons under that step; they take its words.
#[gpui::test]
fn a_replys_buttons_are_under_the_last_thing_it_did(cx: &mut TestAppContext) {
    let messages = vec![asked("ask", 90_000.0), step("a", 80_000.0, "stop", json!([{ "type": "text", "text": "Building it." }, command("one", "completed")]))];
    let (_view, cx) = open(conversation(&messages, false, None), cx);
    let row = at(cx, "tool-a:1");
    cx.simulate_mouse_move(row.center(), None, Modifiers::default());
    cx.run_until_parked();
    assert!(bounds(cx, "message-actions-a").is_none());
    in_order(&["words-a", "tool-a:1", "message-actions-a#1"], cx);
    let copy = at(cx, "message-copy-a#1");
    press(copy.center(), cx);
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("Building it."));
}

/// Only steps and no words: the steps, and nothing under them.
#[gpui::test]
fn a_turn_without_words_is_its_steps(cx: &mut TestAppContext) {
    let messages = [vec![asked("ask", 90_000.0)], did(0, 3)].concat();
    let (view, cx) = open(conversation(&messages, false, None), cx);
    in_order(&["entry-ask", "tool-did0:0", "tool-did1:0", "tool-did2:0"], cx);
    assert_eq!(view.read_with(cx, |view, _| view.entries().len()), 4);
}

/// The last step at the end of the chat: what it printed would open under the message box, so the
/// chat goes up just as far as shows it.
#[gpui::test]
fn what_a_step_at_the_bottom_opens_to_comes_into_view(cx: &mut TestAppContext) {
    for before in [0, 40] {
        let mut messages = vec![asked("before", 99_000.0), said("old", 98_000.0, before), asked("ask", 90_000.0)];
        messages.extend(did(0, 6));
        let (view, cx) = open(conversation(&messages, false, None), cx);
        let (row, output) = ("tool-did5:0", "output-did5:0");
        let before = at(cx, row);
        press(before.center(), cx);
        let (now, printed, composer) = (at(cx, row), at(cx, output), at(cx, "composer-card").top());
        assert!(printed.bottom() <= composer && composer - printed.bottom() < px(60.), "all of it, no further: {printed:?} over {composer:?}");
        assert!(now.top() < before.top() && now.bottom() <= printed.top(), "its step still over it");
        press(now.center(), cx);
        assert_eq!(at(cx, row).origin, before.origin, "closed, all is as it was");
        assert!(following(&view, cx));
    }
}

#[gpui::test]
fn a_step_you_open_stays_put_wherever_it_is(cx: &mut TestAppContext) {
    // Further up; at the end of a long chat; in one shorter than the window.
    for (messages, up) in [(and_then(turn(6, 3)), -300.), (turn(12, 6), 0.), (turn(12, 1), 0.)] {
        let (view, cx) = open(conversation(&messages, false, None), cx);
        if up < 0. {
            scroll(&view, up, cx);
        }
        let row = at(cx, "tool-did2:0");
        press(row.center(), cx);
        in_order(&["tool-did2:0", "output-did2:0", "tool-did3:0"], cx);
        assert_eq!(at(cx, "tool-did2:0").origin, row.origin, "the step stays under the pointer");
        press(row.center(), cx);
        assert!(bounds(cx, "output-did2:0").is_none());
        assert_eq!(at(cx, "tool-did2:0").origin, row.origin, "closed, all is as it was");
    }
}

fn at_work(done: usize) -> Conversation {
    let mut messages = vec![asked("before", 99_000.0), said("old", 98_000.0, 30), asked("ask", 90_000.0)];
    messages.extend(did(0, done));
    messages.push(json!({ "type": "assistant", "id": format!("did{done}"), "time": { "created": NOW - 1_000.0 }, "agent": "build", "content": [command(&format!("check-{done}"), "running")] }));
    conversation(&messages, true, None)
}

/// Each step that comes stands over the line at the
/// end, which stays where it is.
#[gpui::test]
fn while_the_agent_works_new_steps_join_over_a_line_that_stays(cx: &mut TestAppContext) {
    let (view, cx) = open(at_work(4), cx);
    let line = at(cx, "working-row");
    for done in 5..30 {
        take(&view, at_work(done), cx);
        assert_eq!(at(cx, "working-row").origin, line.origin, "{done} done");
        in_order(&[&format!("tool-did{}:0", done - 1), &format!("tool-did{done}:0"), "working-row"], cx);
    }
    assert!(following(&view, cx));
}

/// Reading further up, one of the steps open: nothing moves as more come, nor as the turn ends.
#[gpui::test]
fn the_steps_you_read_hold_still_as_more_come(cx: &mut TestAppContext) {
    let (view, cx) = open(at_work(24), cx);
    cx.simulate_resize(size(px(1080.), px(420.)));
    cx.run_until_parked();
    scroll(&view, -260., cx);
    let shown = listed(24, cx);
    let row = format!("tool-did{}:0", shown[1]);
    let before = at(cx, &row);
    press(before.center(), cx);
    assert_eq!(at(cx, &row).origin, before.origin);
    let output = row.replace("tool-", "output-");
    let read = at(cx, &output);
    for done in 25..40 {
        take(&view, at_work(done), cx);
        assert_eq!((at(cx, &row).origin, at(cx, &output)), (before.origin, read), "{done} done");
    }
    let mut done = vec![asked("before", 99_000.0), said("old", 98_000.0, 30), asked("ask", 90_000.0)];
    done.extend(did(0, 40));
    done.push(said("reply", 20_000.0, 6));
    take(&view, conversation(&done, false, None), cx);
    assert_eq!((at(cx, &row).origin, at(cx, &output)), (before.origin, read), "the turn's end");
}

/// The step under way: its command and a spinner, over the line that says what it's doing; one with
/// nothing of its own to say comes once it's done.
#[gpui::test]
fn the_step_under_way_isnt_said_twice(cx: &mut TestAppContext) {
    let (view, cx) = open(at_work(2), cx);
    assert!(bounds(cx, "tool-did2:0-spin").is_some() && bounds(cx, "tool-did1:0-spin").is_none());
    let (row, line) = (at(cx, "tool-did2:0"), at(cx, "working-row"));
    let with = |status: &str| {
        let mut messages = vec![asked("before", 99_000.0), said("old", 98_000.0, 30), asked("ask", 90_000.0)];
        messages.extend(did(0, 2));
        messages.push(json!({ "type": "assistant", "id": "did2", "time": { "created": NOW - 1_000.0 }, "agent": "build", "content": [
            { "type": "tool", "id": "check-2", "name": "shell", "state": { "status": status, "input": {} } }
        ] }));
        conversation(&messages, true, None)
    };
    take(&view, with("running"), cx);
    assert!(bounds(cx, "tool-did2:0").is_none(), "only the line at the end says it");
    assert_eq!(at(cx, "working-row"), line);
    take(&view, with("completed"), cx);
    assert_eq!((at(cx, "tool-did2:0").top(), at(cx, "working-row")), (row.top(), line));
}

/// Hundreds of steps: only those in view are drawn, and an earlier page joins over what you read.
#[gpui::test]
fn a_very_long_turn_draws_what_is_in_view_and_its_earlier_page_moves_nothing(cx: &mut TestAppContext) {
    const STEPS: usize = 400;
    let cut = [did(200, STEPS), vec![said("reply", 50_000.0, 2)]].concat();
    let mut shown = conversation(&cut, false, Some("cursor"));
    let (view, cx) = open(shown.clone(), cx);
    let end = listed(STEPS, cx);
    assert!(end.len() < 60 && end.last() == Some(&(STEPS - 1)), "{} drawn", end.len());
    // Up through them, page by page, to the top of what's here.
    for _ in 0..40 {
        scroll(&view, -200., cx);
        let now = listed(STEPS, cx);
        assert!(now.len() < 60 && now.windows(2).all(|two| two[1] == two[0] + 1), "{now:?}");
        if now[0] < 215 {
            break;
        }
    }
    let row = format!("tool-did{}:0", listed(STEPS, cx)[3]);
    let read = at(cx, &row);
    let earlier: Vec<Value> = [vec![asked("ask", 90_000.0)], did(0, 200)].concat();
    shown.take_earlier(earlier.iter().rev().map(|message| serde_json::from_value(message.clone()).unwrap()).collect(), None);
    take(&view, shown, cx);
    assert_eq!(at(cx, &row), read, "where it was");
    scroll(&view, -500., cx);
    in_order(&["tool-did199:0", "tool-did200:0", "tool-did201:0"], cx);
}

/// A key pressed and let go, as a person does.
fn key(name: &'static str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(name);
    cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse(name).unwrap() });
    cx.run_until_parked();
}

#[gpui::test]
fn the_keyboard_walks_through_the_steps_and_opens_them(cx: &mut TestAppContext) {
    let (view, cx) = open(conversation(&[vec![asked("ask", 90_000.0)], did(0, 24)].concat(), false, None), cx);
    cx.simulate_resize(size(px(1080.), px(420.)));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let composer = view.read(cx).composer().clone();
        window.focus(&gpui::Focusable::focus_handle(composer.read(cx), cx), cx);
    });
    cx.run_until_parked();
    // From the message box, back over each step: what the keyboard reaches is in view.
    for n in (4..24).rev() {
        key("shift-tab", cx);
        let (row, composer) = (at(cx, &format!("tool-did{n}:0")), at(cx, "composer-card").top());
        assert!(row.top() >= px(0.) && row.bottom() <= composer, "{n}: {row:?} is out of view");
    }
    let row = at(cx, "tool-did4:0");
    for name in ["enter", "space"] {
        key(name, cx);
        assert!(bounds(cx, "output-did4:0").is_some(), "{name} opens it");
        assert_eq!(at(cx, "tool-did4:0").origin, row.origin);
        key(name, cx);
        assert!(bounds(cx, "output-did4:0").is_none(), "and closes it, the keyboard still there");
        assert_eq!(at(cx, "tool-did4:0").origin, row.origin);
    }
}

/// A message sent while the agent works, then what it does after it: a turn of its own.
fn sent_meanwhile(done: usize, after: usize, running: bool) -> Conversation {
    let mut messages = vec![asked("before", 99_000.0), said("old", 98_000.0, 30), asked("ask", 90_000.0)];
    messages.extend(did(0, done));
    messages.push(asked("meanwhile", 70_000.0));
    messages.extend((0..after).map(|n| step(&format!("next{n}"), 60_000.0 - n as f64, "tool-calls", json!([command(&format!("test-{n}"), "completed")]))));
    if !running {
        messages.push(said("answer", 20_000.0, 1));
        messages.push(json!({ "type": "idle", "id": "end", "time": { "created": NOW - 10_000.0 }, "outcome": "succeeded" }));
    }
    conversation(&messages, running, None)
}

/// What it did before your message stays over it, open where you had it open, and what it does next
/// comes under it: live, as it ends, and read again.
#[gpui::test]
fn a_message_you_send_while_it_works_stands_between_the_steps(cx: &mut TestAppContext) {
    let (view, cx) = open(at_work(4), cx);
    press(at(cx, "tool-did2:0").center(), cx);
    // (Opened at the bottom, it goes up as far as shows what it opened.)
    let row = at(cx, "tool-did2:0");
    for after in 0..3 {
        take(&view, sent_meanwhile(5, after, true), cx);
        in_order(&["tool-did2:0", "output-did2:0", "tool-did3:0", "tool-did4:0", "entry-meanwhile"], cx);
        assert_eq!(at(cx, "tool-did2:0").origin, row.origin, "the one you have open stays put");
        // (Under what's in view, as you're reading.)
        let keys: Vec<String> = view.read_with(cx, |view, _| view.entries().iter().map(|entry| entry.key().to_owned()).collect());
        let under = keys.iter().skip_while(|key| *key != "meanwhile").filter(|key| key.starts_with("next")).count();
        assert_eq!(under, after, "{keys:?}");
    }
    take(&view, sent_meanwhile(5, 3, false), cx);
    assert!(bounds(cx, "output-did2:0").is_some(), "still open");
    assert_eq!(at(cx, "tool-did2:0").origin, row.origin);
    scroll(&view, 2_000., cx);
    let order = ["tool-did4:0", "entry-meanwhile", "tool-next0:0", "tool-next2:0", "words-answer"];
    in_order(&order, cx);

    // Opened again later: the same, all closed.
    let (_view, cx) = open(sent_meanwhile(5, 3, false), cx);
    in_order(&order, cx);
    assert!(bounds(cx, "output-did2:0").is_none());
}

/// A place kept by a version from before each step had a row of its own: it opens at what the agent
/// did there, not at the end.
#[gpui::test]
fn a_place_kept_at_a_turns_step_count_opens_at_that_turn(cx: &mut TestAppContext) {
    let mut messages = turn(3, 12);
    messages.insert(1, step("began", 85_000.0, "tool-calls", json!([{ "type": "text", "text": "I’ll look first." }, command("first", "completed"), command("second", "completed")])));
    let (view, cx) = open(conversation(&and_then(messages), false, None), cx);
    let goes_to = |kept: &str, row: &str, cx: &mut VisualTestContext| {
        view.update(cx, |view, cx| {
            view.list().jump_to_latest();
            cx.notify();
        });
        cx.run_until_parked();
        assert!(bounds(cx, row).is_none_or(|row| row.bottom() < px(0.)), "{row} is far above the end");
        // (How far into the opened count it was says nothing about the row that's there now.)
        view.update(cx, |view, cx| view.read_from(&ReadAt { row: kept.to_owned(), offset: 900. }, cx));
        cx.run_until_parked();
        assert!(!following(&view, cx), "{kept} stays at the end");
        let (row, list) = (at(cx, row), view.read_with(cx, |view, _| view.list().list_state().viewport_bounds()));
        assert!(row.top() >= list.top() && row.top() < list.top() + px(80.), "{kept}: {row:?} in {list:?}");
    };
    goes_to("count-did0", "tool-did0:0", cx);
    goes_to("count-began#2", "tool-began:2", cx);
    // (Its row isn't there by that name any more: the message it was of.)
    goes_to("count-began#7", "words-began", cx);
}

/// How the rows stand to each other is worked out as one changes, not for each frame drawn: a turn
/// can be thousands of rows long.
#[gpui::test]
fn frames_with_nothing_new_dont_go_through_the_rows_again(cx: &mut TestAppContext) {
    let (view, cx) = open(at_work(20), cx);
    let made = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.standings_made());
    let before = made(cx);
    for _ in 0..5 {
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        scroll(&view, -40., cx);
    }
    assert_eq!(made(cx), before);
    scroll(&view, 2_000., cx);
    press(at(cx, "tool-did18:0").center(), cx);
    let opened = made(cx);
    assert!(opened > before, "one that opens stands differently");
    take(&view, at_work(21), cx);
    assert!(made(cx) > opened, "and so does one that comes");
}

/// By hand: what one revision and one frame cost at the end of `messages`, at work.
///   cargo test -p kuvo --test steps_in_place -- --ignored --nocapture numbers
#[gpui::test]
#[ignore = "numbers, by hand"]
fn numbers_of_a_message_with_3000_steps(cx: &mut TestAppContext) {
    let one = |steps: usize| vec![asked("ask", 90_000.0), step("all", 80_000.0, "tool-calls", Value::Array((0..steps).map(|n| command(&format!("check-{n}"), "completed")).collect()))];
    let ordinary = || (0..12).flat_map(|n| {
        let name = |what: &str| format!("{what}{n}");
        let mut turn = vec![asked(&name("ask"), 90_000.0 - n as f64 * 100.)];
        turn.extend((0..8).map(|k| step(&format!("did{n}-{k}"), 89_990.0 - n as f64 * 100. - k as f64, "tool-calls", json!([{ "type": "text", "text": "Next." }, command(&format!("check-{n}-{k}"), "completed")]))));
        turn.push(said(&name("reply"), 89_950.0 - n as f64 * 100., 3));
        turn
    }).collect::<Vec<_>>();
    let middle = |mut each: Vec<f64>| {
        each.sort_by(f64::total_cmp);
        each[each.len() / 2]
    };
    for (what, messages) in [("1,500 steps in one message", one(1500)), ("3,000 steps in one message", one(3000)), ("an ordinary session", ordinary())] {
        let (view, cx) = open(conversation(&messages, true, None), cx);
        let rows = view.read_with(cx, |view, _| view.entries().len());
        let frame = |cx: &mut VisualTestContext| cx.update(|window, cx| {
            view.update(cx, |_, cx| cx.notify());
            let at = std::time::Instant::now();
            window.draw(cx).clear(cx);
            at.elapsed().as_secs_f64() * 1000.
        });
        let (mut revisions, mut after) = (Vec::new(), Vec::new());
        let (mut chat, mut messages) = (conversation(&messages, true, None), messages);
        for n in 0..7 {
            // One more step in its last message, which changes all of that message's rows.
            let last = messages.last_mut().unwrap();
            let (id, before) = (last["id"].as_str().unwrap().to_owned(), chat.revision(last["id"].as_str().unwrap()));
            last["content"].as_array_mut().unwrap().push(command(&format!("more-{n}"), "completed"));
            chat.catch_up(messages.iter().rev().map(|message| serde_json::from_value(message.clone()).unwrap()).collect(), None, &[], Some(true));
            assert_ne!(chat.revision(&id), before);
            let next = chat.clone();
            let at = std::time::Instant::now();
            view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(next), cx));
            revisions.push(at.elapsed().as_secs_f64() * 1000.);
            after.push(frame(cx));
        }
        cx.run_until_parked();
        let frames = (0..21).map(|_| frame(cx)).collect();
        eprintln!("{what}, {rows} rows: a revision {:.2} ms, its frame {:.2} ms, any other frame {:.2} ms", middle(revisions), middle(after), middle(frames));
    }
}
