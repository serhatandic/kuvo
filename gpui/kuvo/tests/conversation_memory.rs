//! Real window, made-up transcript from the stand-in and the same page updates as a live follow.
use std::sync::Arc;

use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use kuvo::Workspace;
use kuvo::stand_in::{Replies, StandIn};
use kuvo_box::{BoxClient, Conversation, ConversationUpdate, Where, pictures::Source};
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.;
const SESSION: &str = "ses_signup";

fn open(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(StandIn::at(Replies::Never, NOW));
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(800.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_read_at_once(SESSION, window, cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

fn page(id: &str) -> ConversationUpdate {
    let mut chat = Conversation::new(SESSION, Where::Agents);
    let image = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let row = json!({"type":"user", "id":id, "time":{"created": NOW}, "text":"This screen",
        "files":[{"mime":"image/png", "name":"screen.png", "data":image}]});
    chat.catch_up(vec![serde_json::from_value(row).unwrap()], None, &[], Some(false));
    ConversationUpdate::Conversation(chat)
}

#[gpui::test]
fn pages_left_behind_release_their_pictures(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    view.update(cx, |view, cx| view.take(page("first"), cx));
    cx.run_until_parked();
    let first = view.read_with(cx, |view, _| {
        let Source::Inline(data) = &view.all_pictures()[0].source else { panic!("inline picture") };
        Arc::downgrade(data)
    });
    assert!(first.upgrade().is_some());
    view.update(cx, |view, cx| view.take(page("second"), cx));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.all_pictures()[0].id.clone()), "second#0");
    assert!(first.upgrade().is_none(), "a picture of a message outside the loaded pages is still held");
}

#[gpui::test]
fn changing_chats_releases_the_previous_view_and_picture(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    view.update(cx, |view, cx| view.take(page("first"), cx));
    cx.run_until_parked();
    let picture = view.read_with(cx, |view, _| {
        let Source::Inline(data) = &view.all_pictures()[0].source else { panic!("inline picture") };
        Arc::downgrade(data)
    });
    let previous = view.downgrade();
    drop(view);
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_dark", window, cx));
    cx.run_until_parked();
    assert!(previous.upgrade().is_none(), "previous conversation still alive");
    assert!(picture.upgrade().is_none(), "previous picture still alive");
}
