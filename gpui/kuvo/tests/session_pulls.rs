//! A session's pull request in the sidebar (#5481): one mark per state in a column before the
//! time, drawn from the state and words its computer sends, and the card a row shows on hover.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{ActiveTheme, Appearance, Theme};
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
fn the_marks_form_one_column_before_the_times(cx: &mut TestAppContext) {
    let (_workspace, cx) = open(cx, every_state());
    // (One at work says no time, and keeps no room for it: its mark is at the row's end.)
    let marks: Vec<(Pixels, Pixels)> = NINE.iter().filter(|(session, ..)| *session != "ses_signup").map(|(session, state, _)| {
        let mark = bounds(cx, &format!("pull-mark-{session}-{state}")).expect("drawn");
        (mark.left(), bounds(cx, &format!("session-when-project-{session}")).expect("its time").left() - mark.right())
    }).collect();
    assert!(marks.windows(2).all(|pair| pair[0].0 == pair[1].0), "marks out of line: {marks:?}");
    assert!(marks.iter().all(|(_, gap)| *gap >= Pixels::ZERO), "the time is right of the mark");
    assert!(bounds(cx, "session-when-project-ses_signup").is_none());
    assert!(bounds(cx, "pull-mark-ses_signup-running").unwrap().left() > marks[0].0);
}

/// A mark has a colour only where you have something to do: checks failed, a conflict, changes
/// asked for. Everything else goes on by itself, in grey.
#[gpui::test]
fn only_what_you_must_act_on_is_coloured(cx: &mut TestAppContext) {
    for appearance in [Appearance::Light, Appearance::Dark] {
        cx.update(|cx| Theme::init(appearance, cx));
        for state in ["failing", "conflicts"] {
            assert_eq!(cx.update(|cx| kuvo::session_card::row_color(state, cx)), cx.update(|cx| cx.theme().colors.danger), "{state}");
        }
        assert_eq!(cx.update(|cx| kuvo::session_card::row_color("changes-requested", cx)), cx.update(|cx| cx.theme().colors.warning));
        for state in ["running", "draft", "merged", "approved", "waiting-review", "closed"] {
            assert_eq!(cx.update(|cx| kuvo::session_card::row_color(state, cx)), cx.update(|cx| cx.theme().colors.icon), "{state}");
        }
    }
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
    // The other rows' marks are as they were.
    assert!(bounds(cx, "pull-mark-ses_webhook-approved").is_some());
}

#[gpui::test]
fn the_card_is_the_sessions_with_its_folder_branch_model_and_where_it_stands(cx: &mut TestAppContext) {
    let (_workspace, cx) = open(cx, every_state());
    assert!(bounds(cx, "session-card-ses_webhook").is_none(), "no card until the pointer is on the row");
    hover(cx, "ses_webhook");
    assert!(bounds(cx, "session-card-ses_webhook").is_some());
    let tile = bounds(cx, "session-card-tile").unwrap();
    assert_eq!(tile.left(), bounds(cx, "session-card-row-status").unwrap().left());
    assert!(bounds(cx, "session-card-panel").is_some());
    assert!(bounds(cx, "session-card-title-Flaky webhook retry test").is_some());
    assert!(bounds(cx, "session-card-subtitle-sam/api#315 · open").is_some());
    // Its folder from its computer's home, its branch and base, its changes, its model with its
    // effort, the computer's own words for where its pull request stands, and when it changed.
    assert!(bounds(cx, "session-card-folder-~/Projects/api").is_some());
    assert!(bounds(cx, "session-card-branch-webhook-retry-test").is_some());
    assert!(bounds(cx, "session-card-base-main").is_some());
    assert!(bounds(cx, "session-card-added-+31").is_some());
    assert!(bounds(cx, "session-card-removed-−19").is_some());
    assert!(bounds(cx, "session-card-bar-3-2").is_some());
    assert!(bounds(cx, "session-card-row-status").is_some());
    assert!(bounds(cx, "session-card-status-dot").is_some());
    assert!(bounds(cx, "pull-card-ses_webhook-approved").is_some());
    assert!(bounds(cx, "pull-words-Ready to merge").is_some());
    assert!(bounds(cx, "session-card-model-Claude Opus 5.5").is_some());
    assert!(bounds(cx, "session-card-updated-5h ago").is_some());
    // Moving off the row takes it away.
    cx.simulate_mouse_move(gpui::point(px(900.), px(300.)), None, Modifiers::default());
    cx.run_until_parked();
    assert!(bounds(cx, "session-card-ses_webhook").is_none());
}

#[gpui::test]
fn a_local_session_without_a_pull_request_or_branch_shows_only_its_known_rows(cx: &mut TestAppContext) {
    let (_workspace, cx) = open(cx, every_state());
    hover(cx, "ses_push");
    assert!(bounds(cx, "session-card-ses_push").is_some());
    assert!(bounds(cx, "session-card-title-Push notifications on Android 15").is_some());
    assert!(bounds(cx, "session-card-subtitle-This Mac · Idle").is_some());
    for row in ["folder", "model", "updated"] {
        assert!(bounds(cx, &format!("session-card-row-{row}")).is_some(), "{row} row is shown");
    }
    for row in ["branch", "changes", "status"] {
        assert!(bounds(cx, &format!("session-card-row-{row}")).is_none(), "{row} row is left out");
    }
    assert!(bounds(cx, "session-card-folder-~/Projects/mobile").is_some());
    assert!(bounds(cx, "session-card-updated-2d ago").is_some());
    assert!(bounds(cx, "pull-card-ses_push-running").is_none());
}

#[gpui::test]
fn a_local_session_waiting_on_you_says_so_on_its_header(cx: &mut TestAppContext) {
    let stand_in = every_state();
    stand_in.set_facts("ses_push", |facts| {
        facts["asked"] = json!(NOW - 60_000.0);
    });
    let (_workspace, cx) = open(cx, stand_in);
    hover(cx, "ses_push");
    assert!(bounds(cx, "session-card-subtitle-This Mac · Waiting on you").is_some());
    assert!(bounds(cx, "session-card-row-status").is_none());
}

#[gpui::test]
fn a_local_session_at_work_says_so_on_its_header(cx: &mut TestAppContext) {
    let stand_in = every_state();
    stand_in.set_facts("ses_push", |facts| {
        facts["running"] = json!(true);
    });
    let (_workspace, cx) = open(cx, stand_in);
    hover(cx, "ses_push");
    assert!(bounds(cx, "session-card-subtitle-This Mac · At work").is_some());
}

#[gpui::test]
fn a_remote_sessions_card_names_its_computer_and_shows_the_rows_it_has(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    devbox.set_facts("ses_releases", |facts| {
        facts["branch"] = json!("release/this-week");
        facts["pull"] = json!({
            "number": 42,
            "url": "https://github.com/acme/billing/pull/42",
            "title": "Release this week’s billing changes",
            "branch": "release/this-week",
            "baseBranch": "main",
            "additions": 27,
            "deletions": 8,
            "display": { "state": "running", "words": "Checks running", "also": [] }
        });
    });
    let (_workspace, cx) = open(cx, stand_in);
    hover(cx, "ses_releases");
    assert!(bounds(cx, "session-card-ses_releases").is_some());
    assert!(bounds(cx, "session-card-title-Plan this week’s releases").is_some());
    assert!(bounds(cx, "session-card-subtitle-acme/billing#42 · open").is_some());
    assert!(bounds(cx, "session-card-folder-/home/sam/billing").is_some());
    assert!(bounds(cx, "session-card-branch-release/this-week").is_some());
    assert!(bounds(cx, "session-card-base-main").is_some());
    assert!(bounds(cx, "session-card-added-+27").is_some());
    assert!(bounds(cx, "session-card-removed-−8").is_some());
    assert!(bounds(cx, "session-card-bar-4-1").is_some());
    assert!(bounds(cx, "pull-card-ses_releases-running").is_some());
    assert!(bounds(cx, "pull-words-Checks running").is_some());
    assert!(bounds(cx, "session-card-model-Claude Opus 5.5").is_some());
    assert!(bounds(cx, "session-card-updated-4m ago").is_some());
    // Its sibling has no pull request or branch: none of those rows, and its computer and state.
    hover(cx, "ses_invoices");
    assert!(bounds(cx, "session-card-ses_invoices").is_some());
    assert!(bounds(cx, "session-card-subtitle-devbox · Idle").is_some());
    for row in ["folder", "model", "updated"] {
        assert!(bounds(cx, &format!("session-card-row-{row}")).is_some(), "{row} row is shown");
    }
    for row in ["branch", "changes", "status"] {
        assert!(bounds(cx, &format!("session-card-row-{row}")).is_none(), "{row} row is left out");
    }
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

#[gpui::test]
fn a_long_branch_truncates_inside_the_card_and_the_labels_take_only_their_own_width(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    let long = "feature/a-very-long-branch-name-that-keeps-going-well-past-the-edge-of-the-hover-card-for-sure";
    devbox.set_facts("ses_releases", |facts| facts["branch"] = json!(long));
    let (_workspace, cx) = open(cx, stand_in);
    hover(cx, "ses_releases");
    let card = bounds(cx, "session-card-ses_releases").expect("the card is drawn");
    let chip = bounds(cx, &format!("session-card-branch-{long}")).expect("the branch is drawn");
    assert!(chip.right() <= card.right(), "the branch pill ({:?}) stays inside the card ({:?})", chip.right(), card.right());
    let folder = bounds(cx, "session-card-row-folder").expect("folder row");
    let value = bounds(cx, "session-card-folder-/home/sam/billing").expect("folder value");
    assert!(value.left() - folder.left() < px(90.), "the gap follows the longest label, not half the card: {:?}", value.left() - folder.left());
}
