//! The first-launch usage note (#222) and the app's own events, against the stand-in box (nothing
//! real is reached): a card at the window's corner where this computer's box says it's due (a
//! fresh install once its first minutes are over, or an install from before the note), in nothing's way;
//! Learn more leaves it be; Turn Off tells the box sharing's off, its close or its time (counted
//! only while it's looked at) that it was shown, sharing left on. And the app's events go
//! through that box.

use std::time::Duration;

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::Home;
use kuvo::area::Area;
use kuvo::stand_in::first_run::Scenario;
use kuvo::stand_in::{Replies, StandIn};
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

mod support;
use support::run_for;

const NOW: f64 = 1_794_650_000_000.0;

fn before_read<'a>(cx: &'a mut TestAppContext, stand_in: StandIn, folder: &std::path::Path) -> (Entity<Home>, &'a mut VisualTestContext) {
    let file = Some(folder.join(kuvo::yours::FILE));
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
        kuvo::yours::init(file, cx);
    });
    let boxes = kuvo::home::stand_in_boxes(stand_in);
    let first = boxes.nearest().expect("the nearest box");
    let window = cx.add_window(move |window, cx| Home::new(boxes, first, false, window, cx));
    let home = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(800.)));
    // (Kuvo's window in front, as it opens.)
    cx.update(|window, _| window.activate_window());
    (home, cx)
}

fn open<'a>(cx: &'a mut TestAppContext, stand_in: StandIn, folder: &std::path::Path) -> (Entity<Home>, &'a mut VisualTestContext) {
    let (home, cx) = before_read(cx, stand_in, folder);
    home.update_in(cx, |home, _, cx| {
        home.set_now(NOW, cx);
        home.read_at_once(cx);
    });
    cx.run_until_parked();
    (home, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    bounds(cx, selector).is_some()
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

/// What the app told the box of the switch (`PUT kuvo/analytics`), in order.
fn told(stand_in: &StandIn) -> Vec<Value> {
    stand_in.seen_at("PUT", "kuvo/analytics").into_iter().filter_map(|seen| seen.body).collect()
}

/// The app's events the box was handed (`POST kuvo/analytics/events`), in order.
fn events(stand_in: &StandIn) -> Vec<Value> {
    stand_in.seen_at("POST", "kuvo/analytics/events").into_iter().filter_map(|seen| seen.body).flat_map(|body| body["events"].as_array().cloned().unwrap_or_default()).collect()
}

fn folder() -> tempfile::TempDir {
    tempfile::tempdir().expect("a folder of the test's own")
}

#[gpui::test]
fn turn_off_in_the_note_switches_sharing_off_there(cx: &mut TestAppContext) {
    let folder = folder();
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.analytics_unnoted();
    let (_home, cx) = open(cx, stand_in.clone(), folder.path());
    click(cx, "usage-note-turn-off");
    assert!(!shown(cx, "usage-note"));
    assert_eq!(told(&stand_in), vec![json!({ "enabled": false, "noted": true })], "in one go: shown, and off");
}

#[gpui::test]
fn a_fresh_install_shows_it_once_its_first_minutes_are_over(cx: &mut TestAppContext) {
    let folder = folder();
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    stand_in.analytics_unnoted();
    let (home, cx) = open(cx, stand_in.clone(), folder.path());
    let workspace = home.read_with(cx, |home, _| home.workspace().clone());
    assert!(workspace.read_with(cx, |workspace, _| workspace.opening().is_some()), "the first minutes first");
    assert!(!shown(cx, "usage-note"), "never over them");
    workspace.update(cx, |workspace, cx| workspace.drop_opening(cx));
    cx.run_until_parked();
    assert!(shown(cx, "usage-note"), "then the note");
    click(cx, "usage-note-close");
    assert_eq!(told(&stand_in), vec![json!({ "noted": true })]);
}

/// The first minutes end in Chief's chat with what he asks first: the note would be over the field to
/// answer him in, so it comes once he has answered in turn, or as another page is opened.
#[gpui::test]
fn it_waits_until_chief_has_answered_once(cx: &mut TestAppContext) {
    for elsewhere in [false, true] {
        let folder = folder();
        let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Mixed);
        stand_in.with_chief(true);
        stand_in.analytics_unnoted();
        let (home, cx) = open(cx, stand_in.clone(), folder.path());
        let workspace = home.read_with(cx, |home, _| home.workspace().clone());
        let opening = workspace.read_with(cx, |workspace, _| workspace.opening().cloned()).expect("the first minutes");
        opening.update(cx, |opening, cx| opening.start(cx));
        run_for(cx, 4.);
        assert!(workspace.read_with(cx, |workspace, _| workspace.opening().is_none()) && shown(cx, "first-jobs"));
        assert!(!shown(cx, "usage-note"), "not over his first question");
        if elsewhere {
            workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Library, window, cx));
            cx.run_until_parked();
            assert!(shown(cx, "usage-note"));
            continue;
        }
        click(cx, "first-job-0");
        run_for(cx, 1.);
        assert!(!shown(cx, "usage-note"), "nor while he's at it");
        stand_in.add_message("ses_chief", json!({ "type": "assistant", "id": "msg_told", "time": { "created": NOW + 2., "completed": NOW + 2. }, "agent": "build", "finish": "stop", "content": [{ "type": "text", "text": "Nothing is missing." }] }));
        workspace.update(cx, |workspace, cx| workspace.read_open_at_once("ses_chief", cx));
        run_for(cx, 0.3);
        assert!(shown(cx, "usage-note"));
    }
}

#[gpui::test]
fn no_note_where_the_box_says_it_isnt_due(cx: &mut TestAppContext) {
    let folder = folder();
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_home, cx) = open(cx, stand_in.clone(), folder.path());
    assert!(!stand_in.seen_at("GET", "kuvo/analytics").is_empty(), "the box was asked");
    assert!(!shown(cx, "usage-note"));
    assert!(told(&stand_in).is_empty());
}

#[gpui::test]
fn app_started_times_the_workspace_and_first_sessions_draw_once(cx: &mut TestAppContext) {
    let folder = folder();
    let stand_in = StandIn::at(Replies::Never, NOW);
    cx.update(|cx| kuvo::usage_note::launched(cx.background_executor().now(), cx));
    cx.executor().advance_clock(Duration::from_millis(41));
    let (home, cx) = before_read(cx, stand_in.clone(), folder.path());
    cx.run_until_parked();
    assert!(shown(cx, "area-sidebar"));
    assert!(events(&stand_in).is_empty());

    cx.executor().advance_clock(Duration::from_millis(73));
    home.update_in(cx, |home, _, cx| home.read_at_once(cx));
    cx.run_until_parked();
    cx.simulate_resize(size(px(1210.), px(800.)));
    cx.run_until_parked();
    assert_eq!(events(&stand_in), vec![json!({
        "name": "app_started", "properties": { "window_ms": 41, "first_list_ms": 114, "opened_area": "home" }
    })]);
}

#[gpui::test]
fn app_started_is_sent_without_sessions_and_never_waits_for_its_list(cx: &mut TestAppContext) {
    let folder = folder();
    let stand_in = StandIn::at(Replies::Never, NOW);
    cx.update(|cx| kuvo::usage_note::launched(cx.background_executor().now(), cx));
    let (home, cx) = before_read(cx, stand_in.clone(), folder.path());
    cx.simulate_resize(size(px(700.), px(800.)));
    cx.run_until_parked();
    assert!(!shown(cx, "area-sidebar"));
    assert_eq!(events(&stand_in), vec![json!({
        "name": "app_started", "properties": { "window_ms": 0, "opened_area": "home" }
    })], "the launch is recorded on the first usable frame, without waiting for Sessions");
    home.update_in(cx, |home, _, cx| home.read_at_once(cx));
    cx.run_until_parked();
    cx.simulate_resize(size(px(1200.), px(800.)));
    cx.run_until_parked();
    assert!(shown(cx, "area-sidebar"));
    assert_eq!(events(&stand_in).len(), 1, "once per launch, showing Sessions later adds nothing");
}

#[gpui::test]
fn update_now_shown_goes_through_the_box_when_the_card_shows_it(cx: &mut TestAppContext) {
    let folder = folder();
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.own_update_waits("waiting", 2);
    let (_home, cx) = open(cx, stand_in.clone(), folder.path());
    assert!(events(&stand_in).is_empty(), "the chip alone isn't Update Now shown");
    click(cx, "update-chip");
    assert!(shown(cx, "update-now"));
    assert_eq!(events(&stand_in), vec![json!({ "name": "update_now_shown", "properties": {} })]);
}

#[gpui::test]
fn a_notification_clicked_goes_through_the_box_with_its_kind_as_the_box_said_it(cx: &mut TestAppContext) {
    let folder = folder();
    let stand_in = StandIn::at(Replies::Never, NOW);
    cx.update(|cx| cx.set_app_identity("run.kuvo.code", "Kuvo"));
    let (home, cx) = open(cx, stand_in.clone(), folder.path());
    cx.deactivate_window();
    let notifier = home.read_with(cx, |home, _| home.notifier().clone());
    let none: kuvo_box::notices::Told = serde_json::from_value(json!({ "telling": true, "notices": [] })).unwrap();
    notifier.update(cx, |notifier, cx| notifier.take_notices("", none, cx));
    let news: kuvo_box::notices::Told = serde_json::from_value(json!({ "telling": true, "notices": [
        { "id": "ntc_1", "at": 1, "notice": { "title": "Signup form", "body": "Done.", "category": "finished", "data": { "session": "ses_signup", "analyticsKind": "turn_done" } } },
    ] }))
    .unwrap();
    notifier.update(cx, |notifier, cx| notifier.take_notices("", news, cx));
    let tag = cx.shown_system_notifications()[0].tag.to_string();
    notifier.update(cx, |notifier, cx| notifier.clicked(&tag, cx));
    cx.run_until_parked();
    // One from before a restart (or a box that doesn't say): its kind left out, never guessed.
    notifier.update(cx, |notifier, cx| notifier.clicked("ntc_9||ses_other", cx));
    cx.run_until_parked();
    let got = events(&stand_in);
    assert_eq!(got.len(), 3);
    assert!(got.contains(&json!({ "name": "notification_sent", "properties": { "kind": "turn_done", "permission": "unavailable", "foreground": false } })), "{got:?}");
    assert_eq!(
        got.iter().filter(|event| event["name"] == "notification_acted").cloned().collect::<Vec<_>>(),
        vec![json!({ "name": "notification_acted", "properties": { "kind": "turn_done" } }), json!({ "name": "notification_acted", "properties": {} })],
    );
}

#[gpui::test]
fn the_note_waits_for_whats_new(cx: &mut TestAppContext) {
    let folder = folder();
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.analytics_unnoted();
    let (home, cx) = open(cx, stand_in.clone(), folder.path());
    assert!(shown(cx, "usage-note"));
    let workspace = home.read_with(cx, |home, _| home.workspace().clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_whats_new(window, cx));
    cx.run_until_parked();
    if !workspace.read_with(cx, |workspace, _| workspace.whats_new_shown()) {
        panic!("What's New didn't open over the stand-in");
    }
    assert!(!shown(cx, "usage-note"), "not both at once: What's New first");
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(kuvo::area::Area::Sessions, window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "usage-note"), "then the note");
}

/// Its time going by while it's looked at.
fn wait(cx: &mut VisualTestContext, time: Duration) {
    cx.executor().advance_clock(time);
    cx.run_until_parked();
}

#[gpui::test]
fn an_install_from_before_the_note_shows_it_once_and_its_close_leaves_sharing_on(cx: &mut TestAppContext) {
    let folder = folder();
    let stand_in = StandIn::at(Replies::Never, NOW);
    // Updated from a version without the note: its first run long over, the note never shown.
    stand_in.analytics_unnoted();
    let (home, cx) = open(cx, stand_in.clone(), folder.path());
    assert!(shown(cx, "usage-note"), "due, as the box says");
    assert!(shown(cx, "usage-note-more") && shown(cx, "usage-note-turn-off") && shown(cx, "usage-note-close"));
    // At the window's bottom right.
    let (card, window) = (bounds(cx, "usage-note").unwrap(), cx.update(|window, _| window.viewport_size()));
    assert!(card.right() > window.width - px(40.) && card.bottom() > window.height - px(40.), "{card:?} in {window:?}");
    assert!(told(&stand_in).is_empty(), "nothing told while it's up");
    click(cx, "usage-note-close");
    assert!(!shown(cx, "usage-note"));
    assert!(!home.read_with(cx, |home, _| home.usage_note_shown()));
    assert_eq!(told(&stand_in), vec![json!({ "noted": true })], "shown: sharing stays on");
    // Opened again: the box says it isn't due, and it never shows.
    drop(home);
    let (_home, cx) = open(cx, stand_in.clone(), folder.path());
    assert!(!shown(cx, "usage-note"));
    assert_eq!(told(&stand_in).len(), 1);
}

#[gpui::test]
fn the_window_works_behind_it_and_learn_more_leaves_it_be(cx: &mut TestAppContext) {
    let folder = folder();
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.analytics_unnoted();
    let (home, cx) = open(cx, stand_in.clone(), folder.path());
    // Nothing dimmed, nothing taken: Settings opens with the note up, and it stays.
    assert!(!shown(cx, "usage-note-backdrop"));
    click(cx, "column-settings");
    assert!(shown(cx, "usage-note"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(shown(cx, "usage-note"), "Escape is the window's, not the note's");
    let left = home.read_with(cx, |home, _| home.usage_note_left());
    click(cx, "usage-note-more");
    assert!(shown(cx, "usage-note"), "Learn more doesn't close it");
    assert!(told(&stand_in).is_empty());
    assert_eq!(home.read_with(cx, |home, _| home.usage_note_left()), left, "nor touches its time");
    // Its time still runs out as before.
    cx.simulate_mouse_move(gpui::point(px(300.), px(300.)), None, Modifiers::default());
    wait(cx, Duration::from_secs(121));
    assert!(!shown(cx, "usage-note"));
    assert_eq!(told(&stand_in), vec![json!({ "noted": true })]);
}

#[gpui::test]
fn its_time_runs_only_while_its_looked_at_then_it_closes_with_sharing_on(cx: &mut TestAppContext) {
    // (Hours pass here at once: the bots' faces hold still for them.)
    cx.update(|cx| cx.set_reduce_motion(true));
    let folder = folder();
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.analytics_unnoted();
    let (home, cx) = open(cx, stand_in.clone(), folder.path());
    let left = |cx: &mut VisualTestContext| home.read_with(cx, |home, _| home.usage_note_left());
    assert_eq!(left(cx), Duration::from_secs(120), "as long as the box says");
    // The pointer over it: its time waits, however long.
    let card = bounds(cx, "usage-note").unwrap();
    cx.simulate_mouse_move(card.center(), None, Modifiers::default());
    cx.run_until_parked();
    wait(cx, Duration::from_secs(300));
    assert!(shown(cx, "usage-note"));
    assert_eq!(left(cx), Duration::from_secs(120));
    // Away from it: it runs.
    cx.simulate_mouse_move(gpui::point(px(300.), px(300.)), None, Modifiers::default());
    wait(cx, Duration::from_secs(60));
    assert_eq!(left(cx), Duration::from_secs(60));
    // Kuvo's window not in front: it waits again.
    cx.deactivate_window();
    wait(cx, Duration::from_secs(600));
    assert!(shown(cx, "usage-note"));
    assert_eq!(left(cx), Duration::from_secs(60));
    assert!(told(&stand_in).is_empty());
    // Back in front: the rest of its time, then it closes, sharing on.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    wait(cx, Duration::from_secs(59));
    assert!(shown(cx, "usage-note"));
    wait(cx, Duration::from_secs(1));
    assert!(!shown(cx, "usage-note"));
    assert_eq!(told(&stand_in), vec![json!({ "noted": true })]);
}

#[gpui::test]
fn keep_on_closes_it_with_sharing_on(cx: &mut TestAppContext) {
    let folder = folder();
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.analytics_unnoted();
    let (home, cx) = open(cx, stand_in.clone(), folder.path());
    assert!(shown(cx, "usage-note-keep-on") && shown(cx, "usage-note-turn-off"), "Keep On first, Turn Off always there beside it");
    let (keep, off) = (bounds(cx, "usage-note-keep-on").unwrap(), bounds(cx, "usage-note-turn-off").unwrap());
    assert!(off.right() <= keep.left(), "Turn Off quiet before Keep On, at the row's end");
    click(cx, "usage-note-keep-on");
    assert!(!shown(cx, "usage-note"));
    assert_eq!(told(&stand_in), vec![json!({ "noted": true })], "shown, sharing left on, as its close does");
    // Never again.
    drop(home);
    let (_home, cx) = open(cx, stand_in.clone(), folder.path());
    assert!(!shown(cx, "usage-note"));
}

/// The note becomes due after an update and waits for What’s New to close.
#[gpui::test]
fn after_an_update_under_the_app_the_new_box_is_asked_again(cx: &mut TestAppContext) {
    let folder = folder();
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (home, cx) = open(cx, stand_in.clone(), folder.path());
    assert!(!shown(cx, "usage-note"), "the note is not due yet");
    let asked = || stand_in.seen_at("GET", "kuvo/analytics").len();
    let at_launch = asked();
    let menu_bar = stand_in.seen_at("GET", "kuvo/box/at-work").len();
    // Nothing else changes: it isn't asked again.
    home.update_in(cx, |home, _, cx| home.read_at_once(cx));
    cx.run_until_parked();
    assert_eq!(asked(), at_launch, "asked again with its box on the same version");
    // Its box updated: What's New is up, the note waits for it.
    stand_in.analytics_unnoted();
    stand_in.here_kuvo("0.8.0-beta.34");
    let workspace = home.read_with(cx, |home, _| home.workspace().clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_whats_new(window, cx));
    home.update_in(cx, |home, _, cx| home.read_at_once(cx));
    cx.run_until_parked();
    assert_eq!(asked(), at_launch + 1, "its box on another version is asked again");
    assert_eq!(stand_in.seen_at("GET", "kuvo/box/at-work").len(), menu_bar + 1, "and whether it's in the menu bar");
    assert!(workspace.read_with(cx, |workspace, _| workspace.whats_new_shown()), "What's New didn't open over the stand-in");
    assert!(!shown(cx, "usage-note"), "What's New first");
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(kuvo::area::Area::Sessions, window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "usage-note"), "then the note, without a relaunch");
    click(cx, "usage-note-close");
    assert_eq!(told(&stand_in), vec![json!({ "noted": true })]);
    // Another version after it ended: never again this launch.
    stand_in.here_kuvo("0.8.0-beta.35");
    home.update_in(cx, |home, _, cx| home.read_at_once(cx));
    cx.run_until_parked();
    assert!(!shown(cx, "usage-note"));
    assert_eq!(asked(), at_launch + 1);
}
