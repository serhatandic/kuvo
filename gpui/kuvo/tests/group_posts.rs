//! A bot's turn in one of its group chats, as its own conversation shows it (#5290): a line of
//! what the others said, then its answer once, as a line "To <chat>" as its box marks it posted;
//! its › opens that chat. A PASS, posted nowhere, is no line. Against the stand-in box.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;

fn card(id: &str, at: f64, said: &str) -> Value {
    json!({ "type": "user", "id": id, "time": { "created": at }, "text": format!("[Group chat \"Launch crew\", with the user, Release Captain and you.]\n\n{said}"),
        "metadata": { "kuvo": { "news": [{ "title": "Launch crew", "said": said, "group": "grp_launch" }] } } })
}

fn answer(id: &str, at: f64, text: &str, posted: Option<Value>) -> Value {
    let mut row = json!({ "type": "assistant", "id": id, "time": { "created": at, "completed": at + 1_000.0 }, "agent": "build", "finish": "stop", "content": [{ "type": "text", "text": text }] });
    if let Some(posted) = posted {
        row["metadata"] = json!({ "kuvo": { "posted": posted } });
    }
    row
}

fn stage() -> StandIn {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_facts("ses_dark", |facts| facts["title"] = json!("Mira"));
    stand_in.add_message("ses_dark", card("u1", NOW - 60_000.0, "User: Can we ship on Friday?"));
    stand_in.add_message("ses_dark", answer("a1", NOW - 59_000.0, "Friday works. What I need from you: the go for the release notes.", Some(json!({ "group": "grp_launch", "title": "Launch crew" }))));
    stand_in.add_message("ses_dark", json!({ "type": "idle", "id": "i1", "time": { "created": NOW - 58_000.0 }, "outcome": "succeeded" }));
    stand_in.add_message("ses_dark", card("u2", NOW - 30_000.0, "Release Captain: Agreed, Friday."));
    stand_in.add_message("ses_dark", answer("a2", NOW - 29_000.0, "PASS", None));
    stand_in.add_message("ses_dark", json!({ "type": "idle", "id": "i2", "time": { "created": NOW - 28_000.0 }, "outcome": "succeeded" }));
    stand_in
}

/// Answers whose words are split around a tool call, end with a blank block, or went to a chat this
/// computer doesn't list.
fn shapes() -> StandIn {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_facts("ses_dark", |facts| facts["title"] = json!("Mira"));
    let posted = |group: &str| json!({ "kuvo": { "posted": { "group": group, "title": "Launch crew" } } });
    stand_in.add_message("ses_dark", card("u1", NOW - 60_000.0, "User: Did the tests pass?"));
    stand_in.add_message("ses_dark", json!({ "type": "assistant", "id": "a1", "time": { "created": NOW - 59_000.0, "completed": NOW - 58_000.0 }, "agent": "build", "finish": "stop", "metadata": posted("grp_launch"), "content": [
        { "type": "text", "text": "Let me look." },
        { "type": "tool", "id": "t1", "name": "read", "state": { "status": "completed", "input": { "filePath": "/Users/sam/Projects/website/ci.log" } } },
        { "type": "text", "text": "All 10 pass." },
        { "type": "text", "text": "\n" }
    ] }));
    stand_in.add_message("ses_dark", json!({ "type": "idle", "id": "i1", "time": { "created": NOW - 57_000.0 }, "outcome": "succeeded" }));
    stand_in.add_message("ses_dark", card("u2", NOW - 30_000.0, "User: And on the other computer?"));
    stand_in.add_message("ses_dark", answer("a2", NOW - 29_000.0, "Also fine.", Some(json!({ "group": "grp_elsewhere", "title": "Ops" }))));
    stand_in.add_message("ses_dark", json!({ "type": "idle", "id": "i2", "time": { "created": NOW - 28_000.0 }, "outcome": "succeeded" }));
    stand_in
}

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1080.), px(1400.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_read_at_once("ses_dark", window, cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

#[gpui::test]
fn a_bots_group_answer_shows_once_as_a_line_to_the_chat_and_it_opens_the_chat(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, stage());
    // One line for each turn, of what the others said; the answer under it, as a line to the chat.
    let first = bounds(cx, "letter-u1-0").expect("the group's line");
    let next = bounds(cx, "letter-u2-0").expect("the next turn's line");
    assert!(bounds(cx, "letter-u1-1").is_none() && bounds(cx, "letter-u2-1").is_none(), "one line a turn");
    let answer = bounds(cx, "letter-a1-0").expect("the answer, to the chat");
    assert!(first.bottom() < answer.top() && answer.bottom() < next.top(), "the answer sits under its turn, before the next");
    // A PASS went nowhere: a plain reply.
    assert!(bounds(cx, "letter-a2-0").is_none());
    let mark = bounds(cx, "open-a1-0").expect("its ›");
    cx.simulate_click(mark.center(), Modifiers::default());
    cx.run_until_parked();
    let (area, picked) = workspace.read_with(cx, |workspace, cx| {
        (workspace.area(), workspace.area_view(Area::Bots).and_then(|view| view.read(cx).selected().map(str::to_owned)))
    });
    assert_eq!(area, Area::Bots);
    assert_eq!(picked.as_deref(), Some("group:grp_launch"));
}

#[gpui::test]
fn all_the_answers_words_are_one_line_and_a_chat_not_here_isnt_opened(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, shapes());
    // All its words went to the chat, joined, as its box posts them: one line, after the tool call
    // (a blank block after them shows nothing).
    let line = bounds(cx, "letter-a1-0").expect("its words, to the chat");
    assert!(bounds(cx, "entry-a1#2").is_none(), "one line, not split at the tool call");
    let steps = bounds(cx, "entry-a1#1").expect("what it did");
    let next = bounds(cx, "letter-u2-0").expect("the next line");
    assert!(steps.bottom() <= line.top() && line.bottom() < next.top());
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    view.update(cx, |view, cx| view.toggle(kuvo::entries::Fold::Card("a1".into(), 0), cx));
    cx.run_until_parked();
    let text = view.read_with(cx, |view, _| view.message_text(view.entries().iter().position(|entry| entry.key() == "a1").unwrap()));
    assert!(text.contains("Let me look.") && text.contains("All 10 pass."), "opened, all its words: {text:?}");
    // A chat this computer doesn't list (its chats read once Bots was shown) stays where you
    // are, rather than opening as gone.
    let rail = bounds(cx, "rail-bots").expect("the rail");
    cx.simulate_click(rail.center(), Modifiers::default());
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_dark", window, cx));
    cx.run_until_parked();
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Sessions);
    let elsewhere = bounds(cx, "open-a2-0").expect("still a line to it");
    cx.simulate_click(elsewhere.center(), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Sessions);
}
