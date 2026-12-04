//! A session's pull request in the sidebar (#5481): one mark per state in a column before the
//! time, drawn from the state and words its computer sends, and the card a row shows on hover.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;

/// Every session with a pull request: its state, and the words its computer says for it.
const NINE: [(&str, &str, &str); 9] = [
    ("ses_signup", "running", "Checks running"),
    ("ses_dark", "draft", "Draft"),
    ("ses_lighthouse", "merged", "Merged"),
    ("ses_limits", "failing", "2 of 7 checks failing"),
    ("ses_cors", "changes-requested", "Changes requested by dana"),
    ("ses_webhook", "approved", "Ready to merge"),
    ("ses_keys", "waiting-review", "Waiting for review"),
    ("ses_cache", "closed", "Closed"),
    ("ses_deeplinks", "conflicts", "Conflicts with main"),
];

/// A computer whose sessions have a pull request in each of the nine states.
fn every_state() -> StandIn {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.with_every_pull_state();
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
    cx.simulate_resize(size(px(1200.), px(1400.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn hover(cx: &mut VisualTestContext, session: &str) {
    let row = bounds(cx, &format!("session-project-{session}")).unwrap_or_else(|| panic!("{session}'s row isn't drawn"));
    cx.simulate_mouse_move(row.center(), None, Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn each_state_the_computer_sends_draws_its_mark_and_its_words_on_the_card(cx: &mut TestAppContext) {
    let (_workspace, cx) = open(cx, every_state());
    for (session, state, words) in NINE {
        assert!(bounds(cx, &format!("pull-mark-{session}-{state}")).is_some(), "{session} draws the {state} mark");
        // Only its own: no other state's mark on the row.
        for (_, other, _) in NINE.iter().filter(|(_, other, _)| *other != state) {
            assert!(bounds(cx, &format!("pull-mark-{session}-{other}")).is_none(), "{session} draws {other} too");
        }
        hover(cx, session);
        assert!(bounds(cx, &format!("pull-card-{session}-{state}")).is_some(), "{session}'s card has its pull request line");
        assert!(bounds(cx, &format!("pull-words-{words}")).is_some(), "{session}'s card says {words:?}");
    }
}

#[gpui::test]
fn the_card_lists_what_else_stands_in_the_way_as_the_computer_words_it(cx: &mut TestAppContext) {
    let (_workspace, cx) = open(cx, every_state());
    hover(cx, "ses_limits");
    assert!(bounds(cx, "pull-card-also-Changes requested by dana").is_some());
    hover(cx, "ses_deeplinks");
    assert!(bounds(cx, "pull-card-also-2 of 5 checks failing").is_some());
    hover(cx, "ses_webhook");
    assert!(bounds(cx, "pull-card-also-Changes requested by dana").is_none(), "nothing else said, nothing drawn");
}

#[gpui::test]
fn the_marks_form_one_column_whatever_the_titles_and_times_say(cx: &mut TestAppContext) {
    let (_workspace, cx) = open(cx, every_state());
    let lefts: Vec<Pixels> = NINE.iter().map(|(session, state, _)| bounds(cx, &format!("pull-mark-{session}-{state}")).expect("drawn").left()).collect();
    assert!(lefts.windows(2).all(|pair| pair[0] == pair[1]), "marks out of line: {lefts:?}");
    // The time is right of the column, and ends where the row does.
    let mark = bounds(cx, "pull-mark-ses_signup-running").unwrap();
    let when = bounds(cx, "session-when-project-ses_signup").unwrap();
    assert!(mark.right() <= when.left());
}

#[gpui::test]
fn a_pull_request_without_the_computers_state_draws_no_mark(cx: &mut TestAppContext) {
    // An older computer sends the PR's facts and no `display`: the app doesn't work one out.
    let stand_in = every_state();
    stand_in.set_facts("ses_limits", |facts| {
        facts["pull"].as_object_mut().unwrap().remove("display");
    });
    stand_in.set_facts("ses_cors", |facts| {
        facts["pull"]["display"] = json!({ "state": "something-newer", "words": "Parked", "also": [] });
    });
    stand_in.newer_than_today();
    let (_workspace, cx) = open(cx, stand_in);
    for state in ["failing", "conflicts", "changes-requested", "unknown"] {
        assert!(bounds(cx, &format!("pull-mark-ses_limits-{state}")).is_none());
        assert!(bounds(cx, &format!("pull-mark-ses_cors-{state}")).is_none());
    }
    // Its row still keeps the slot: the other rows' marks are where they were.
    assert!(bounds(cx, "pull-mark-ses_webhook-approved").is_some());
}

#[gpui::test]
fn the_card_is_the_sessions_with_its_folder_branch_model_and_where_it_stands(cx: &mut TestAppContext) {
    let (_workspace, cx) = open(cx, every_state());
    assert!(bounds(cx, "session-card-ses_webhook").is_none(), "no card until the pointer is on the row");
    hover(cx, "ses_webhook");
    assert!(bounds(cx, "session-card-ses_webhook").is_some());
    // Its folder from its computer's home, its branch, its model with its effort, and the
    // computer's own words for where it stands.
    assert!(bounds(cx, "session-card-folder-~/Projects/api").is_some());
    assert!(bounds(cx, "session-card-branch-webhook-retry-test").is_some());
    assert!(bounds(cx, "session-card-model-Claude Opus 5.5").is_some());
    assert!(bounds(cx, "session-card-pill-Ready to merge").is_some());
    // Waiting on you, and at work, are its own.
    hover(cx, "ses_limits");
    assert!(bounds(cx, "session-card-pill-Waiting on you").is_some());
    hover(cx, "ses_signup");
    assert!(bounds(cx, "session-card-pill-At work").is_some());
    // Moving off the row takes it away.
    cx.simulate_mouse_move(gpui::point(px(900.), px(300.)), None, Modifiers::default());
    cx.run_until_parked();
    assert!(bounds(cx, "session-card-ses_signup").is_none());
}

#[gpui::test]
fn no_card_shows_over_a_rows_open_menu(cx: &mut TestAppContext) {
    let (_workspace, cx) = open(cx, every_state());
    hover(cx, "ses_cache");
    assert!(bounds(cx, "session-card-ses_cache").is_some());
    // Its menu open, no card over it.
    hover(cx, "ses_cache");
    let row = bounds(cx, "session-project-ses_cache").expect("its row");
    cx.simulate_mouse_down(row.center(), gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(row.center(), gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    assert!(bounds(cx, "menu-item-Rename…").is_some(), "its menu is open");
    assert!(bounds(cx, "session-card-ses_cache").is_none());
}

#[gpui::test]
fn under_the_pointer_the_row_keeps_its_mark_beside_its_buttons(cx: &mut TestAppContext) {
    let (_workspace, cx) = open(cx, every_state());
    let before = bounds(cx, "pull-mark-ses_webhook-approved").expect("its mark");
    hover(cx, "ses_webhook");
    let after = bounds(cx, "pull-mark-ses_webhook-approved").expect("its mark, under the pointer");
    let pin = bounds(cx, "pin-session-project:ses_webhook").expect("its Pin button");
    assert!(after.right() <= pin.left(), "the mark sits before the buttons that take the time's place");
    assert!(after.left() <= before.left());
}

#[gpui::test]
fn a_session_without_a_pull_request_has_a_card_and_no_pull_request_line(cx: &mut TestAppContext) {
    let (_workspace, cx) = open(cx, every_state());
    hover(cx, "ses_push");
    assert!(bounds(cx, "session-card-ses_push").is_some());
    for (_, state, _) in NINE {
        assert!(bounds(cx, &format!("pull-card-ses_push-{state}")).is_none());
    }
}
