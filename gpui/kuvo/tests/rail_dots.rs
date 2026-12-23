//! The rail's quiet dots, against the stand-in box: blue where something waits on you, grey where
//! something new you haven't opened is, nothing otherwise; never a count. The dot sits on the
//! icon, whether its area is open or not.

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
        workspace.show_area(Area::Bots, window, cx);
        workspace.show_area(area, window, cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn dot(cx: &mut VisualTestContext, area: &str) -> Option<&'static str> {
    if bounds(cx, &format!("rail-{area}-dot-needs-you")).is_some() {
        Some("needs-you")
    } else if bounds(cx, &format!("rail-{area}-dot-new")).is_some() {
        Some("new")
    } else {
        None
    }
}

fn quiet() -> StandIn {
    let stand_in = StandIn::at(Replies::Never, NOW);
    for bot in ["bot_mira", "bot_inbox", "bot_release", "bot_docs"] {
        stand_in.set_bot_now(bot, json!({ "working": 0, "asking": 0, "state": "idle", "since": NOW - 3_600_000. }));
    }
    for id in ["ses_cms", "ses_limits", "ses_move"] {
        stand_in.set_facts(id, |facts| {
            facts.as_object_mut().map(|facts| facts.remove("asked"));
        });
    }
    stand_in
}

#[gpui::test]
fn opening_the_one_new_thing_leaves_the_rail_plain(cx: &mut TestAppContext) {
    let (_workspace, cx) = open(cx, quiet(), Area::Bots);
    // Only a group chat has something you haven't read: its row says so, and Bots' icon once
    // you're elsewhere.
    assert_eq!(dot(cx, "bots"), None);
    assert_eq!((dot(cx, "sessions"), dot(cx, "queue")), (None, None));
    let at = bounds(cx, "group-grp_launch").expect("the chat's row");
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
    for area in ["bots", "sessions", "queue"] {
        assert_eq!(dot(cx, area), None, "{area}");
    }
}

#[gpui::test]
fn a_finished_bot_and_an_unread_session_show_blue_dots(cx: &mut TestAppContext) {
    let stand_in = quiet();
    stand_in.set_bot_now("bot_release", json!({ "working": 0, "asking": 0, "state": "done", "since": NOW - 300_000. }));
    stand_in.set_facts("ses_dark", |facts| facts["unread"] = json!(NOW - 8. * 60_000.));
    let (_workspace, cx) = open(cx, stand_in, Area::Queue);
    assert_eq!(dot(cx, "bots"), Some("new"));
    assert_eq!(dot(cx, "sessions"), Some("new"));
}

/// A bot's reply you haven't read, with a session of its still at work: its row says the work, so
/// the rail doesn't point at news no row shows.
#[gpui::test]
fn a_finished_bot_with_a_session_at_work_shows_no_blue_dot_until_that_ends(cx: &mut TestAppContext) {
    for (working, shown) in [(1, None), (0, Some("new"))] {
        let stand_in = quiet();
        stand_in.set_bot_now("bot_release", json!({ "working": working, "asking": 0, "state": "done", "since": NOW - 300_000. }));
        let (workspace, cx) = open(cx, stand_in, Area::Bots);
        // (The group chat's own news, read.)
        let at = bounds(cx, "group-grp_launch").expect("the chat's row");
        cx.simulate_click(at.center(), Modifiers::default());
        cx.run_until_parked();
        workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Queue, window, cx));
        cx.run_until_parked();
        assert_eq!(dot(cx, "bots"), shown, "{working} at work");
    }
}

#[gpui::test]
fn a_question_waiting_shows_over_whats_new_and_not_on_the_open_area(cx: &mut TestAppContext) {
    let stand_in = quiet();
    stand_in.set_bot_now("bot_release", json!({ "working": 0, "asking": 0, "state": "done", "since": NOW - 300_000. }));
    stand_in.set_bot_now("bot_inbox", json!({ "working": 0, "asking": 1, "state": "needsYou", "since": NOW - 600_000. }));
    let (workspace, cx) = open(cx, stand_in, Area::Bots);
    assert_eq!(dot(cx, "bots"), None, "the list open says it on its row");
    workspace.update_in(cx, |workspace, window, cx| workspace.toggle_sidebar(window, cx));
    cx.run_until_parked();
    assert_eq!(dot(cx, "bots"), Some("needs-you"), "folded away, its icon says it");
    let icon = bounds(cx, "rail-bots").expect("the Bots button");
    let at = bounds(cx, "rail-bots-dot-needs-you").expect("its dot");
    assert!(at.origin.x > icon.center().x && at.origin.y < icon.center().y, "at the icon's top-right: {at:?} on {icon:?}");
    assert!(at.bottom_right().x <= icon.bottom_right().x && at.origin.y >= icon.origin.y, "inside its tile: {at:?} on {icon:?}");
}

/// A computer started again can't count what waits on you for a moment: the dot kept from before
/// shows as when last checked (quieter, saying so), never as now and never gone as if none; the
/// box's next count makes it as before.
#[gpui::test]
fn a_dot_kept_while_its_computer_starts_shows_as_last_checked_until_it_counts_again(cx: &mut TestAppContext) {
    let stand_in = quiet();
    stand_in.set_bot_now("bot_inbox", json!({ "working": 0, "asking": 1, "state": "needsYou", "since": NOW - 600_000. }));
    let (workspace, cx) = open(cx, stand_in.clone(), Area::Sessions);
    assert_eq!(dot(cx, "bots"), Some("needs-you"));
    assert!(bounds(cx, "rail-bots-dot-unconfirmed").is_none());

    stand_in.starting(true);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert_eq!(dot(cx, "bots"), Some("needs-you"), "kept, not gone as if nothing waits");
    assert!(bounds(cx, "rail-bots-dot-unconfirmed").is_some(), "as last checked");

    stand_in.starting(false);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert_eq!(dot(cx, "bots"), Some("needs-you"));
    assert!(bounds(cx, "rail-bots-dot-unconfirmed").is_none(), "confirmed again");
}

/// Started with nothing counted yet: no dot is made up, and none is marked.
#[gpui::test]
fn a_computer_starting_with_nothing_counted_shows_no_dot(cx: &mut TestAppContext) {
    let stand_in = quiet();
    stand_in.set_bot_now("bot_inbox", json!({ "working": 0, "asking": 1, "state": "needsYou", "since": NOW - 600_000. }));
    stand_in.starting(true);
    let (_workspace, cx) = open(cx, stand_in, Area::Sessions);
    // (Its unread group chat's blue dot is the rows' own, not a count.)
    assert_ne!(dot(cx, "bots"), Some("needs-you"), "nothing counted, nothing said to wait");
    assert!(bounds(cx, "rail-bots-dot-unconfirmed").is_none());
}

/// The rail's Work Queue count is the box's (#5622): it keeps when the Work Queue was last opened
/// on its computer. Opening it tells the box, and the dot goes once the box counts none.
#[gpui::test]
fn the_queues_dot_is_the_boxs_count_and_opening_the_queue_tells_the_box(cx: &mut TestAppContext) {
    let stand_in = quiet();
    stand_in.queue_says("Nothing is open now.", 2);
    let (_workspace, cx) = open(cx, stand_in.clone(), Area::Bots);
    assert_eq!(dot(cx, "queue"), Some("needs-you"), "the box counts two, whatever this app last kept");
    let at = bounds(cx, "rail-queue").expect("the Work Queue's button");
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(stand_in.seen_at("POST", "kuvo/work-queue/seen").len(), 1);
    assert_eq!(dot(cx, "queue"), None);
}
