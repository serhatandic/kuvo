//! Icon-only marks say what they mean on hover, against the stand-in box: the rail's dots, a bot
//! row's status mark, a computer's dot (in Computers and in Settings) and a colour swatch. The
//! words are the box's where it says them (a computer's standing), else the app's own for the mark.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn, area: Area) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1000.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.show_area(area, window, cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

/// Rests the pointer on a mark and says whether its tooltip reads `words`.
fn says(cx: &mut VisualTestContext, mark: &str, words: &str) -> bool {
    let at = bounds(cx, mark).unwrap_or_else(|| panic!("{mark} isn't on screen")).center();
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    let said = bounds(cx, &format!("tooltip-{words}")).is_some();
    // (Off it again, so the next mark's tooltip is its own.)
    cx.simulate_mouse_move(gpui::point(px(1270.), px(990.)), None, Modifiers::default());
    cx.run_until_parked();
    said
}

/// A bot that asks you something, one at work and the computers the box lists: each mark says
/// what it means, and a dot on the rail says it beside the area's name.
#[gpui::test]
fn a_rows_marks_say_what_they_mean_on_hover(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_bot_now("bot_inbox", json!({ "working": 0, "asking": 1, "state": "needsYou", "since": NOW - 600_000. }));
    stand_in.set_bot_now("bot_mira", json!({ "working": 1, "asking": 0, "state": "working", "since": NOW - 60_000. }));
    let (_workspace, cx) = open(cx, stand_in, Area::Bots);
    for (mark, words) in [
        ("rail-bots-dot-needs-you", "Bots · Waiting on you"),
        ("bot-avatar-needs-you", "Waiting on you"),
        ("bot-avatar-at-work", "At work"),
    ] {
        assert!(says(cx, mark, words), "{mark} says “{words}” on hover");
    }

    click(cx, "rail-computers");
    for (mark, words) in [
        ("computer-dot-this", "Connected"),
        ("computer-dot-key_studio", "Can’t be reached"),
        ("computer-dot-key_devbox", "Connected"),
    ] {
        assert!(says(cx, mark, words), "{mark} says “{words}” on hover");
    }

    click(cx, "rail-settings");
    for (mark, words) in [("settings-computer-here-dot", "Connected"), ("settings-computer-key_studio-dot", "Can’t be reached")] {
        assert!(says(cx, mark, words), "{mark} says “{words}” on hover");
    }
}

/// A new label's colours are named on hover: the swatch alone is only a colour.
#[gpui::test]
fn a_colour_swatch_says_its_name_on_hover(cx: &mut TestAppContext) {
    let (_workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW), Area::Queue);
    click(cx, "new-label");
    assert!(says(cx, "color-violet", "Violet"));
    assert!(says(cx, "color-mint", "Mint"));
}
