//! Opening a turn's steps: they stand right above the line you press, under the whole reply, and
//! what you press stays under the pointer, wherever you are in the chat and while the agent works.
//! So the same press closes them and the chat is as it was. Against the stand-in box; presses go
//! through the window.

use gpui::{Bounds, Entity, Modifiers, Pixels, Point, TestAppContext, VisualTestContext, px, size};
use kuvo::conversation::ConversationView;
use kuvo::entries::{Entry, Fold};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::messages::{Away, AwayComputer, Message};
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

const COUNT: &str = "steps-did0";

/// Which of commands `0..of` are listed.
fn listed(of: usize, cx: &mut VisualTestContext) -> Vec<usize> {
    (0..of).filter(|n| bounds(cx, &format!("tool-did{n}:0")).is_some()).collect()
}

/// Opens and closes the steps of a turn whose line is in view, without moving the pointer.
fn opens_and_closes_in_place(steps: usize, reply: &str, cx: &mut VisualTestContext) {
    let before = at(cx, COUNT);
    press(before.center(), cx);
    assert_eq!(at(cx, COUNT).origin, before.origin, "the line stays under the pointer as its steps open");
    let last = at(cx, &format!("tool-did{}:0", steps - 1));
    assert!(last.bottom() <= before.top() && before.top() - last.bottom() < px(24.), "right above their line");
    if let Some(reply) = bounds(cx, reply) {
        assert!(reply.bottom() <= at(cx, "did-did0").top(), "under the whole reply");
    }
    press(before.center(), cx);
    assert_eq!(at(cx, COUNT).origin, before.origin);
    assert!(listed(steps, cx).is_empty(), "closed again");
}

#[gpui::test]
fn the_steps_open_between_the_reply_and_the_line_you_press(cx: &mut TestAppContext) {
    let (view, cx) = open(conversation(&and_then(turn(18, 3)), false, None), cx);
    scroll(&view, -300., cx);
    assert!(!following(&view, cx));
    let under = at(cx, "entry-next");
    opens_and_closes_in_place(18, "words-reply", cx);
    assert_eq!(at(cx, "entry-next"), under, "and so does what's under it");
}

#[gpui::test]
fn they_open_in_view_under_a_reply_taller_than_the_window(cx: &mut TestAppContext) {
    let (view, cx) = open(conversation(&and_then(turn(18, 40)), false, None), cx);
    scroll(&view, -300., cx);
    opens_and_closes_in_place(18, "words-reply", cx);
}

#[gpui::test]
fn the_line_stays_put_at_the_end_of_the_chat(cx: &mut TestAppContext) {
    for reply in [1, 40] {
        let (view, cx) = open(conversation(&turn(6, reply), false, None), cx);
        assert!(following(&view, cx));
        opens_and_closes_in_place(6, "words-reply", cx);
        assert!(following(&view, cx));
    }
}

/// The last step, right over its line at the end of the chat: what it printed would open under the
/// message box, so the chat goes up just as far as shows it.
#[gpui::test]
fn what_a_step_at_the_bottom_opens_to_comes_into_view(cx: &mut TestAppContext) {
    for (messages, last) in [(turn(6, 40), 5), (turn(1, 1), 0), (turn(6, 1), 5)] {
        let (view, cx) = open(conversation(&messages, false, None), cx);
        press(at(cx, COUNT).center(), cx);
        let line = at(cx, COUNT);
        let (row, output) = (format!("tool-did{last}:0"), format!("output-did{last}:0"));
        let before = at(cx, &row);
        press(before.center(), cx);
        let (now, printed, composer) = (at(cx, &row), at(cx, &output), at(cx, "composer-card").top());
        assert!(printed.bottom() <= composer && composer - printed.bottom() < px(40.), "all of it, no further: {printed:?} over {composer:?}");
        assert!(now.top() < before.top() && now.bottom() <= printed.top(), "its step still over it");
        press(now.center(), cx);
        assert_eq!((at(cx, &row).origin, at(cx, COUNT).origin), (before.origin, line.origin), "closed, all is as it was");
        assert!(following(&view, cx));
    }
}

#[gpui::test]
fn a_step_you_open_stays_put_wherever_it_is(cx: &mut TestAppContext) {
    // Further up; at the end of a long chat; in one shorter than the window.
    for (messages, up) in [(and_then(turn(6, 3)), -300.), (turn(12, 40), 0.), (turn(12, 1), 0.)] {
        let (view, cx) = open(conversation(&messages, false, None), cx);
        if up < 0. {
            scroll(&view, up, cx);
        }
        press(at(cx, COUNT).center(), cx);
        let line = at(cx, COUNT);
        let row = at(cx, "tool-did0:0");
        press(row.center(), cx);
        assert!(bounds(cx, "output-did0:0").is_some(), "what it printed shows");
        assert!(at(cx, "output-did0:0").top() >= at(cx, "tool-did0:0").bottom(), "under it");
        assert_eq!(at(cx, "tool-did0:0").origin, row.origin, "the step stays under the pointer");
        press(row.center(), cx);
        assert_eq!((at(cx, "tool-did0:0").origin, at(cx, COUNT).origin), (row.origin, line.origin), "closed, all is as it was");
    }
}

#[gpui::test]
fn a_very_long_turn_opens_to_its_latest_steps_with_the_earlier_ones_a_press_away(cx: &mut TestAppContext) {
    for (messages, up) in [(and_then(turn(59, 3)), -300.), (turn(59, 3), 0.)] {
        let (view, cx) = open(conversation(&messages, false, None), cx);
        cx.simulate_resize(size(px(1080.), px(1600.)));
        cx.run_until_parked();
        if up < 0. {
            scroll(&view, up, cx);
        }
        let line = at(cx, COUNT);
        press(line.center(), cx);
        assert_eq!(listed(59, cx), (39..59).collect::<Vec<_>>());
        let (earlier, first) = (at(cx, "earlier-steps-did0"), at(cx, "tool-did39:0"));
        assert!(earlier.bottom() <= first.top());
        press(earlier.center(), cx);
        assert_eq!(listed(59, cx).len(), 59);
        assert!(bounds(cx, "earlier-steps-did0").is_none());
        assert_eq!((at(cx, COUNT).origin, at(cx, "tool-did39:0").origin), (line.origin, first.origin), "they join on top");
        // Closed and opened again: the latest.
        press(line.center(), cx);
        assert_eq!(at(cx, COUNT).origin, line.origin);
        press(line.center(), cx);
        assert_eq!(listed(59, cx).len(), 20);
    }
}

#[gpui::test]
fn what_the_agent_wrote_before_each_run_of_steps_is_one_quiet_line(cx: &mut TestAppContext) {
    let words = "The page **still** names its own greys in four places. I’m moving them onto the theme’s colours, one after another, and then the tests.\n\nAfter that, the rest.";
    let messages = vec![
        asked("ask", 90_000.0),
        step("a", 80_000.0, "tool-calls", json!([command("one", "completed"), { "type": "text", "text": words }, command("two", "completed"), command("three", "completed")])),
        said("reply", 50_000.0, 1),
    ];
    let (view, cx) = open(conversation(&messages, false, None), cx);
    let reply = view.read_with(cx, |view, _| view.entries().iter().filter(|entry| matches!(entry, Entry::Words { .. })).count());
    press(at(cx, "steps-a").center(), cx);
    let [one, line, two, three] = ["tool-a:0", "said-a:2", "tool-a:2", "tool-a:3"].map(|row| at(cx, row));
    assert!(one.bottom() <= line.top() && line.bottom() <= two.top() && two.bottom() <= three.top());
    assert!(line.size.height < one.size.height * 1.5, "one line: {line:?}");
    assert!(bounds(cx, "said-a:0").is_none() && bounds(cx, "said-a:3").is_none(), "only where the agent wrote something");
    // The reply isn't rearranged: its words are all still above, in their places.
    assert_eq!(view.read_with(cx, |view, _| view.entries().iter().filter(|entry| matches!(entry, Entry::Words { .. })).count()), reply);
    assert!(at(cx, "entry-a#1").bottom() <= at(cx, "entry-reply").top() && at(cx, "entry-reply").bottom() <= at(cx, "did-a").top());
}

fn at_work(done: usize) -> Conversation {
    let mut messages = vec![asked("before", 99_000.0), said("old", 98_000.0, 30), asked("ask", 90_000.0)];
    messages.extend(did(0, done));
    messages.push(json!({ "type": "assistant", "id": format!("did{done}"), "time": { "created": NOW - 1_000.0 }, "agent": "build", "content": [command(&format!("check-{done}"), "running")] }));
    conversation(&messages, true, None)
}

#[gpui::test]
fn while_the_agent_works_new_steps_join_next_to_a_line_that_stays(cx: &mut TestAppContext) {
    for up in [0., -12.] {
        let (view, cx) = open(at_work(4), cx);
        if up < 0. {
            // (A little up from the end, the line still clear of the composer.)
            let end = at(cx, "steps-now").top();
            // (No further: wholly behind the composer it isn't drawn.)
            scroll(&view, -20., cx);
            let by = at(cx, "steps-now").top() - end;
            scroll(&view, f32::from(by) + up, cx);
            assert!(!following(&view, cx));
        }
        let line = at(cx, "steps-now");
        press(line.center(), cx);
        assert_eq!(at(cx, "steps-now").origin.y, line.origin.y);
        for done in 5..30 {
            take(&view, at_work(done), cx);
            assert_eq!(at(cx, "steps-now").origin.y, line.origin.y, "{done} done, scrolled {up}");
            assert!(at(cx, &format!("tool-did{done}:0")).bottom() <= line.top());
        }
        assert_eq!(listed(30, cx), (10..30).collect::<Vec<_>>(), "the latest of them");
        // Its turn done, the count takes the working line's place, the steps still open.
        let mut done = vec![asked("before", 99_000.0), said("old", 98_000.0, 30), asked("ask", 90_000.0)];
        done.extend(did(0, 30));
        take(&view, conversation(&done, false, None), cx);
        assert_eq!(at(cx, COUNT).origin.y, line.origin.y);
        assert_eq!(listed(30, cx).len(), 20);
        press(at(cx, COUNT).center(), cx);
        assert_eq!(at(cx, COUNT).origin.y, line.origin.y);
    }
}

/// Reading among the steps, their line out of view: nothing moves as more come, and none goes.
#[gpui::test]
fn the_steps_you_read_hold_still_as_more_come(cx: &mut TestAppContext) {
    let (view, cx) = open(at_work(24), cx);
    cx.simulate_resize(size(px(1080.), px(420.)));
    cx.run_until_parked();
    press(at(cx, "steps-now").center(), cx);
    scroll(&view, -260., cx);
    let read = at(cx, "tool-did10:0");
    for done in 25..40 {
        take(&view, at_work(done), cx);
        assert_eq!(at(cx, "tool-did10:0").origin, read.origin, "{done} done");
    }
}

#[gpui::test]
fn a_turn_that_only_thought_opens_to_what_it_thought(cx: &mut TestAppContext) {
    let messages = vec![asked("ask", 90_000.0), step("a", 80_000.0, "stop", json!([
        { "type": "reasoning", "text": "The theme has the same greys by name.", "time": { "created": 1.0, "completed": 2.0 } },
        { "type": "text", "text": "It follows the theme now." }
    ]))];
    let (view, cx) = open(conversation(&messages, false, None), cx);
    let line = at(cx, "steps-a");
    press(line.center(), cx);
    assert!(bounds(cx, "think-a:0").is_none(), "nothing more to press");
    let units = view.read_with(cx, |view, _| view.entries().iter().flat_map(|entry| kuvo::entries::units(entry, &[Fold::Turn("a".into())].into(), None)).map(|unit| unit.text).collect::<Vec<_>>());
    assert!(units.contains(&"The theme has the same greys by name.".to_owned()));
    assert_eq!(at(cx, "steps-a").origin, line.origin);
    assert!(at(cx, "did-a").bottom() <= line.top());
}

#[gpui::test]
fn a_turn_whose_start_isnt_loaded_says_so_over_the_steps_it_has(cx: &mut TestAppContext) {
    let cut = [did(30, 38), vec![said("reply", 50_000.0, 2)]].concat();
    let shown = conversation(&cut, false, Some("cursor"));
    let (view, cx) = open(shown.clone(), cx);
    let line = at(cx, "steps-did30");
    press(line.center(), cx);
    assert!(at(cx, "loading-steps-did30").bottom() <= at(cx, "tool-did30:0").top(), "what's here shows at once");
    assert_eq!(at(cx, "steps-did30").origin, line.origin);

    // It couldn't be read: why, and to try again.
    view.update(cx, |view, cx| view.take(ConversationUpdate::EarlierFailed(kuvo_box::Error::Unreachable("The box didn’t answer.".into())), cx));
    cx.run_until_parked();
    assert!(bounds(cx, "loading-steps-did30").is_none());
    assert_eq!(view.read_with(cx, |view, _| view.earlier_failed().map(str::to_owned)).as_deref(), Some("The box didn’t answer."));

    // Because its computer is offline: which, and nothing to press.
    let mut away = shown.clone();
    away.away = Some(Away { computer: AwayComputer { id: "key_pc".into(), name: "Office PC".into() }, last_seen: None, updating: false, back_at: None, standby: false, missing: false });
    take(&view, away, cx);
    assert!(bounds(cx, "away-steps-did30").is_some());
    assert_eq!(at(cx, "steps-did30").origin, line.origin);

    // Back, it's read again by itself.
    take(&view, shown.clone(), cx);
    assert_eq!(view.read_with(cx, |view, _| view.earlier_failed().map(str::to_owned)), None);
    assert!(bounds(cx, "away-steps-did30").is_none() && bounds(cx, "loading-steps-did30").is_some());

    // The start comes: the line and the steps read hold still, and it has its number.
    let last = at(cx, "tool-did37:0");
    let mut whole = shown;
    let earlier: Vec<Value> = [vec![asked("ask", 90_000.0)], did(0, 30)].concat();
    whole.take_earlier(earlier.iter().rev().map(|message| serde_json::from_value(message.clone()).unwrap()).collect(), None);
    take(&view, whole, cx);
    assert!(bounds(cx, "loading-steps-did0").is_none() && bounds(cx, "earlier-steps-did0").is_some());
    assert_eq!((at(cx, COUNT).origin, at(cx, "tool-did37:0").origin), (line.origin, last.origin));
    assert_eq!(listed(38, cx), (18..38).collect::<Vec<_>>());
}

/// A key pressed and let go, as a person does.
fn key(name: &'static str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(name);
    cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse(name).unwrap() });
    cx.run_until_parked();
}

#[gpui::test]
fn the_keyboard_opens_and_closes_them_and_walks_through_them(cx: &mut TestAppContext) {
    let (view, cx) = open(conversation(&turn(24, 1), false, None), cx);
    cx.update(|window, cx| {
        let composer = view.read(cx).composer().clone();
        window.focus(&gpui::Focusable::focus_handle(composer.read(cx), cx), cx);
    });
    cx.run_until_parked();
    // From the message box, back to the line right over it.
    let line = at(cx, COUNT);
    key("shift-tab", cx);
    for name in ["enter", "space"] {
        key(name, cx);
        assert_eq!(listed(24, cx).len(), 20, "{name} opens them");
        assert_eq!(at(cx, COUNT).origin, line.origin);
        key(name, cx);
        assert!(listed(24, cx).is_empty(), "and closes them, the keyboard still there");
        assert_eq!(at(cx, COUNT).origin, line.origin);
    }
    // In a low window, back past each step to the earlier ones: what the keyboard reaches is in view.
    cx.simulate_resize(size(px(1080.), px(420.)));
    cx.run_until_parked();
    key("enter", cx);
    let shown = |bounds: Bounds<Pixels>, cx: &mut VisualTestContext| {
        let composer = at(cx, "composer-card").top();
        assert!(bounds.top() >= px(0.) && bounds.bottom() <= composer, "{bounds:?} is out of view");
    };
    for n in (4..24).rev() {
        key("shift-tab", cx);
        let row = at(cx, &format!("tool-did{n}:0"));
        shown(row, cx);
    }
    key("shift-tab", cx);
    let earlier = at(cx, "earlier-steps-did0");
    shown(earlier, cx);
    let first = at(cx, "tool-did4:0");
    key("enter", cx);
    assert_eq!(listed(24, cx).len(), 24, "the earlier ones");
    assert_eq!(at(cx, "tool-did4:0").origin, first.origin);
    key("space", cx);
    assert!(bounds(cx, "output-did4:0").is_some(), "the keyboard went on to the step after them");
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

/// The steps before your message stay with their own line above it, open where you had them open,
/// and what the agent does next is counted by the line under it: live, as it ends, and read again.
#[gpui::test]
fn a_message_you_send_while_it_works_starts_a_turn_of_its_own(cx: &mut TestAppContext) {
    let (view, cx) = open(at_work(4), cx);
    press(at(cx, "steps-now").center(), cx);
    assert_eq!(listed(5, cx).len(), 5);
    let counts = |view: &Entity<ConversationView>, cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.entries().iter().filter_map(|entry| match entry {
        Entry::Count(count) => Some((count.turn.clone(), count.steps)),
        _ => None,
    }).collect::<Vec<_>>());
    for after in 0..3 {
        take(&view, sent_meanwhile(5, after, true), cx);
        assert_eq!(counts(&view, cx), [("did0".to_owned(), Some(5))], "{after} after it");
        assert_eq!(listed(5, cx).len(), 5, "still open");
        assert!(at(cx, "tool-did4:0").bottom() <= at(cx, COUNT).top() && at(cx, COUNT).bottom() <= at(cx, "entry-meanwhile").top());
        // (Its line has nothing to open before its first step.)
        assert!(after == 0 || at(cx, "entry-meanwhile").bottom() <= at(cx, "steps-now").top());
        assert!(bounds(cx, "tool-next0:0").is_none(), "the next turn's stay closed");
    }
    // The second turn's open without closing the first's, and both stay as it ends.
    press(at(cx, "steps-now").center(), cx);
    for running in [true, false] {
        take(&view, sent_meanwhile(5, 3, running), cx);
        assert_eq!(listed(5, cx).len(), 5);
        assert!(at(cx, "entry-meanwhile").bottom() <= at(cx, "tool-next0:0").top());
    }
    assert_eq!(counts(&view, cx), [("did0".to_owned(), Some(5)), ("next0".to_owned(), Some(3))]);
    press(at(cx, COUNT).center(), cx);
    assert!(listed(5, cx).is_empty() && bounds(cx, "tool-next0:0").is_some());

    // Opened again later: the same two turns, both closed.
    let (view, cx) = open(sent_meanwhile(5, 3, false), cx);
    assert_eq!(counts(&view, cx), [("did0".to_owned(), Some(5)), ("next0".to_owned(), Some(3))]);
    assert!(listed(5, cx).is_empty());
}
