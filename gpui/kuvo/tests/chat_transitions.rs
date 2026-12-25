//! Queue, runtime and transcript arrive independently in a bot chat on another computer.
use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use kuvo::conversation::{ConversationView, read_now};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::{BoxClient, Conversation, follow::ConversationUpdate, queue::Queue};
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.;
const SESSION: &str = "ses_releases";

fn remote() -> (BoxClient, Conversation) {
    let here = StandIn::at(Replies::Never, NOW);
    here.share_setup_lists();
    here.move_bot("bot_release", "devbox");
    here.set_elsewhere_session("bot_release", SESSION);
    let there = here.peer_box("key_devbox").unwrap();
    let chat = read_now(&BoxClient::new(there), SESSION).unwrap();
    (BoxClient::new(here), chat)
}

fn open(cx: &mut TestAppContext) -> (&mut VisualTestContext, Entity<ConversationView>, Conversation) {
    let (client, chat) = remote();
    cx.update(|cx| {
        Theme::init(Appearance::Dark, cx);
        kuvo::bind_keys(cx);
    });
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(800.)));
    let view = workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.show_area(kuvo::area::Area::Bots, window, cx);
        workspace.open_bot_chat("bot_release", SESSION, None, window, cx);
        workspace.bot_chat().unwrap().1.clone()
    });
    cx.run_until_parked();
    (cx, view, chat)
}

fn tools(chat: &mut Conversation, status: &str) {
    let mut rows = (0..20).map(|i| json!({"type":"user","id":format!("question-{i}"),
        "time":{"created":NOW-60000. + i as f64},"text":format!("Please check release {i}.")})).collect::<Vec<_>>();
    rows.push(json!({"type":"assistant","id":"answer","time":{"created":NOW-5000.},
        "content":[{"type":"text","text":"I’ll check the release and the latest merges."}]}));
    rows.push(json!({"type":"assistant","id":"checks","time":{"created":NOW-4000.},
        "content":[{"type":"tool","id":"read","name":"read","state":{"status":"completed","input":{"filePath":"notes.md"}}},
            {"type":"tool","id":"test","name":"shell","state":{"status":status,"input":{"command":"cargo test"}}}]}));
    chat.catch_up(rows.into_iter().rev().map(|row| serde_json::from_value(row).unwrap()).collect(), None, &[], Some(true));
}

fn wake(held: bool) -> Queue {
    serde_json::from_value(json!({"paused": false, "bar": { "idle": {}, "running": {} }, "items":[{"id":"wake","words":"Watch the merges",
        "from":"Wake-up","delivery":"steer","on":"engine","shownIn":"composer","held":held}]})).unwrap()
}

fn delivered(chat: &mut Conversation) {
    chat.messages.push(serde_json::from_value(json!({"type":"user","id":"wake",
        "time":{"created":NOW},"text":"Watch the merges"})).unwrap());
}

#[gpui::test]
fn a_tool_taking_over_the_work_indicator_keeps_earlier_messages_still(cx: &mut TestAppContext) {
    let (cx, view, mut chat) = open(cx);
    let positions = ["completed", "running", "completed"].map(|status| {
        tools(&mut chat, status);
        view.update(cx, |v, cx| v.take(ConversationUpdate::Conversation(chat.clone()), cx));
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| v.list().is_following()));
        cx.debug_bounds("entry-answer").unwrap().top()
    });
    assert_eq!(positions, [positions[0]; 3]);
}

#[gpui::test]
fn the_transcript_replaces_even_a_late_queue_copy(cx: &mut TestAppContext) {
    let (cx, view, mut chat) = open(cx);
    view.update(cx, |v, cx| v.take_queue(wake(true), cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("queued-wake").is_some());
    delivered(&mut chat);
    view.update(cx, |v, cx| v.take(ConversationUpdate::Conversation(chat), cx));
    cx.run_until_parked();
    view.update(cx, |v, cx| v.take_queue(wake(true), cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("entry-wake").is_some());
    assert!(cx.debug_bounds("queued-wake").is_none());
}

#[gpui::test]
fn reading_earlier_survives_work_and_queue_changes(cx: &mut TestAppContext) {
    let (cx, view, mut chat) = reading_up(cx);
    let anchor = cx.debug_bounds("entry-question-10").unwrap().top();
    for status in ["running", "completed"] {
        tools(&mut chat, status);
        view.update(cx, |v, cx| {
            v.take(ConversationUpdate::Conversation(chat.clone()), cx);
            v.take_queue(wake(false), cx);
        });
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("entry-question-10").unwrap().top(), anchor);
    }
    delivered(&mut chat);
    view.update(cx, |v, cx| v.take(ConversationUpdate::Conversation(chat), cx));
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("entry-question-10").unwrap().top(), anchor);
    assert!(!view.read_with(cx, |v, _| v.list().is_following()));
}

#[gpui::test]
fn a_queue_handoff_uses_the_new_composer_height_on_the_first_frame(cx: &mut TestAppContext) {
    let (cx, view, mut chat) = open(cx);
    tools(&mut chat, "completed");
    view.update(cx, |v, cx| {
        v.take(ConversationUpdate::Conversation(chat.clone()), cx);
        v.take_queue(wake(false), cx);
    });
    cx.run_until_parked();
    delivered(&mut chat);
    let first = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.take_queue(Queue { items: Some(vec![]), ..Default::default() }, cx);
            v.take(ConversationUpdate::Conversation(chat), cx);
        });
        window.refresh();
        window.draw(cx).clear(cx);
        window.painted_quads()
    });
    cx.run_until_parked();
    // The most recent question's bubble must already be at its final position
    // on the frame that first paints the delivered message.
    let settled = cx.debug_bounds("entry-question-19").unwrap().top();
    let scale = cx.update(|window, _| window.scale_factor());
    assert!(first.iter().any(|quad| quad.bounds.origin.y == settled.scale(scale)),
        "no bubble at {settled:?} in the handoff frame");
}

#[gpui::test]
fn a_late_queue_update_cannot_bring_back_an_invisible_wake(cx: &mut TestAppContext) {
    let (cx, view, mut chat) = open(cx);
    chat.messages.push(serde_json::from_value(json!({
        "type":"user", "id":"wake", "time":{"created":NOW}, "text":"Watch the merges",
        "metadata":{"kuvo":{"note":{"from":"Its sessions","line":"Still working"},"news":[]}}
    })).unwrap());
    view.update(cx, |v, cx| v.take(ConversationUpdate::Conversation(chat), cx));
    cx.run_until_parked();
    view.update(cx, |v, cx| v.take_queue(wake(true), cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("entry-wake").is_none());
    assert!(cx.debug_bounds("queued-wake").is_none());
}

fn reading_up(cx: &mut TestAppContext) -> (&mut VisualTestContext, Entity<ConversationView>, Conversation) {
    let (cx, view, mut chat) = open(cx);
    tools(&mut chat, "completed");
    view.update(cx, |v, cx| v.take(ConversationUpdate::Conversation(chat.clone()), cx));
    cx.run_until_parked();
    view.update(cx, |v, cx| {
        v.list().scroll_by(px(-340.));
        cx.notify();
    });
    cx.run_until_parked();
    assert!(!view.read_with(cx, |v, _| v.list().is_following()));
    (cx, view, chat)
}

#[gpui::test]
fn late_messages_commands_and_remeasurement_keep_the_same_line_in_view(cx: &mut TestAppContext) {
    let (cx, view, mut chat) = reading_up(cx);
    let top = cx.debug_bounds("entry-question-10").unwrap().top();
    let check = |chat: &Conversation, cx: &mut VisualTestContext| {
        view.update(cx, |v, cx| v.take(ConversationUpdate::Conversation(chat.clone()), cx));
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("entry-question-10").map(|row| row.top()), Some(top));
        assert!(!view.read_with(cx, |v, _| v.list().is_following()));
    };
    // A refresh fills in a report, which shows no row, and your message, between the previous reply
    // and the command already shown.
    chat.messages.insert(21, serde_json::from_value(json!({
        "type":"user","id":"report","time":{"created":NOW-4500.},"text":"[Session finished] Checks",
        "metadata":{"kuvo":{"note":{"from":"Its sessions","line":"Checks"},
            "news":[{"session":"ses_signup","title":"Checks","status":"finished","said":"Both failures fixed."}]}}
    })).unwrap());
    check(&chat, cx);
    chat.messages.insert(22, serde_json::from_value(json!({"type":"user","id":"asked","time":{"created":NOW-4300.},"text":"What failed?"})).unwrap());
    check(&chat, cx);
    let rows = |cx: &mut VisualTestContext| view.read_with(cx, |v, _| v.entries().iter().map(|row| row.key().to_string()).collect::<Vec<_>>());
    assert!(rows(cx).iter().any(|row| row == "asked") && rows(cx).iter().all(|row| row != "report"));
    chat.messages.insert(23, serde_json::from_value(json!({
        "type":"assistant","id":"command","time":{"created":NOW-4100.},
        "content":[{"type":"tool","id":"run","name":"shell","state":{"status":"completed","input":{"command":"git status"}}}]
    })).unwrap());
    check(&chat, cx);
    chat.apply(&json!({"type":"session.text.delta","data":{"sessionID":SESSION,"assistantMessageID":"answer","ordinal":0,"delta":"\n\nNo new failures."}}));
    check(&chat, cx);
    // One refresh changes both sides of the viewport and grows a row above it.
    chat.messages.insert(3, serde_json::from_value(json!({"type":"user","id":"late","time":{"created":NOW-59997.5},
        "text":"One more thing."})).unwrap());
    delivered(&mut chat);
    chat.messages[2] = serde_json::from_value(json!({"type":"user","id":"question-2","time":{"created":NOW-59998.},
        "text":"More details.\n".repeat(16)})).unwrap();
    chat.catch_up(chat.messages.iter().rev().cloned().collect(), None, &[], Some(true));
    check(&chat, cx);
}

#[gpui::test]
fn sending_while_reading_above_returns_to_live_replies(cx: &mut TestAppContext) {
    use gpui::Focusable;
    let (cx, view, mut chat) = reading_up(cx);
    let field = view.read_with(cx, |v, cx| v.composer().read(cx).field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_input("Check again");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.list().is_following()));
    delivered(&mut chat);
    view.update(cx, |v, cx| v.take(ConversationUpdate::Conversation(chat), cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("entry-wake").unwrap().bottom() <= cx.debug_bounds("composer-card").unwrap().top());
    assert!(view.read_with(cx, |v, _| v.list().is_following()));
}

#[gpui::test]
fn jumping_to_latest_supersedes_a_saved_position_still_loading(cx: &mut TestAppContext) {
    let (cx, view, mut chat) = reading_up(cx);
    view.update(cx, |v, cx| v.read_from(&kuvo::yours::ReadAt { row: "older".into(), offset: 0. }, cx));
    cx.run_until_parked();
    let jump = cx.debug_bounds("jump-to-latest").unwrap().center();
    cx.simulate_click(jump, gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.list().is_following()));

    chat.messages.insert(0, serde_json::from_value(json!({
        "type":"user","id":"older","time":{"created":NOW-70000.},"text":"Back in the previous page."
    })).unwrap());
    delivered(&mut chat);
    view.update(cx, |v, cx| v.take(ConversationUpdate::Conversation(chat), cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.list().is_following()));
    assert!(cx.debug_bounds("entry-wake").unwrap().bottom() <= cx.debug_bounds("composer-card").unwrap().top());
}
