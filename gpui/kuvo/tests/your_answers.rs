//! What a conversation keeps of the questions you answered: your answer as a message of yours, with
//! the way to change it, and a line where it was asked once other things stand between them. Then
//! the card that comes next, which takes no press meant for the one before it. Against the
//! stand-in box; clicks go through the window.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};
use std::time::Duration;

const NOW: f64 = 1_794_650_000_000.0;
const CHAT: &str = "ses_dark";
const ASKED: &str = "Where should the rate limits live?";

fn step(id: &str, at: f64, content: Value, asked: Value) -> Value {
    json!({ "type": "assistant", "id": id, "time": { "created": NOW - at, "completed": NOW - at + 500.0 }, "agent": "build", "finish": "stop",
        "content": content, "metadata": { "kuvo": { "asked": asked } } })
}

fn says(words: &str) -> Value {
    json!([{ "type": "text", "text": words }])
}

/// Your answer in message `id`, as its box shows it; `change` where it can still be changed.
fn answer(id: &str, at: f64, title: &str, words: &str, change: bool) -> Value {
    let mut yours = json!({ "title": title, "words": words });
    if change {
        yours["change"] = json!({ "id": id, "session": CHAT, "title": ASKED, "posted": true,
            "questions": [{ "key": "q0", "title": null, "question": ASKED, "multiple": false, "custom": false, "required": true, "picked": words,
                "options": [{ "value": "In Redis", "label": "In Redis", "description": null }, { "value": "In memory", "label": "In memory", "description": null }] }],
            "shown": { "title": ASKED, "line": format!("You answered: {words}"), "about": "question", "waits": false, "no": "Cancel", "yes": "Change" } });
    }
    json!({ "type": "user", "id": id, "time": { "created": NOW - at }, "text": format!("{ASKED}\n{words}"), "metadata": { "kuvo": {
        "note": "askAnswer", "yourAnswer": yours, "news": [{ "title": ASKED, "status": "Answered", "said": format!("You · {words}") }] } } })
}

fn open(cx: &mut TestAppContext, stand_in: &StandIn) -> (Entity<Workspace>, &'static mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1080.), px(1000.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    read(&workspace, cx);
    (workspace, cx)
}

fn read(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once(CHAT, window, cx));
    cx.run_until_parked();
}

fn at(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = at(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

fn sent(stand_in: &StandIn, ask: &str) -> Vec<Value> {
    stand_in.seen_at("POST", &format!("kuvo/sessions/{CHAT}/asks/{ask}")).into_iter().map(|seen| seen.body.unwrap()).collect()
}

/// Your answer stands as your words, and another choice goes as a new answer: the card it's changed
/// on comes with what you picked, and put away it changes nothing.
#[gpui::test]
fn an_answer_is_your_message_and_can_be_changed(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_message(CHAT, step("m1", 9_000.0, json!([]), json!([{ "line": format!("Asked: {ASKED}"), "answer": "msg_ask_a" }])));
    stand_in.add_message(CHAT, answer("msg_ask_a", 8_000.0, ASKED, "In Redis", true));
    let (_workspace, cx) = open(cx, &stand_in);
    assert!(at(cx, "answer-asked-msg_ask_a").is_some() && at(cx, "answer-change-msg_ask_a").is_some());
    assert!(at(cx, "asked-m1-asked-msg_ask_a").is_none(), "right where it was asked, the answer says both");
    let (bubble, column) = (at(cx, "answer-change-msg_ask_a").unwrap(), at(cx, "entry-msg_ask_a").unwrap());
    assert!(bubble.left() > column.center().x, "on your side");
    assert!(at(cx, "ask-card").is_none());

    // Cancel, or Escape, leaves it as it was.
    click(cx, "answer-change-msg_ask_a");
    assert!(at(cx, "ask-card").is_some());
    click(cx, "ask-dismiss");
    assert!(at(cx, "ask-card").is_none());
    click(cx, "answer-change-msg_ask_a");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(at(cx, "ask-card").is_none() && at(cx, "ask-stack").is_none());
    assert_eq!(sent(&stand_in, "msg_ask_a"), Vec::<Value>::new());

    click(cx, "answer-change-msg_ask_a");
    click(cx, "ask-option-1");
    assert_eq!(sent(&stand_in, "msg_ask_a"), vec![json!({ "answers": { "q0": "In memory" } })]);
    assert!(at(cx, "ask-card").is_none());
}

/// An answer in your own words comes back as those words, to write on.
#[gpui::test]
fn an_answer_in_your_own_words_comes_back_as_them(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut own = answer("msg_ask_a", 8_000.0, ASKED, "At the edge", true);
    own["metadata"]["kuvo"]["yourAnswer"]["change"]["questions"][0]["custom"] = json!(true);
    stand_in.add_message(CHAT, own);
    let (_workspace, cx) = open(cx, &stand_in);
    click(cx, "answer-change-msg_ask_a");
    let field = at(cx, "ask-words").expect("the line for your own words is open");
    cx.simulate_click(field.center(), Modifiers::default());
    cx.simulate_keystrokes("end");
    cx.simulate_input(" too");
    cx.executor().advance_clock(Duration::from_millis(700));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(sent(&stand_in, "msg_ask_a"), vec![json!({ "answers": { "q0": "At the edge too" } })]);
}

/// Changed, the old answer stays without the way to change it, and the new one has it.
#[gpui::test]
fn a_changed_answer_leaves_the_old_one(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_message(CHAT, answer("msg_ask_a", 8_000.0, ASKED, "In Redis", false));
    stand_in.add_message(CHAT, step("m2", 7_000.0, says("Done."), json!([])));
    stand_in.add_message(CHAT, answer("msg_ask_b", 6_000.0, &format!("Changed: {ASKED}"), "In memory", true));
    let (_workspace, cx) = open(cx, &stand_in);
    assert!(at(cx, "answer-asked-msg_ask_a").is_some() && at(cx, "answer-change-msg_ask_a").is_none());
    assert!(at(cx, "answer-change-msg_ask_b").is_some());
}

/// Other things between the question and its answer: where it was asked keeps a line.
#[gpui::test]
fn where_it_was_asked_keeps_a_line(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_message(CHAT, step("m1", 9_000.0, says("One thing first."), json!([{ "line": format!("Asked: {ASKED}"), "answer": "msg_ask_a" }])));
    stand_in.add_message(CHAT, step("m2", 8_500.0, says("Meanwhile I moved the counter."), json!([])));
    stand_in.add_message(CHAT, answer("msg_ask_a", 8_000.0, ASKED, "In Redis", true));
    let (_workspace, cx) = open(cx, &stand_in);
    let line = at(cx, "asked-m1-asked-msg_ask_a").expect("a line where it was asked");
    assert!(line.bottom() < at(cx, "answer-asked-msg_ask_a").unwrap().top());
}

/// A long question where it was asked is cut off inside the column, its mark where the lines around
/// it have theirs, and pressing it goes to the answer.
#[gpui::test]
fn a_long_question_stays_inside_the_column(cx: &mut TestAppContext) {
    const LONG: &str = "The second update address is asked when GitHub can't be reached or answers 404. If GitHub blocks the repository, should Kuvo ask the second address right away, wait an hour, or tell the person first and leave it to them?";
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_message(CHAT, step("m1", 9_000.0, says("One thing first."), json!([{ "line": format!("Asked: {LONG}"), "answer": "msg_ask_a" }])));
    stand_in.add_message(CHAT, json!({ "type": "user", "id": "m2", "time": { "created": NOW - 8_700.0 }, "text": "[From &Forms] Same bug.",
        "metadata": { "kuvo": { "parts": { "words": "The form has the same bug.", "mail": { "name": "Forms", "session": "ses_sub" } } } } }));
    stand_in.add_message(CHAT, step("m3", 8_500.0, says("Meanwhile I moved the counter."), json!([])));
    stand_in.add_message(CHAT, answer("msg_ask_a", 8_000.0, LONG, "Right away", true));
    let (_workspace, cx) = open(cx, &stand_in);
    for width in [560., 820., 1600.] {
        cx.simulate_resize(size(px(width), px(1000.)));
        cx.run_until_parked();
        let (row, button, words) = (at(cx, "asked-m1-asked-msg_ask_a-row").unwrap(), at(cx, "asked-m1-asked-msg_ask_a").unwrap(), at(cx, "asked-m1-asked-msg_ask_a-label").unwrap());
        assert!(button.right() <= row.right() && words.right() <= row.right(), "at {width}: {words:?} in {row:?}");
        assert!(words.size.width > row.size.width * 0.8, "at {width} it takes the room there is: {words:?} in {row:?}");
        // (Its own padding hangs past the column, so its mark starts at the edge and the words right after it.)
        assert!(button.left() < row.left() && words.left() - row.left() < px(24.), "at {width}: {words:?} in {row:?}");
    }
}

/// The card after one you answered takes no press for a moment: the second of two quick ones was
/// meant for the first.
#[gpui::test]
fn the_next_card_takes_no_press_meant_for_the_one_before(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let ask = |id: &str, question: &str| json!({ "id": id, "kind": "question", "session": CHAT, "title": question, "posted": true,
        "questions": [{ "key": "q0", "title": null, "question": question, "multiple": false, "custom": false, "required": true,
            "options": [{ "value": "Yes", "label": "Yes", "description": null }, { "value": "No", "label": "No", "description": null }] }] });
    stand_in.set_asks(CHAT, vec![ask("frm_one", "Ship it?"), ask("frm_two", "Tell the testers?")]);
    let (_workspace, cx) = open(cx, &stand_in);
    click(cx, "ask-option-0");
    assert_eq!(sent(&stand_in, "frm_one").len(), 1);
    click(cx, "ask-option-0");
    assert_eq!(sent(&stand_in, "frm_two"), Vec::<Value>::new());
    cx.executor().advance_clock(Duration::from_millis(450));
    click(cx, "ask-option-0");
    assert_eq!(sent(&stand_in, "frm_two").len(), 1);
}

/// A project you said yes to: Open starts a session in it.
#[gpui::test]
fn a_made_project_opens(cx: &mut TestAppContext) {
    const WEBSITE: &str = "/Users/sam/Projects/website";
    let stand_in = StandIn::at(Replies::Never, NOW);
    let record = |id: &str, open: Option<&str>| {
        let mut card = json!({ "id": id, "kind": "project", "title": "Project website", "changes": [], "words": "Made at ~/Projects/website on This Mac." });
        if let Some(open) = open { card["open"] = json!(open); }
        json!({ "type": "user", "id": format!("msg_{id}"), "time": { "created": NOW - 8_000.0 }, "text": "The project is made.", "metadata": { "kuvo": { "proposal": card } } })
    };
    stand_in.add_message(CHAT, record("made", Some(&format!("project:{WEBSITE}"))));
    stand_in.add_message(CHAT, record("later", Some("planet:mars")));
    let (workspace, cx) = open(cx, &stand_in);
    assert!(at(cx, "proposed-later-open").is_none(), "what a newer computer names can't be opened here");
    click(cx, "proposed-made-open");
    workspace.read_with(cx, |workspace, _| {
        assert_eq!(workspace.landing_place(), kuvo_box::models::StartIn::Project(WEBSITE.into()));
    });
}

/// What a session it started asks shows in the chat too, with the way to that session.
#[gpui::test]
fn an_ask_from_a_session_it_started_opens_that_session(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut ask = json!({ "id": "frm_far", "kind": "question", "session": "ses_api", "title": "Question", "posted": false,
        "questions": [{ "key": "q0", "title": null, "question": "Keep the old route?", "multiple": false, "custom": false, "required": true,
            "options": [{ "value": "Yes", "label": "Yes", "description": null }, { "value": "No", "label": "No", "description": null }] }],
        "shown": { "title": "Keep the old route?", "line": "In Fix the upload tests: Codex asks", "about": "question", "waits": true,
            "from": { "name": "Codex", "provider": "codex-cli" }, "in": { "session": "ses_api", "title": "Fix the upload tests" } } });
    stand_in.set_asks(CHAT, vec![ask.clone()]);
    let (workspace, cx) = open(cx, &stand_in);
    click(cx, "ask-place");
    let session = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).session().to_owned());
    assert_eq!(session, "ses_api");
    // (In its own conversation there's nowhere else to go.)
    ask["shown"].as_object_mut().unwrap().remove("in");
    stand_in.set_asks(CHAT, vec![ask]);
    read(&workspace, cx);
    assert!(at(cx, "ask-card").is_some() && at(cx, "ask-place").is_none());
}
