//! First second of activity on B, seen on A through the two-box fixture.
#[path = "../../kuvo_box/tests/two_computers/harness.rs"]
mod harness;

use std::time::Duration;
use gpui::{Focusable as _, TestAppContext, VisualTestContext, px, size};
use harness::{TwoComputers, until};
use kuvo::workspace::Workspace;
use kuvo_box::models::StartIn;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

#[gpui::test]
fn first_mark_across_computers(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let two = TwoComputers::start();
    let home = two.app();
    home.set_welcomed(true).unwrap();
    let wait = Duration::from_secs(60);
    two.agents("B", "agents.script", json!(["Check this build", [{"until":"finish"}]]));
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let window = cx.add_window(move |window, cx| Workspace::new(home, true, window, cx));
    let w = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1100.), px(900.)));
    until("B in Runs on", wait, || {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        w.read_with(cx, |w, _| w.runs_on().iter().any(|row| row.computer.id == two.b.key && !row.away).then_some(()))
    });
    w.update_in(cx, |w, window, cx| {
        w.new_session(None, window, cx);
        w.toggle_sidebar(window, cx);
    });
    let landing = w.read_with(cx, |w, _| w.landing().clone());
    landing.update(cx, |c, cx| c.pick_computer(Some(two.b.key.clone()), cx));
    cx.run_until_parked();
    w.update(cx, |w, cx| w.pick_place(StartIn::Chat, cx));
    let model = until("B's scripted agent", wait, || {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        landing.read_with(cx, |c, _| c.menu_models().into_iter().find(|m| m.provider_id == "antigravity"))
    });
    let field = landing.update(cx, |c, cx| {
        assert_eq!(c.runs_on(), Some(two.b.key.as_str()));
        c.pick(model.reference(), cx);
        c.field().clone()
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_input("Check this build");
    cx.simulate_keystrokes("enter");
    let mut frame = 0;
    let mut seen = 0;
    until("one second of activity on B", wait, || {
        cx.run_until_parked();
        assert!(cx.debug_bounds("working-face").is_none(), "face at {frame}");
        if cx.debug_bounds("working-row").is_some() {
            assert!(cx.debug_bounds("working-mark-antigravity").is_some(), "wrong mark at {frame}");
            seen += 1;
        }
        frame += 1;
        cx.executor().advance_clock(Duration::from_micros(16667));
        cx.update(|window, cx| window.simulate_next_frame(cx));
        (seen >= 61).then_some(())
    });
    let owner = w.read_with(cx, |w, _| w.client_for(w.opened().unwrap()).unwrap());
    assert!(owner.same_connection(&two.b_from_a()));
    eprintln!("Checked {frame} frames from Send including {seen} frames with B's agent mark.");
    two.agents("B", "agents.go", json!(["finish"]));
    cx.update(|window, _| window.remove_window());
}

/// B keeps the bot open throughout. A edits and takes a message back
/// without finishing the running turn or forcing either client to reopen.
#[gpui::test]
fn taking_back_on_a_clears_the_open_bot_on_b(cx: &mut TestAppContext) {
    use kuvo_box::{BoxClient, Delivery, Draft};
    use kuvo_box::queue::DeliveryBox;
    cx.executor().allow_parking();
    let two = TwoComputers::start();
    let wait = Duration::from_secs(30);
    let bot = "bot_taking_back";
    let session = "ses_taking_back";
    harness::a_bot_on_b(&two, bot, session);
    let home = two.on_b();
    home.set_welcomed(true).unwrap();
    let owner = two.b_from_a();
    until("A to see B's bot", wait, || owner.where_is(session).ok());
    two.agents("B", "agents.script", json!(["First", [
        {"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Started."}}},
        {"until":"finish"}
    ]]));
    let a = DeliveryBox::new(two.app(), Some(two.b.key.clone()));
    a.send(session, &Draft::new(BoxClient::new_id(), "First"), None).unwrap();
    until("the running turn", wait, || home.open_conversation(session, 10).ok()?.page.data.iter()
        .any(|row| matches!(row, kuvo_box::messages::Message::Assistant(_))).then_some(()));
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let window = cx.add_window(move |window, cx| Workspace::new(home, true, window, cx));
    let w = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1100.), px(900.)));
    let view = w.update_in(cx, |w, window, cx| {
        w.drop_opening(cx);
        w.open_bot_chat(bot, session, None, window, cx);
        w.bot_chat().unwrap().1.clone()
    });
    let id = BoxClient::new_id();
    let queued: &'static str = Box::leak(format!("queued-{id}").into_boxed_str());
    let sent: &'static str = Box::leak(format!("entry-{id}").into_boxed_str());
    let mut draft = Draft::new(id.clone(), "Next");
    draft.delivery = Delivery::Queue;
    a.send(session, &draft, None).unwrap();
    let frame = |cx: &mut VisualTestContext| {
        cx.executor().advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
        assert!(cx.debug_bounds(sent).is_none(), "a take-back was drawn as a send");
        view.read_with(cx, |v, cx| v.queue_shown(cx))
    };
    until("B to draw the waiting message", wait, || {
        frame(cx);
        cx.debug_bounds(queued)
    });
    let edit = owner.open_queued(session, &id).unwrap();
    owner.save_queued(session, &id, "Revised", &[], edit.revision).unwrap();
    until("the revised words on B", wait, || {
        let shown = frame(cx);
        assert_eq!(shown.iter().filter(|row| row.id == id).count(), 1);
        shown.iter().any(|row| row.id == id && row.words == "Revised").then_some(())
    });
    owner.remove_queued_with_receipt(session, &id, None, false).unwrap();
    // A second queued message proves B received a newer complete list.
    let next = BoxClient::new_id();
    let mut draft = Draft::new(next.clone(), "Last");
    draft.delivery = Delivery::Queue;
    a.send(session, &draft, None).unwrap();
    until("B to receive the next queue", wait, || {
        frame(cx).iter().any(|row| row.id == next).then_some(())
    });
    until("the owner to list only the last message", wait, || {
        owner.queue(session).ok()?.items.filter(|rows| rows.len() == 1 && rows[0].id == next)
    });
    until("B's open chat to lose the row taken back on A", wait, || {
        let shown = frame(cx);
        (shown.len() == 1 && shown[0].id == next && cx.debug_bounds(queued).is_none()).then_some(())
    });
    owner.remove_queued_with_receipt(session, &next, None, false).unwrap();
    until("taking back the last message without another queue change", wait, || frame(cx).is_empty().then_some(()));
    two.agents("B", "agents.go", json!(["finish"]));
    cx.update(|window, _| window.remove_window());
}
