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
