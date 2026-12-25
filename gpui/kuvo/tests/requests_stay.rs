//! What a bot asks stays until it's answered, as someone finds it hours later: the bell lists a
//! request from the night as its box words it, through Seen, a click and Clear All, and never
//! posts it as news a second time. Against the stand-in box and its other computer (Devbox); clicks go through the
//! window.

use gpui::{AppContext as _, Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::Home;
use kuvo::area::Area;
use kuvo::notifications::{Effects, Notifier};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::yours;
use kuvo_box::BoxClient;
use kuvo_box::notices::SetupTold;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const MINUTE: f64 = 60_000.0;
const HOUR: f64 = 60.0 * MINUTE;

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

// MARK: The bell

/// A request asked three hours ago, as the box keeps it (its notice, `request` named), beside a
/// limit's notice from two hours ago.
fn night_notices() -> Vec<Value> {
    vec![
        json!({ "id": "ntc_night", "at": NOW - 3.0 * HOUR, "computer": { "id": "key_devbox", "name": "Devbox" },
                "notice": { "title": "Mira needs the staging Redis password", "body": "To run the load test against staging.", "category": "question",
                            "data": { "session": "ses_mira", "request": "q_redis", "group": "grp_launch", "open": "group:grp_launch" } } }),
        json!({ "id": "ntc_limit", "at": NOW - 2.0 * HOUR, "computer": { "id": "here", "name": "This Mac" },
                "notice": { "title": "Claude is at 90% of its weekly limit", "body": "It resets Monday.", "category": "usage", "data": {} } }),
    ]
}

/// The same as the bell's own rows, worded by the box.
fn night_rows() -> Vec<Value> {
    vec![
        json!({ "id": "ntc_night", "at": NOW - 3.0 * HOUR, "computer": "key_devbox", "open": "group:grp_launch", "title": "Mira needs the staging Redis password", "detail": "To run the load test against staging.",
                "atWords": "3h ago", "seen": false, "action": { "id": "open", "title": "Open" } }),
        json!({ "id": "ntc_limit", "at": NOW - 2.0 * HOUR, "computer": "here", "title": "Claude is at 90% of its weekly limit", "detail": "It resets Monday.",
                "atWords": "2h ago", "seen": false, "action": { "id": "open", "title": "Open" } }),
    ]
}

fn frame(stand_in: &StandIn) -> SetupTold {
    let mut frame = stand_in.bell_frame();
    frame["origins"].as_array_mut().unwrap().push(json!({
        "computer": { "id": "key_devbox", "name": "Devbox" }, "telling": true, "away": false
    }));
    serde_json::from_value(frame).unwrap()
}

/// The window over the stand-in box, in front, with its bell's notifier.
fn home_over<'a>(cx: &'a mut TestAppContext, stand_in: StandIn) -> (Entity<Notifier>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        yours::init(None, cx);
        cx.set_app_identity("run.kuvo.code", "Kuvo");
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let boxes = kuvo::home::stand_in_boxes(stand_in);
    let first = boxes.nearest().expect("the nearest box");
    let window = cx.add_window(move |window, cx| Home::new(boxes, first, false, window, cx));
    let home = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1280.), px(1400.)));
    home.update_in(cx, |home, _, cx| {
        home.set_now(NOW, cx);
        home.read_at_once(cx);
    });
    cx.run_until_parked();
    let notifier = home.read_with(cx, |home, _| home.notifier().clone());
    (notifier, cx)
}

fn listed(notifier: &Entity<Notifier>, cx: &mut VisualTestContext) -> Vec<String> {
    notifier.read_with(cx, |notifier, _| notifier.in_kuvo().iter().map(|each| each.id.clone()).collect())
}

/// Opened in the morning: the request from the night is in the bell with when it came, as its box
/// says it; opening the bell, clicking it and Clear All leave it there until it's answered.
#[gpui::test]
fn a_request_from_the_night_stays_in_the_bell_through_seen_a_click_and_clear_all(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.tell_notices(night_notices());
    stand_in.list_bell(night_rows());
    let (notifier, cx) = home_over(cx, stand_in.clone());
    let keeper = BoxClient::new(stand_in.clone());
    let told = |notifier: &Entity<Notifier>, cx: &mut VisualTestContext| {
        notifier.update(cx, |notifier, cx| notifier.take_setup(frame(&stand_in), keeper.clone(), cx));
        cx.run_until_parked();
    };
    told(&notifier, cx);
    assert_eq!(listed(&notifier, cx), ["ntc_night", "ntc_limit"]);
    let target = notifier.read_with(cx, |notifier, _| notifier.in_kuvo()[0].open.clone());
    assert_eq!(target.computer, "key_devbox");
    assert_eq!(target.open.as_deref(), Some("group:grp_launch"));
    assert_eq!(notifier.read_with(cx, |notifier, _| notifier.bell_count()), 2);
    // Opened: seen, and still there.
    click(cx, "notifications");
    told(&notifier, cx);
    assert!(shown(cx, "notifications-notice-ntc_night"));
    assert_eq!(notifier.read_with(cx, |notifier, _| notifier.unseen()), 0);
    // Clicked: it opens the group, and the request stays listed until it's answered.
    click(cx, "notice-open-ntc_night");
    told(&notifier, cx);
    assert_eq!(listed(&notifier, cx), ["ntc_night", "ntc_limit"]);
    // Clear All: the limit's notice goes; the request stays.
    if !shown(cx, "notifications-card") {
        click(cx, "notifications");
    }
    click(cx, "notifications-clear-all");
    told(&notifier, cx);
    assert_eq!(listed(&notifier, cx), ["ntc_night"]);
    assert!(shown(cx, "notifications-notice-ntc_night"));
    assert!(!notifier.read_with(cx, |notifier, _| notifier.clearable()));
    stand_in.tell_notices(vec![]);
    stand_in.list_bell(vec![]);
    told(&notifier, cx);
    assert!(listed(&notifier, cx).is_empty());
}

/// Kuvo in the background all night: the request was posted once as it came. Hours of other news
/// later, while it's still listed, it isn't posted again.
#[gpui::test]
fn a_request_still_listed_hours_later_is_never_news_again(cx: &mut TestAppContext) {
    cx.update(|cx| {
        yours::init(None, cx);
        cx.set_app_identity("run.kuvo.code", "Kuvo");
    });
    let notifier = cx.new(|cx| Notifier::new(Effects::none(), cx));
    let stand_in = StandIn::at(Replies::Never, NOW);
    let keeper = BoxClient::new(stand_in.clone());
    let at = |minutes: f64, id: &str| json!({ "id": id, "at": NOW - 3.0 * HOUR + minutes * MINUTE, "computer": { "id": "key_devbox", "name": "Devbox" },
        "notice": { "title": "Fixer", "body": "Done: the tests pass.", "category": "failed", "data": { "session": "ses_1" } } });
    let mut notices = vec![at(-1.0, "ntc_before")];
    let told = |notices: &[Value], cx: &mut TestAppContext| {
        stand_in.tell_notices(notices.to_vec());
        notifier.update(cx, |notifier, cx| notifier.take_setup(frame(&stand_in), keeper.clone(), cx));
        cx.run_until_parked();
    };
    told(&notices, cx);
    // The request comes, then news every half hour for three hours, the request listed all along.
    notices.push(night_notices().remove(0));
    for half_hour in 1..=6 {
        told(&notices, cx);
        notices.push(at(half_hour as f64 * 30.0, &format!("ntc_news{half_hour}")));
    }
    told(&notices, cx);
    let posted: Vec<String> = cx.shown_system_notifications().iter().map(|shown| shown.tag.split('|').next().unwrap_or_default().to_owned()).collect();
    assert_eq!(posted.iter().filter(|id| *id == "ntc_night").count(), 1, "posted once, as it came: {posted:?}");
    assert_eq!(posted.len(), 7, "each piece of news once: {posted:?}");
}
