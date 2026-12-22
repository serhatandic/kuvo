//! A long reply as someone reads it: its headings step down by a little (17, 15, 14), its lines sit
//! 22 apart, and your own message stands out from the page. Against the stand-in box.

use gpui::{Bounds, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{ActiveTheme as _, Appearance, TextRole, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const SESSION: &str = "ses_dark";
const REPLY: &str = "One line.\n\n# What's slow\n\nIt reads twice.\n\n## The fix\n\nRead once.\n\n### What I checked\n\nThe totals.";

fn open(cx: &mut TestAppContext, look: Appearance, messages: Vec<Value>) -> &mut VisualTestContext {
    let stand_in = StandIn::at(Replies::Never, NOW);
    for message in messages {
        stand_in.add_message(SESSION, message);
    }
    cx.update(|cx| {
        Theme::init(look, cx);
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
        workspace.open_read_at_once(SESSION, window, cx);
    });
    cx.run_until_parked();
    cx
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn drawn(cx: &mut VisualTestContext, selector: &str) -> Bounds<Pixels> {
    bounds(cx, selector).unwrap_or_else(|| panic!("{selector} is not drawn"))
}

fn asked() -> Value {
    json!({ "type": "user", "id": "u1", "time": { "created": NOW - 60_000.0 }, "text": "Why is the export slow?" })
}

fn replied(content: Value) -> Value {
    json!({ "type": "assistant", "id": "a1", "time": { "created": NOW - 59_000.0, "completed": NOW - 50_000.0 }, "agent": "build", "finish": "stop", "content": content })
}

#[gpui::test]
fn headings_step_down_and_lines_sit_apart(cx: &mut TestAppContext) {
    let cx = open(cx, Appearance::Light, vec![asked(), replied(json!([{ "type": "text", "text": REPLY }]))]);
    assert_eq!([TextRole::ReadingTitle, TextRole::ReadingHeading, TextRole::Reading].map(TextRole::size), [px(17.), px(15.), px(14.)]);
    // Each heading is one line of 22, with the space that sets it apart over it.
    for (at, over) in [(1, 12.), (3, 12.), (5, 4.)] {
        assert_eq!(drawn(cx, &format!("a1:0-heading-{at}")).size.height, px(22. + over), "heading {at}");
    }
    // Between two headings: a gap, one line of words, a gap.
    let (first, second) = (drawn(cx, "a1:0-heading-1"), drawn(cx, "a1:0-heading-3"));
    assert_eq!(second.top() - first.bottom(), px(12. + 22. + 12.));
}

#[gpui::test]
fn your_own_message_stands_out_in_light_and_dark(cx: &mut TestAppContext) {
    let cx = open(cx, Appearance::Light, vec![asked()]);
    for appearance in [Appearance::Light, Appearance::Dark] {
        cx.update(|window, cx| {
            Theme::init(appearance, cx);
            window.refresh();
        });
        cx.run_until_parked();
        let bubble = drawn(cx, "bubble-0");
        // One line of words, with its padding.
        assert_eq!(bubble.size.height, px(22. + 20.));
        cx.update(|window, cx| {
            let (fill, scale) = (cx.theme().colors.bubble, window.scale_factor());
            assert!(window.painted_quads().iter().any(|quad| quad.bounds == bubble.scale(scale) && quad.background.as_solid() == Some(fill)), "{appearance:?}: its fill");
        });
    }
}
