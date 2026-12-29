//! Long messages you send (#5282): what you paste long (a log, some code) goes marked, and shows
//! in a monospaced box of its own in your bubble, folded to its first lines, "Show all N lines" /
//! "Show less" along its foot; long words with nothing pasted fold with a fade and Show more; a
//! short message is as it was; Copy takes all of it, folded or not; and the marks reach a
//! conversation on another of your computers. Against stand-in boxes; keys and clicks through the
//! window.

use gpui::{Bounds, ClipboardItem, Entity, Focusable as _, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::conversation::{ConversationView, read_now};
use kuvo::entries::Entry;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::follow::ConversationUpdate;
use kuvo_box::messages::Message;
use kuvo_box::parts::Pasted;
use kuvo_ui::selection::UnitId;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;
const HERE: &str = "ses_recipes";
const THERE: &str = "key_devbox";
const ON_DEVBOX: &str = "ses_releases";

fn open<'a>(cx: &'a mut TestAppContext, stand_in: StandIn, session: &str) -> (Entity<ConversationView>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(800.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once(session, window, cx));
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let field = view.read_with(cx, |view, cx| view.composer().read(cx).field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    (view, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

fn height(cx: &mut VisualTestContext, selector: &str) -> f32 {
    f32::from(bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen")).size.height)
}

/// A log `count` lines long, as `pmset -g log` prints one.
fn log(count: usize) -> String {
    (0..count).map(|n| format!("2026-11-30 03:{:02}:00 +0300 Wake Requests [process=mDNSResponder request=Maintenance deltaSecs=3237]", n % 60)).collect::<Vec<_>>().join("\n")
}

/// Pastes `text` where you're writing, as ⌘V does.
fn paste(cx: &mut VisualTestContext, text: &str) {
    cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
    cx.simulate_keystrokes("secondary-v");
    cx.run_until_parked();
}

/// What was last sent to `session` on the stand-in box, as the composer sent it.
fn sent(stand_in: &StandIn, session: &str) -> serde_json::Value {
    stand_in.seen_at("POST", &format!("kuvo/sessions/{session}/send")).last().and_then(|seen| seen.body.clone()).expect("sent")
}

/// The row the message `id` is drawn in.
fn row(view: &Entity<ConversationView>, id: &str, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |view, _| view.entries().iter().position(|entry| entry.key() == id)).unwrap_or_else(|| panic!("{id} isn't in the conversation"))
}

#[gpui::test]
fn a_long_paste_shows_in_a_box_of_its_own_folded_and_whole_and_copy_takes_all_of_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (view, cx) = open(cx, stand_in.clone(), HERE);
    let pasted = log(40);
    cx.simulate_input("Here's the log: ");
    paste(cx, &pasted);
    // (Written after it, it isn't part of it.)
    cx.simulate_input(" Why?");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let body = sent(&stand_in, HERE);
    let words = format!("Here's the log: {pasted} Why?");
    assert_eq!(body["words"], json!(words));
    assert_eq!(body["pasted"], json!([{ "start": 16, "end": 16 + pasted.len() }]), "marked where it was pasted");
    let id = body["id"].as_str().expect("its id").to_owned();
    let ix = row(&view, &id, cx);

    // Folded: its first 12 lines in its box, "Show all 40 lines" along its foot; no fade for the
    // whole message.
    assert!(bounds(cx, &format!("long-{ix}")).is_none(), "its words don't fold: its paste does");
    assert!(bounds(cx, &format!("said-{ix}-0")).is_some() && bounds(cx, &format!("said-{ix}-2")).is_some(), "what was typed, before and after it, as words");
    let folded = height(cx, &format!("pasted-{ix}-0"));
    assert!(folded < 300., "12 lines and its foot, not 40: {folded}");
    click(cx, &format!("pasted-{ix}-0-fold"));
    let whole = height(cx, &format!("pasted-{ix}-0"));
    assert!(whole > 700., "all 40 lines: {whole}");
    click(cx, &format!("pasted-{ix}-0-fold"));
    assert_eq!(height(cx, &format!("pasted-{ix}-0")), folded, "Show less folds it again");

    // The box's copy takes its place, drawn the same from what its box kept: folded.
    let conversation = read_now(&BoxClient::new(stand_in.clone()), HERE).expect("the conversation");
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation), cx));
    cx.run_until_parked();
    let ix = row(&view, &id, cx);
    assert!(view.read_with(cx, |view, _| matches!(view.entries()[ix], Entry::Message(_))), "the box's copy");
    assert_eq!(height(cx, &format!("pasted-{ix}-0")), folded, "drawn the same, folded");

    // Copy, folded, takes the whole message.
    let typed = bounds(cx, &format!("said-{ix}-0")).expect("its words");
    cx.simulate_mouse_move(typed.center(), None, Modifiers::default());
    cx.run_until_parked();
    click(cx, &format!("message-copy-{id}"));
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()), Some(words));
}

#[gpui::test]
fn long_words_with_nothing_pasted_fold_with_show_more_and_a_short_message_is_as_it_was(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (view, cx) = open(cx, stand_in.clone(), HERE);
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    // Written, not pasted (a short paste is words too).
    let typed = (1..=20).map(|n| format!("Day {n}: something with lentils")).collect::<Vec<_>>().join("\n");
    field.update(cx, |field, cx| field.set_text(typed.clone(), cx));
    paste(cx, "\nAnd rice.");
    composer.update(cx, |composer, cx| composer.send(cx));
    cx.run_until_parked();
    let body = sent(&stand_in, HERE);
    assert!(body.get("pasted").is_none(), "nothing marked as pasted: {body}");
    let long = row(&view, body["id"].as_str().unwrap(), cx);
    assert!(bounds(cx, &format!("pasted-{long}-0")).is_none());
    let folded = height(cx, &format!("long-{long}"));
    assert!(folded <= 12. * 22. + 1., "its first 12 lines: {folded}");
    click(cx, &format!("long-{long}-toggle"));
    assert!(height(cx, &format!("long-{long}")) >= 21. * 22., "all of it");
    click(cx, &format!("long-{long}-toggle"));
    assert_eq!(height(cx, &format!("long-{long}")), folded, "Show less folds it again");

    cx.simulate_input("Plan a week of dinners");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let short = row(&view, sent(&stand_in, HERE)["id"].as_str().unwrap(), cx);
    assert!(bounds(cx, &format!("bubble-{short}")).is_some());
    for selector in [format!("long-{short}"), format!("long-{short}-toggle"), format!("pasted-{short}-0")] {
        assert!(bounds(cx, &selector).is_none(), "a short message has no {selector}");
    }
}

#[gpui::test]
fn what_was_pasted_stays_marked_in_a_conversation_on_another_computer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let there = stand_in.peer_box(THERE).expect("the other computer");
    there.set_running(ON_DEVBOX, false);
    let (view, cx) = open(cx, stand_in.clone(), ON_DEVBOX);
    let pasted = log(30);
    cx.simulate_input("From the build machine: ");
    paste(cx, &pasted);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    // Through this computer's box, to the other's, and back as the other computer has it.
    stand_in.delivery_round();
    let conversation = read_now(&BoxClient::new(there.clone()), ON_DEVBOX).expect("the conversation there");
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation), cx));
    cx.run_until_parked();
    let found = view.read_with(cx, |view, _| {
        view.entries().iter().enumerate().find_map(|(ix, entry)| match entry {
            Entry::Message(message) => match &**message {
                Message::User(user) if user.text.starts_with("From the build machine") => Some((ix, user.parts().pasted)),
                _ => None,
            },
            _ => None,
        })
    });
    let (ix, marks) = found.expect("its copy, from the other computer");
    assert_eq!(marks, [Pasted { start: 24, end: 24 + pasted.len() }]);
    assert!(bounds(cx, &format!("pasted-{ix}-0")).is_some() && bounds(cx, &format!("pasted-{ix}-0-fold")).is_some(), "drawn in its box, folded");
}

/// What a lead's switch of the model says, however long the names in it are.
#[gpui::test]
fn the_line_of_a_switched_model_stays_inside_the_chat_at_the_narrowest_window(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let words = "The release captain for the website and its docs switched to Qwen 3 Coder 480B Instruct Turbo · Extra High on Work account";
    stand_in.add_message(HERE, json!({ "type": "system", "id": "msg_switched", "time": { "created": NOW }, "text": words }));
    let (_, cx) = open(cx, stand_in, HERE);
    let one_line = height(cx, "quiet-line");
    cx.simulate_resize(size(px(720.), px(480.)));
    cx.run_until_parked();
    let line = bounds(cx, "quiet-line").expect("the line");
    let said = bounds(cx, "quiet-line-words").expect("its words");
    assert!(line.right() <= px(720.) && said.left() >= line.left() && said.right() <= line.right(), "{said:?} in {line:?}");
    assert!(height(cx, "quiet-line") > one_line, "what doesn't fit goes on below, whole");
}

/// A failed turn's words, as an agent sent them: long, with a word and a link no line can hold.
fn refusal() -> String {
    format!("This request was refused because it may break the usage policy. If you think that's a mistake, change what you asked and try again, or read how requests are checked before they reach the model. Help: https://example.com/{} Reference: {} (end)", "requests/checked/".repeat(12), "a1b2c3d4".repeat(30))
}

/// How a turn of `session` ended, in its box's words.
fn ended(line: &str, outcome: &str, tone: &str) -> serde_json::Value {
    json!({ "type": "idle", "id": "end", "time": { "created": NOW - 1_000. }, "outcome": outcome, "line": line, "tone": tone })
}

/// How far across the words of `row` reach, from their first letter to the end of their widest line.
fn reach(view: &Entity<ConversationView>, row: &str, cx: &mut VisualTestContext) -> (Pixels, Pixels) {
    view.read_with(cx, |view, _| {
        let (_, units) = view.units().into_iter().find(|(key, _)| key.as_ref() == row).expect("its words can be selected");
        let unit = units.first().expect("its words");
        let across: Vec<Pixels> = (0..=unit.text.len()).filter(|at| unit.text.is_char_boundary(*at))
            .filter_map(|at| view.selection().point_for(&UnitId::new(row.to_owned(), &unit.path), at)).map(|point| point.x).collect();
        (across.iter().copied().reduce(Pixels::min).expect("drawn"), across.iter().copied().reduce(Pixels::max).expect("drawn"))
    })
}

/// A turn that failed says why in lines of the conversation's own width, however long it is.
#[gpui::test]
fn why_a_turn_failed_stays_inside_the_chat_however_long(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_message(HERE, ended("It broke", "failed", "danger"));
    let (_, short) = open(cx, stand_in, HERE);
    let one_line = height(short, "entry-end");

    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_message(HERE, ended(&refusal(), "failed", "danger"));
    let (view, cx) = open(cx, stand_in, HERE);
    for (width, tall) in [(1200., 800.), (720., 480.)] {
        cx.simulate_resize(size(px(width), px(tall)));
        cx.run_until_parked();
        assert!(height(cx, "entry-end") > one_line * 2., "it goes on below at {width}");
        // (The message box is as wide as the conversation's column.)
        let (notice, composer) = (bounds(cx, "ended-end").expect("a notice"), bounds(cx, "composer-card").unwrap());
        assert!(notice.left() >= composer.left() - px(1.) && notice.right() <= composer.right() + px(1.), "{notice:?} over {composer:?}");
        assert!(notice.bottom() <= composer.top(), "above the message box");
        let (from, to) = reach(&view, "end", cx);
        assert!(from >= notice.left() && to <= notice.right() + px(1.), "{from:?} to {to:?} in {notice:?}");
    }
}

/// How a turn ended otherwise is a quiet line in the middle, in as many lines as it takes.
#[gpui::test]
fn how_a_turn_ended_stays_in_the_middle_however_long(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_message(HERE, ended(&refusal(), "interrupted", "quiet"));
    let (_, cx) = open(cx, stand_in, HERE);
    for (width, tall) in [(1200., 800.), (720., 480.)] {
        cx.simulate_resize(size(px(width), px(tall)));
        cx.run_until_parked();
        assert!(height(cx, "entry-end") > 40., "it goes on below at {width}");
        let (row, words) = (bounds(cx, "entry-end").unwrap(), bounds(cx, "quiet-line-words").expect("its words"));
        assert!(words.left() >= row.left() && words.right() <= row.right(), "{words:?} in {row:?}");
        assert!((words.center().x - row.center().x).abs() <= px(1.), "in the middle");
        assert!(bounds(cx, "ended-end").is_none(), "nothing went wrong");
    }
}

/// Why it stopped is said once: by the message it stopped in, or by the turn's end.
#[gpui::test]
fn why_a_turn_failed_is_said_and_copied_once(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_message(HERE, json!({ "type": "assistant", "id": "now", "time": { "created": NOW - 3_000., "completed": NOW - 2_000. }, "agent": "build", "finish": "error",
        "error": { "type": "provider", "message": "The model is overloaded." }, "content": [{ "type": "text", "text": "Looking." }],
        "metadata": { "kuvo": { "stopped": { "title": "Stopped", "line": "The model is overloaded." } } } }));
    stand_in.add_message(HERE, ended("The turn didn’t finish", "failed", "danger"));
    let (view, cx) = open(cx, stand_in, HERE);
    assert!(bounds(cx, "ended-end").is_none(), "said above");
    let copied = view.read_with(cx, |view, _| view.units().into_iter().flat_map(|(_, units)| units).map(|unit| unit.text.to_string()).collect::<Vec<_>>());
    assert!(copied.iter().any(|text| text == "The model is overloaded.") && !copied.iter().any(|text| text.contains("didn’t finish")), "{copied:?}");
}
