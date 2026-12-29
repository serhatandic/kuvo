//! The notifier and retry actions supplied by the box.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::Home;
use kuvo::area::Area;
use kuvo::stand_in::cloud::{Cloud, Licence, Sandbox};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_ui::{Appearance, Theme};
use kuvo_box::update_menu::AppStep;
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Home>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let boxes = kuvo::home::stand_in_boxes(stand_in);
    let first = boxes.nearest().expect("the nearest box");
    let window = cx.add_window(move |window, cx| Home::new(boxes, first, false, window, cx));
    let home = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(820.)));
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

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    bounds(cx, selector).is_some()
}

fn workspace(home: &Entity<Home>, cx: &mut VisualTestContext) -> Entity<Workspace> {
    home.read_with(cx, |home, _| home.workspace().clone())
}

/// The list read again, as the box's live stream would bring it.
fn read_again(home: &Entity<Home>, cx: &mut VisualTestContext) {
    home.update_in(cx, |home, _, cx| home.read_at_once(cx));
    cx.run_until_parked();
}

fn computers(home: &Entity<Home>, cx: &mut VisualTestContext) {
    workspace(home, cx).update_in(cx, |workspace, window, cx| workspace.show_in_computers("this", window, cx));
    cx.run_until_parked();
}

#[gpui::test]
fn the_header_draws_preparing_ready_off_and_current_rows(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.fleet_sample(false, false, NOW);
    let (home, cx) = open(cx, stand_in);
    assert!(shown(cx, "fleet-chip"), "the setup's update is in the title bar");
    assert!(!shown(cx, "update-chip"), "it takes the old chip's place");
    assert!(!shown(cx, "fleet-chip-failed"), "nothing failed");

    click(cx, "fleet-chip");
    assert!(shown(cx, "fleet-card"));
    assert!(shown(cx, "fleet-line-card-key_devbox") && !shown(cx, "fleet-card-update-key_devbox"));
    assert!(!shown(cx, "fleet-card-update-key_studio"));
    assert!(!shown(cx, "fleet-card-update-key_stand_in"));
    assert!(!shown(cx, "fleet-card-update-key_more_0"));
    assert!(!shown(cx, "fleet-card-dismiss"));
    let words = workspace(&home, cx).read_with(cx, |workspace, _| workspace.fleet_rows());
    let line = |key: &str| words.iter().find(|row| row.key == key).map(|row| kuvo::fleet::words(&row.standing.line)).unwrap();
    assert_eq!(line("key_devbox"), "Getting beta.38 ready…");
    assert_eq!(line("key_stand_in"), "beta.38 · Up to date");
}

/// Through an update's phases, as the box says them, each computer's mark in the checklist only
/// moves forward: a grey spinner while it gets ready, a blue dot once ready, a blue spinner as it
/// switches, a green check only when it's up to date (never a check for ready, never back). The
/// title bar's button follows, and an off computer says when it was seen.
#[gpui::test]
fn an_updates_marks_only_move_forward(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.fleet_phase(0);
    let (home, cx) = open(cx, stand_in.clone());
    click(cx, "fleet-chip");
    let keys = ["key_stand_in", "key_devbox", "key_studio", "key_old"];
    let marks = ["getting-ready", "ready", "switching", "done", "off"];
    let mark_of = |cx: &mut VisualTestContext, key: &str| {
        let found: Vec<&str> = marks.iter().copied().filter(|mark| shown(cx, &format!("fleet-mark-checklist-{key}-{mark}"))).collect();
        assert_eq!(found.len(), 1, "{key} draws one mark");
        found[0]
    };
    // (Off says where it was, not a step back.)
    let rank = |mark: &str| match mark { "getting-ready" => 0, "ready" => 1, "switching" => 2, "done" => 3, _ => -1 };
    let mut was: Vec<i32> = keys.iter().map(|key| rank(mark_of(cx, key))).collect();
    assert!(was.iter().all(|rank| *rank == 0), "all getting ready");
    let chips = ["GettingReady", "GettingReady", "Ready", "Switching", "Waiting", "Done"];
    for phase in 1..6 {
        stand_in.fleet_phase(phase);
        read_again(&home, cx);
        assert!(shown(cx, "fleet-card"), "the menu stays open as the update goes on");
        assert!(shown(cx, &format!("fleet-chip-phase-{}", chips[phase])), "the button at phase {phase}");
        for (ix, key) in keys.iter().enumerate() {
            let now = rank(mark_of(cx, key));
            if now >= 0 {
                assert!(now >= was[ix], "{key} went back at phase {phase}");
                was[ix] = now;
            }
        }
        if phase == 1 {
            assert_eq!(mark_of(cx, "key_stand_in"), "ready", "ready is a dot, never a check");
        }
        if phase == 4 {
            assert_eq!(mark_of(cx, "key_old"), "off");
            let off = workspace(&home, cx).read_with(cx, |workspace, _| workspace.fleet_rows()).into_iter().find(|row| row.key == "key_old").map(|row| kuvo::fleet::words(&row.standing.line));
            assert_eq!(off.as_deref(), Some("beta.43 · seen 2h ago"));
        }
    }
    assert!(keys.iter().all(|key| mark_of(cx, key) == "done"), "a check on each when all are up to date");
}

/// H1 (#5283): during an update the title bar's pill is gone; in its place a lone spinner, an icon
/// button the size of its neighbours, with nothing to read (the box's title is its tooltip). A
/// warning once one can't update, a check once all are done.
#[gpui::test]
fn during_an_update_the_title_bar_shows_only_a_spinner(cx: &mut TestAppContext) {
    installed(cx, RELEASE, false);
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.fleet_phase(0);
    let (home, cx) = open(cx, stand_in.clone());
    for phase in 0..3 {
        stand_in.fleet_phase(phase);
        read_again(&home, cx);
        // (Prepared, this computer only waits to switch: nothing is at work on it.)
        let mark = if phase == 0 { "fleet-chip-spinner" } else { "fleet-chip-waiting" };
        assert!(shown(cx, mark), "{mark} at phase {phase}");
        assert_eq!(shown(cx, "fleet-chip-spinner"), phase == 0);
        let (chip, bell) = (bounds(cx, "fleet-chip").unwrap(), bounds(cx, "notifications").unwrap());
        assert_eq!(chip.size, bell.size, "the mark alone, the size of the bell beside it");
        assert!(!shown(cx, "fleet-chip-label") && !shown(cx, "fleet-chip-check") && !shown(cx, "fleet-chip-warning"));
    }
    stand_in.fleet_phase(5);
    read_again(&home, cx);
    assert!(shown(cx, "fleet-chip-check") && !shown(cx, "fleet-chip-spinner"));
    stand_in.fleet_phase(2);
    read_again(&home, cx);
    assert!(!shown(cx, "fleet-chip-check"));
    assert_eq!(bounds(cx, "fleet-chip").unwrap().size, bounds(cx, "notifications").unwrap().size);
}

/// M1 (#5283), while computers get ready and one is off: a row per computer, its mark, its name
/// and its state at the right in the box's words; no reason under any (none needs you), no Try
/// Again; Open Computers at the foot.
#[gpui::test]
fn the_checklist_lists_each_computer_with_its_state_at_the_right(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.fleet_phase(4);
    let (home, cx) = open(cx, stand_in);
    click(cx, "fleet-chip");
    assert!(shown(cx, "fleet-card-title") && shown(cx, "fleet-card-detail"));
    let keys = ["key_stand_in", "key_devbox", "key_studio", "key_old"];
    for key in keys {
        let row = bounds(cx, &format!("fleet-row-{key}")).unwrap_or_else(|| panic!("{key}'s row"));
        let state = bounds(cx, &format!("fleet-line-card-{key}")).unwrap();
        assert!(state.right() <= row.right() && state.left() > row.center().x, "{key}: its state at the row's right");
        assert!(!shown(cx, &format!("fleet-why-{key}")), "{key}: no reason, nothing needs you");
    }
    let rows: Vec<f32> = keys.iter().map(|key| f32::from(bounds(cx, &format!("fleet-row-{key}")).unwrap().top())).collect();
    assert!(rows.windows(2).all(|pair| pair[0] < pair[1]), "in the box's order");
    assert_eq!(bounds(cx, "fleet-row-key_old").unwrap().size.height, px(32.), "one line each");
    assert!(shown(cx, "fleet-mark-checklist-key_old-off"));
    assert!(shown(cx, "fleet-card-open"));
    click(cx, "fleet-card-open");
    let area = workspace(&home, cx).read_with(cx, |workspace, _| workspace.area());
    assert_eq!(area, Area::Settings, "Open in Settings opens them");
}

/// A name too long for its row is cut: each row stays on one line, and its state keeps its width.
#[gpui::test]
fn a_long_name_is_cut_beside_its_state(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.fleet_phase(4);
    let (home, cx) = open(cx, stand_in.clone());
    click(cx, "fleet-chip");
    let state = bounds(cx, "fleet-line-card-key_old").unwrap().size;
    stand_in.row_says("key_old", json!({ "name": "the old mini in the workshop by the window" }));
    read_again(&home, cx);
    let row = bounds(cx, "fleet-row-key_old").unwrap();
    assert_eq!(row.size.height, px(32.), "one line");
    let (name, after) = (bounds(cx, "fleet-name-card-key_old").unwrap(), bounds(cx, "fleet-line-card-key_old").unwrap());
    assert_eq!(after.size, state, "its state is whole");
    assert!(name.right() <= after.left() && after.right() <= row.right(), "the name ends before it");
}

/// M1, one can't update: the reason only under its row, in the box's words, with Try Again beside
/// it; its state at the right is the box's few words ("Can't update").
#[gpui::test]
fn the_checklist_puts_the_reason_and_try_again_under_the_one_that_needs_you(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.fleet_sample(true, false, NOW);
    let (_home, cx) = open(cx, stand_in);
    click(cx, "fleet-chip");
    assert!(shown(cx, "fleet-mark-checklist-key_devbox-warning"));
    let why = bounds(cx, "fleet-why-key_devbox").expect("its reason, under it");
    assert!(why.top() >= bounds(cx, "fleet-row-key_devbox").unwrap().bottom(), "under its row");
    let button = bounds(cx, "fleet-card-update-key_devbox").expect("Try Again");
    assert!(why.contains(&button.center()), "Try Again beside the reason");
    for key in ["key_stand_in", "key_studio", "key_more_0"] {
        assert!(!shown(cx, &format!("fleet-why-{key}")), "{key}: nothing under it");
    }
}

#[gpui::test]
fn release_selection_checks_the_computer_picked_for_new_work(cx: &mut TestAppContext) {
    installed(cx, RELEASE, false);
    let server = StandIn::at(Replies::Never, NOW);
    server.share_setup_lists();
    server.fleet_phase(3);
    let (home, cx) = open(cx, server.clone());
    workspace(&home, cx).update_in(cx, |w, window, cx| w.new_session(None, window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "fleet-chip-check"));
    click(cx, "runs-on-chip");
    click(cx, "menu-item-devbox");
    assert!(!shown(cx, "fleet-chip-check"));
    server.fleet_phase(5);
    read_again(&home,cx);
    assert!(shown(cx, "fleet-chip-check"));
    server.peer_box("key_devbox").unwrap().set_lacks(&["sessions.list"]);
    read_again(&home,cx);
    assert!(!shown(cx, "fleet-chip-check"));
}

#[gpui::test]
fn the_checklist_has_the_rows_and_the_way_to_settings(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.fleet_phase(5);
    let (_home, cx) = open(cx, stand_in);
    click(cx, "fleet-chip");
    assert!(shown(cx, "fleet-row-key_stand_in") && shown(cx, "fleet-card-open"));
}

#[gpui::test]
fn the_header_appears_for_a_fixable_failure(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (home, cx) = open(cx, stand_in.clone());
    assert!(!shown(cx, "fleet-chip"));
    stand_in.fleet_sample(true, false, NOW);
    read_again(&home, cx);
    assert!(shown(cx, "fleet-chip"));
    click(cx, "fleet-chip");
    assert!(shown(cx, "fleet-card-update-key_devbox"));
}

/// Try Again in the title bar asks the box that lists your computers, naming devbox: it passes it
/// on, so a computer this app doesn't reach itself can be retried too.
#[gpui::test]
fn try_again_in_the_title_bar_asks_the_box_that_lists_your_computers(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.fleet_sample(true, false, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    let (_home, cx) = open(cx, stand_in.clone());
    click(cx, "fleet-chip");
    click(cx, "fleet-card-update-key_devbox");
    let asked = stand_in.seen_at("POST", "kuvo/update/retry");
    assert_eq!(asked.len(), 1, "the box that lists your computers is asked");
    let body = asked[0].body.as_ref().unwrap();
    assert_eq!((&body["key"], &body["target"]), (&json!("key_devbox"), &json!("0.8.0-beta.38")));
    assert!(devbox.seen_at("POST", "kuvo/update/retry").is_empty(), "never devbox's own box instead");
    assert!(!shown(cx, "fleet-card-error"));
}

#[gpui::test]
fn a_refused_try_again_says_why_in_the_boxs_words(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.fleet_sample(true, false, NOW);
    // (The list still offers it; the release has since moved on.)
    stand_in.retry_refused("The setup’s target version changed.");
    let (_home, cx) = open(cx, stand_in.clone());
    click(cx, "fleet-chip");
    click(cx, "fleet-card-update-key_devbox");
    assert_eq!(stand_in.seen_at("POST", "kuvo/update/retry").len(), 1);
    assert!(shown(cx, "fleet-card-error"), "the 409's message, never a silent no-op");
}

#[gpui::test]
fn update_now_for_the_windows_own_computer_asks_its_box(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let target = "0.8.0-beta.38";
    stand_in.fleet_update(
        json!({ "target": target, "stage": "behind", "done": 0, "updating": 0, "behind": 1, "failed": 0, "dismissed": false, "failures": [] }),
        vec![("key_stand_in", json!({ "current": "0.8.0-beta.35", "target": target, "state": "cannot", "reason": "There isn’t room.", "fixable": true, "canRetry": true, "line": { "words": "beta.35 · There isn’t room.", "brief": "Can’t update", "tone": "warning", "short": "Can’t update" } }))],
    );
    let (home, cx) = open(cx, stand_in.clone());
    computers(&home, cx);
    // (Said once on its page, plainly: it's behind, why in the box's words, and Try Again.)
    click(cx, "settings-computer-here");
    click(cx, "notice-behind-action");
    assert_eq!(stand_in.seen_at("POST", "kuvo/update/retry").len(), 1);
    assert!(!shown(cx, "manage-problem"));
}

#[gpui::test]
fn the_settled_check_and_its_open_card_leave_together(cx: &mut TestAppContext) {
    installed(cx, RELEASE, false);
    let server = StandIn::at(Replies::Never, NOW);
    let report = |visible: bool, warning: bool| {
        server.fleet_update(
            json!({ "target": RELEASE, "stage": "finished", "phase": "done", "done": 1, "updating": 0, "behind": 0,
                "failed": 0, "dismissed": false, "failures": [], "shown": visible, "warning": warning }),
            vec![("key_stand_in", json!({ "current": RELEASE, "target": RELEASE, "state": "up-to-date", "canRetry": false }))],
        );
    };
    report(true, false);
    let (home, cx) = open(cx, server.clone());
    assert!(shown(cx, "fleet-chip-check"));
    click(cx, "fleet-chip");
    assert!(shown(cx, "fleet-card"));

    report(false, false);
    read_again(&home, cx);
    assert!(!shown(cx, "fleet-chip"));
    assert!(!shown(cx, "update-chip"));
    assert!(!shown(cx, "fleet-card"));

    report(false, true);
    read_again(&home, cx);
    assert!(shown(cx, "fleet-chip"));
    assert!(!shown(cx, "fleet-card"));
}

#[gpui::test]
fn a_finished_fleet_still_waits_for_the_open_app(cx: &mut TestAppContext) {
    installed(cx, "0.8.0-beta.35", false);
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.fleet_sample(false, true, NOW);
    let (_home, cx) = open(cx, stand_in);
    assert!(shown(cx, "fleet-chip") && !shown(cx, "fleet-chip-check"));
}

#[gpui::test]
fn try_again_on_the_computers_page_asks_the_box_that_lists_your_computers(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.fleet_sample(true, false, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    let (home, cx) = open(cx, stand_in.clone());
    computers(&home, cx);
    // Updating, up to date and behind-but-not-stuck have no button; failed does, on its page.
    click(cx, "settings-computer-here");
    assert!(!shown(cx, "notice-behind-action"));
    click(cx, "settings-computer-key_studio");
    assert!(!shown(cx, "notice-behind-action"));
    click(cx, "settings-computer-key_devbox");
    click(cx, "notice-behind-action");
    let asked = stand_in.seen_at("POST", "kuvo/update/retry");
    assert_eq!(asked.len(), 1, "the box that lists your computers is asked");
    let body = asked[0].body.as_ref().unwrap();
    assert_eq!((&body["key"], &body["target"]), (&json!("key_devbox"), &json!("0.8.0-beta.38")));
    assert!(devbox.seen_at("POST", "kuvo/update/retry").is_empty(), "never devbox's own box instead");
}

#[gpui::test]
fn an_off_computer_has_no_retry_action(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.fleet_sample(false, false, NOW);
    let (home, cx) = open(cx, stand_in);
    computers(&home, cx);
    assert!(!shown(cx, "fleet-update-key_studio"));
    let rows = workspace(&home, cx).read_with(cx, |workspace, _| workspace.fleet_rows());
    let off = rows.iter().find(|row| row.key == "key_studio").expect("studio-mini is listed");
    assert_eq!(kuvo::fleet::words(&off.standing.line), "beta.35 · Can’t be reached: updates when it’s back");
}

/// Each row's words, by key, as the notifier and the Computers page draw them.
fn lines(home: &Entity<Home>, cx: &mut VisualTestContext) -> Vec<(String, String, Option<String>)> {
    let rows = workspace(home, cx).read_with(cx, |workspace, _| workspace.fleet_rows());
    rows.iter().map(|row| (row.key.clone(), kuvo::fleet::words(&row.standing.line), kuvo::fleet::short_words(&row.standing.line).map(str::to_owned))).collect()
}

fn line_of(lines: &[(String, String, Option<String>)], key: &str) -> (String, Option<String>) {
    lines.iter().find(|(each, _, _)| each == key).map(|(_, words, short)| (words.clone(), short.clone())).unwrap_or_else(|| panic!("{key} is listed"))
}

#[gpui::test]
fn states_that_need_nothing_offer_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (target, old) = ("0.8.0-beta.38", "0.8.0-beta.35");
    stand_in.more_computers(1);
    stand_in.fleet_update(
        json!({ "target": target, "stage": "downloading", "phase": "switching", "done": 1, "updating": 1, "behind": 1, "failed": 1, "dismissed": false, "failures": [],
            "shown": true, "warning": false, "title": "Updating to beta.38 · 1 of 3 ready", "detail": "Everything works on beta.35 while your computers get ready." }),
        vec![
            // (Ahead of the release: up to date, on what it runs.)
            ("key_stand_in", json!({ "current": "0.8.0-beta.40", "target": target, "state": "up-to-date", "canRetry": false, "line": { "words": "beta.40 · Up to date", "phase": "done", "brief": "Up to date", "tone": "done" } })),
            ("key_devbox", json!({ "current": old, "target": target, "state": "getting-ready", "canRetry": false, "line": { "words": "Getting beta.38 ready…", "phase": "getting-ready", "brief": "Getting ready…", "tone": "working" } })),
            ("key_studio", json!({ "current": old, "target": target, "state": "off", "canRetry": false, "line": { "words": "beta.35 · Can’t be reached: updates when it’s back", "phase": "off", "brief": "Can’t be reached", "tone": "off" } })),
            ("key_more_0", json!({ "current": old, "target": target, "state": "cannot", "reason": "beta.38 doesn’t run here.", "fixable": false, "canRetry": false, "line": { "words": "beta.35 · beta.38 doesn’t run here. · Updates with the next release", "brief": "Can’t update", "tone": "blocked" } })),
        ],
    );
    let (home, cx) = open(cx, stand_in);
    let title = workspace(&home, cx).read_with(cx, |workspace, _| workspace.fleet_header().map(kuvo::fleet::summary_words));
    assert_eq!(title.as_deref(), Some("Updating to beta.38 · 1 of 3 ready"));
    click(cx, "fleet-chip");
    assert!(shown(cx, "fleet-card-detail") && !shown(cx, "fleet-card-detail-warning"), "the line under the title is quiet while computers get ready");
    let lines = lines(&home, cx);
    assert_eq!(line_of(&lines, "key_stand_in"), ("beta.40 · Up to date".into(), None::<String>), "never an older version as available");
    assert_eq!(line_of(&lines, "key_devbox"), ("Getting beta.38 ready…".into(), None));
    assert_eq!(line_of(&lines, "key_studio"), ("beta.35 · Can’t be reached: updates when it’s back".into(), None));
    assert_eq!(line_of(&lines, "key_more_0"), ("beta.35 · beta.38 doesn’t run here. · Updates with the next release".into(), None));
    for key in ["key_stand_in", "key_devbox", "key_studio", "key_more_0"] {
        assert!(!shown(cx, &format!("fleet-card-update-{key}")), "{key}: nothing to press");
    }
    assert!(!shown(cx, "fleet-card-dismiss"), "the notifier hides itself");
    assert!(shown(cx, "fleet-card-open"), "Open Computers stays");
    // On the Computers page too: no Update now, no Try Again.
    click(cx, "fleet-card-open");
    for id in ["this", "key_devbox", "key_studio", "key_more_0"] {
        assert!(!shown(cx, &format!("fleet-update-{id}")), "{id}");
    }
}

#[gpui::test]
fn a_fixable_cannot_names_the_computer_and_offers_try_again_alone(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.fleet_sample(true, false, NOW);
    let (home, cx) = open(cx, stand_in);
    let title = workspace(&home, cx).read_with(cx, |workspace, _| workspace.fleet_header().map(kuvo::fleet::summary_words));
    assert_eq!(title.as_deref(), Some("devbox can’t update to beta.38"));
    click(cx, "fleet-chip");
    // (Under the title, the box's quiet line, how the rest stand; its reason said once, under its row.)
    let note = workspace(&home, cx).read_with(cx, |workspace, _| workspace.fleet_header().and_then(|summary| summary.note.clone()));
    assert_eq!(note.as_deref(), Some("2 of 4 up to date."));
    assert!(shown(cx, "fleet-card-detail"));
    assert!(shown(cx, "fleet-why-key_devbox"));
    let lines = lines(&home, cx);
    assert_eq!(line_of(&lines, "key_devbox"), ("beta.35 · There isn’t room to prepare the release.".into(), Some("Can’t update".to_owned())));
    assert_eq!(line_of(&lines, "key_more_0"), ("Ready for beta.38".into(), None));
    assert!(shown(cx, "fleet-card-update-key_devbox"));
    for key in ["key_stand_in", "key_studio", "key_more_0"] {
        assert!(!shown(cx, &format!("fleet-card-update-{key}")), "{key}");
    }
}

#[gpui::test]
fn a_machine_still_joining_shows_one_quiet_line_and_tries_again_at_once(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.machine_joining("mac-mini", "starting", "busy");
    stand_in.machine_joining("lokum", "waiting", "busy");
    let (home, cx) = open(cx, stand_in.clone());
    computers(&home, cx);
    // Beside your computers, each in the box's words: just started, with no Try Again yet; waiting,
    // why and when, with Try Again.
    assert!(shown(cx, "computers-joining-mac-mini") && shown(cx, "computers-joining-lokum"));
    assert!(shown(cx, "joining-line-mac-mini-Finishing the update…"));
    assert!(!shown(cx, "joining-retry-mac-mini"));
    assert!(shown(cx, "joining-line-lokum-lokum is busy, trying again in 4 minutes"));
    assert!(shown(cx, "settings-joining-lokum"), "the sidebar lists it too");
    assert!(!shown(cx, "fleet-chip-failed") && !shown(cx, "notice-update"), "nothing alarming");

    // Try Again: the box tries at once, and its line says so.
    click(cx, "joining-retry-lokum");
    assert!(shown(cx, "joining-line-lokum-Trying again now…"));
    assert!(!shown(cx, "joining-retry-lokum"), "nothing to press while it's at it");

    // Once in, it's no longer listed as joining: its rows go by themselves.
    stand_in.machine_joined("lokum");
    stand_in.machine_joined("mac-mini");
    read_again(&home, cx);
    assert!(!shown(cx, "computers-joining-lokum") && !shown(cx, "computer-joining-lokum"));
    assert!(!shown(cx, "computers-joining-mac-mini"));
}

/// Each row's few words at the right of the checklist, as the box gives them.
fn briefs(home: &Entity<Home>, cx: &mut VisualTestContext) -> Vec<(String, String)> {
    let rows = workspace(home, cx).read_with(cx, |workspace, _| workspace.fleet_rows());
    rows.iter().map(|row| (row.key.clone(), kuvo::fleet::brief_words(&row.standing.line))).collect()
}

/// M1: each row's words at the right are the box's few words for it (`brief`), every row's, not
/// only a warning's.
#[gpui::test]
fn the_checklist_says_each_rows_few_words_as_the_box_does(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.fleet_phase(3);
    let (home, cx) = open(cx, stand_in);
    assert_eq!(
        briefs(&home, cx),
        [("key_stand_in", "Up to date"), ("key_devbox", "Switching…"), ("key_studio", "Ready"), ("key_old", "Ready")].map(|(key, words)| (key.to_owned(), words.to_owned()))
    );
}

/// The card stays open while the open app's update goes on: each step says what happens, and the button is
/// there once a person has something to do, below the rows, so none moves.
#[gpui::test]
fn the_card_follows_the_open_apps_own_update(cx: &mut TestAppContext) {
    let app = std::rc::Rc::new(kuvo::updates::stand_in::StandIn::installed(PREVIOUS, None));
    app.facts.borrow_mut().step = AppStep::Unheard;
    let (tell, changes) = async_channel::unbounded();
    let went = std::rc::Rc::new(std::cell::Cell::new(0));
    let goes = went.clone();
    cx.update(|cx| {
        kuvo::updates::Updates::install(app.clone(), Some(changes), cx);
        cx.set_global(kuvo::reopen::Restarts { go: std::rc::Rc::new(move |_, _| { goes.set(goes.get() + 1); Ok(()) }) });
    });
    let here = StandIn::at(Replies::Never, NOW);
    here.fleet_phase(5);
    let (home, cx) = open(cx, here.clone());
    click(cx, "fleet-chip");
    let rows = ["fleet-row-app", "fleet-row-key_stand_in", "fleet-row-key_devbox"].map(|row| bounds(cx, row).unwrap());
    let now = |cx: &mut VisualTestContext, change: &dyn Fn(&mut kuvo::updates::Facts)| {
        change(&mut app.facts.borrow_mut());
        tell.try_send(()).unwrap();
        cx.run_until_parked();
        assert_eq!(["fleet-row-app", "fleet-row-key_stand_in", "fleet-row-key_devbox"].map(|row| bounds(cx, row).unwrap()), rows, "a row moved");
        (title(&home, cx), shown(cx, "fleet-card-check"), shown(cx, "fleet-app-restart"), shown(cx, "fleet-chip-spinner"))
    };
    let still = || "This app still runs beta.43".to_owned();
    assert_eq!(now(cx, &|_| ()), ("Checking this app’s update…".into(), false, false, false));
    assert_eq!(now(cx, &|app| app.step = AppStep::Nothing), (still(), true, false, false));
    // Check Now looks for the app's too.
    click(cx, "fleet-card-check");
    assert_eq!(*app.asked.borrow(), ["check quietly", "check"]);
    assert_eq!(title(&home, cx), still());
    assert!(here.seen_at("POST", "kuvo/update").is_empty(), "the computers are up to date");
    assert_eq!(now(cx, &|app| app.step = AppStep::Preparing), ("Getting beta.44 ready for this app".into(), false, false, true));
    assert_eq!(now(cx, &|app| (app.step, app.notice) = (AppStep::Nothing, Some("There isn’t room.".into()))).0, "This app couldn’t update to beta.44");
    assert!(shown(cx, "fleet-chip-warning") && !shown(cx, "fleet-why-app"), "the reason is said once");
    assert_eq!(now(cx, &|app| (app.ready, app.notice) = (Some(RELEASE.into()), None)), (format!("Kuvo {RELEASE} is ready"), false, true, false));
    click(cx, "fleet-app-restart");
    assert_eq!(went.get(), 1, "the title bar's restart");
    assert!(!shown(cx, "fleet-card"));
}

/// While a computer updates, the heading is about that; why the app couldn't stays with its own row.
#[gpui::test]
fn why_the_app_couldnt_update_stays_under_its_row_while_a_computer_updates(cx: &mut TestAppContext) {
    let app = kuvo::updates::stand_in::StandIn::installed(PREVIOUS, None);
    app.facts.borrow_mut().notice = Some("There isn’t room.".into());
    cx.update(|cx| kuvo::updates::Updates::install(std::rc::Rc::new(app), None, cx));
    let here = StandIn::at(Replies::Never, NOW);
    here.fleet_phase(0);
    let (home, cx) = open(cx, here);
    click(cx, "fleet-chip");
    assert!(title(&home, cx).starts_with("Preparing Kuvo"));
    assert!(shown(cx, "fleet-why-app"));
}

/// A timer on another computer never establishes success for this app.
#[gpui::test]
fn a_passed_clock_cannot_confirm_an_older_app(cx: &mut TestAppContext) {
    installed(cx, PREVIOUS, false);
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.fleet_phase(4);
    stand_in.fleet_waiting(NOW - 30_000., NOW + 30_000.);
    let (home, cx) = open(cx, stand_in.clone());
    assert!(!shown(cx, "fleet-chip-check"));
    stand_in.fleet_waiting(NOW - 90_000., NOW - 30_000.);
    read_again(&home, cx);
    assert!(!shown(cx, "fleet-chip-check"));
}

const RELEASE: &str = "0.8.0-beta.44";
const PREVIOUS: &str = "0.8.0-beta.43";

/// The open app watches four computers switch while reading a conversation on one of them.
/// The stand-ins supply the individual answers, including the interval between reconnecting
/// and hearing the first complete lists. Record the window at each change, before comparing.
#[gpui::test]
fn the_window_stays_in_place_through_the_whole_update(cx: &mut TestAppContext) {
    use kuvo::fleet::Phase;
    use kuvo::stand_in::update_card;

    #[derive(Debug)]
    struct Frame {
        second: u32,
        heading: String,
        progress: Vec<(String, u8, String)>,
        places: Vec<(&'static str, Option<gpui::Point<Pixels>>)>,
        card: Option<Bounds<Pixels>>,
        notices: Vec<&'static str>,
        line: Option<String>,
        queue: usize,
    }

    let app = std::rc::Rc::new(kuvo::updates::stand_in::StandIn::installed(PREVIOUS, None));
    let updates = cx.update(|cx| kuvo::updates::Updates::install(app.clone(), None, cx));
    let here = StandIn::at(Replies::Never, NOW);
    here.share_setup_lists();
    here.queue_needs(2);
    here.fleet_phase(0);
    let peer = here.peer_box("key_devbox").unwrap();
    here.move_bot("bot_inbox", "devbox");
    here.change_bots(|bots| bots.pins = Some(vec!["bot_release".into(), "bot_scout".into(), "bot_wren".into()]));
    let (home, cx) = open(cx, here.clone());
    let work = workspace(&home, cx);
    let session = "ses_releases";
    work.update_in(cx, |w, window, cx| w.open_read_at_once(session, window, cx));
    cx.run_until_parked();
    click(cx, "fleet-chip");

    let mut frames = Vec::new();
    let mut record = |second: u32, cx: &mut VisualTestContext| {
        home.update_in(cx, |home, _, cx| {
            home.set_now(NOW + f64::from(second) * 1000., cx);
            home.read_at_once(cx);
            // After the server is back the answers come separately. Its new version can
            // be known before the first current page replaces the conversation's copy.
            if second != 31 {
                work.update(cx, |w, cx| w.read_open_at_once(session, cx));
            }
        });
        cx.run_until_parked();
        let (heading, rows, line, queue) = work.read_with(cx, |w, cx| {
            let view = w.conversation().unwrap().read(cx);
            let note = view.composer().read(cx).note().map(|note| note.text.to_string());
            let (heading, rows) = update_card(w, cx).expect("the update card");
            (heading, rows, note, w.waiting().queue)
        });
        let places = [
            "fleet-row-app", "fleet-row-key_stand_in", "fleet-row-key_devbox", "fleet-row-key_studio", "fleet-row-key_old",
            "pin-bot_release", "pin-bot_scout", "pin-bot_wren", "bot-bot_mira", "elsewhere-bot_inbox", "bot-bot_docs",
            "group-group_chat_grplaunch", "project-Billing", "column-queue", "ring-0",
        ].into_iter().map(|key| (key, bounds(cx, key).map(|b| b.origin))).collect();
        let notices = ["group-chats-error", "pins-failed", "conversation-problem", "conversation-notices-more", "conversation-checking"]
            .into_iter().filter(|id| shown(cx, id)).collect::<Vec<_>>();
        let progress = rows.into_iter().skip(1).map(|row| {
            let line = row.standing.line;
            let rank = match line.phase {
                Some(Phase::GettingReady(_)) => 1,
                Some(Phase::Ready) => 2,
                Some(Phase::Switching) => 3,
                Some(Phase::Done) => 4,
                _ => 0,
            };
            (row.key, rank, line.brief)
        }).collect::<Vec<_>>();
        frames.push(Frame { second, heading, progress, places, card: bounds(cx, "fleet-card"), notices, line, queue });
    };
    record(0, cx);
    here.fleet_phase(1);
    record(3, cx);
    here.fleet_phase(2);
    record(6, cx);
    // An older announcement and read mustn't undo the preparation already seen.
    here.fleet_phase(1);
    record(7, cx);
    here.fleet_phase(2);
    peer.set_down(true);
    here.setup_away("key_devbox", NOW + 8_000., true);
    here.setup_back_at("key_devbox", NOW + 19_000.);
    record(8, cx);
    record(19, cx);
    // Contact returns before this conversation can be read again.
    here.setup_present("key_devbox");
    record(20, cx);
    // The local server stops, its replacement is discovered, then the lists return separately.
    here.set_down(true);
    record(21, cx);
    here.replace_server();
    record(22, cx);
    here.set_down(false);
    here.fleet_phase(3);
    here.bots_held_sayable(false);
    let mut elsewhere = Vec::new();
    here.change_bots(|bots| {
        std::mem::swap(&mut elsewhere, &mut bots.elsewhere);
        bots.pins_down = true;
    });
    record(27, cx);
    here.change_bots(|bots| {
        bots.elsewhere = elsewhere;
        bots.pins_down = false;
    });
    here.bots_held_sayable(true);
    record(28, cx);
    // A second connection change mustn't undo a confirmed step while the others switch.
    here.replace_server();
    here.set_down(true);
    record(29, cx);
    here.set_down(false);
    record(30, cx);
    peer.set_down(false);
    here.fleet_phase(5);
    // This computer's Kuvo goes on with the app.
    app.facts.borrow_mut().step = AppStep::Preparing;
    updates.update(cx, |updates, cx| updates.refresh(cx));
    record(31, cx);
    record(36, cx);

    let first = &frames[0];
    let mut last = [0; 4];
    assert!(first.card.is_some() && first.places.iter().all(|(_, point)| point.is_some()), "{first:?}");
    for Frame { second, heading, progress, places, card, notices, line, queue } in &frames {
        assert_eq!(places, &first.places, "a row moved at {second}s");
        assert_eq!(card, &first.card, "card changed size at {second}s");
        assert!(notices.is_empty(), "brief interruption at {second}s: {notices:?}");
        assert_eq!(*queue, 2, "queue count changed at {second}s");
        let expected = match second {
            0..=5 => "Preparing",
            6..=7 => "ready on",
            8..=30 => "switching versions",
            _ => "for this app",
        };
        assert!(heading.contains(expected), "wrong heading at {second}s: {heading}");
        assert_eq!(progress.len(), last.len());
        for (i, (key, rank, label)) in progress.iter().enumerate() {
            assert_eq!(key, &first.progress[i].0);
            assert!(*rank > 0 && *rank >= last[i], "{key} went backwards at {second}s");
            assert!(label.contains(if *rank == 4 { "beta.44" } else { "beta.43" }), "{key} lost its version at {second}s");
            last[i] = *rank;
        }
        if (8..36).contains(second) {
            assert_eq!(line.as_deref(), Some("devbox is updating"), "lost the switch at {second}s");
        } else {
            assert_eq!(line, &None);
        }
    }
    assert_eq!(last, [4; 4]);
}

#[gpui::test]
fn a_switch_reported_only_by_the_conversation_outlasts_first_contact(cx: &mut TestAppContext) {
    let here = StandIn::at(Replies::Never, NOW);
    here.share_setup_lists();
    let peer = here.peer_box("key_devbox").unwrap();
    let (home, cx) = open(cx, here.clone());
    let work = workspace(&home, cx);
    work.update_in(cx, |w, window, cx| w.open_read_at_once("ses_releases", window, cx));
    cx.run_until_parked();
    let line = |cx: &mut VisualTestContext| {
        work.update(cx, |w, cx| w.read_open_at_once("ses_releases", cx));
        cx.run_until_parked();
        work.read_with(cx, |w, cx| w.conversation().unwrap().read(cx).composer().read(cx).note().map(|n| n.text.to_string()))
    };
    peer.set_down(true);
    here.setup_away("key_devbox", NOW, true);
    assert_eq!(line(cx).as_deref(), Some("devbox is updating"));
    here.setup_present("key_devbox");
    assert_eq!(line(cx).as_deref(), Some("devbox is updating"));
    // A first summary late in the same interruption gives it no extra time.
    here.fleet_phase(2);
    home.update_in(cx, |home, _, cx| home.set_now(NOW + 590_000., cx));
    read_again(&home, cx);
    assert_eq!(line(cx).as_deref(), Some("devbox is updating"));
    cx.executor().advance_clock(std::time::Duration::from_secs(10));
    cx.run_until_parked();
    assert_eq!(line(cx).as_deref(), Some("devbox isn’t answering"));
    peer.set_down(false);
    assert_eq!(line(cx), None);
}

#[gpui::test]
fn a_rollback_supersedes_an_updating_message_on_the_saved_page(cx: &mut TestAppContext) {
    installed(cx, PREVIOUS, false);
    let here = StandIn::at(Replies::Never, NOW);
    here.share_setup_lists();
    here.fleet_phase(2);
    let peer = here.peer_box("key_devbox").unwrap();
    let (home, cx) = open(cx, here.clone());
    let work = workspace(&home, cx);
    work.update_in(cx, |w, window, cx| w.open_read_at_once("ses_releases", window, cx));
    cx.run_until_parked();
    let line = |cx: &mut VisualTestContext| work.read_with(cx, |w, cx| {
        w.conversation().unwrap().read(cx).composer().read(cx).note().map(|n| n.text.to_string())
    });
    peer.set_down(true);
    here.setup_away("key_devbox", NOW, true);
    work.update(cx, |w, cx| w.read_open_at_once("ses_releases", cx));
    cx.run_until_parked();
    assert_eq!(line(cx).as_deref(), Some("devbox is updating"));
    here.setup_present("key_devbox");
    peer.set_down(false);
    peer.info_says("releaseStep", json!("found"));
    peer.info_says("releaseProblem", json!("Startup failed"));
    peer.info_says("rolledBackTo", json!(PREVIOUS));
    read_again(&home, cx);
    assert!(shown(cx, "fleet-chip-warning"));
    assert!(!line(cx).is_some_and(|line| line.contains("updating")));
}

#[gpui::test]
fn a_switch_in_place_ends_at_a_confirmed_rollback(cx: &mut TestAppContext) {
    let (current, target) = ("0.8.0-beta.105", "0.8.0");
    installed(cx, current, false);
    let here = StandIn::at(Replies::Never, NOW);
    here.computers_alone();
    here.fleet_release(2, target, current);
    let (home, cx) = open(cx, here.clone());
    click(cx, "fleet-chip");
    let row = bounds(cx, "fleet-row-key_stand_in").unwrap();
    assert!(!shown(cx, "fleet-row-key_devbox"));
    here.set_down(true);
    here.replace_server();
    read_again(&home, cx);
    assert_eq!(bounds(cx, "fleet-row-key_stand_in"), Some(row));
    assert!(!shown(cx, "fleet-here-ways") && !shown(cx, "fleet-card-check"));
    here.set_down(false);
    here.fleet_release(6, target, current);
    read_again(&home, cx);
    assert!(shown(cx, "fleet-chip-warning") && shown(cx, "fleet-why-key_stand_in"));
}

#[gpui::test]
fn a_switch_in_place_has_one_deadline_even_if_the_connection_keeps_changing(cx: &mut TestAppContext) {
    installed(cx, PREVIOUS, false);
    let here = StandIn::at(Replies::Never, NOW);
    here.share_setup_lists();
    here.fleet_phase(2);
    here.more_computers(1);
    let peer = here.peer_box("key_devbox").unwrap();
    let (home, cx) = open(cx, here.clone());
    let work = workspace(&home, cx);
    work.update_in(cx, |w, window, cx| w.open_read_at_once("ses_releases", window, cx));
    cx.run_until_parked();
    click(cx, "fleet-chip");
    let peer_row = bounds(cx, "fleet-row-key_devbox").unwrap();
    assert!(shown(cx, "fleet-row-key_more_0"));
    peer.set_down(true);
    here.setup_away("key_devbox", NOW, true);
    for seconds in [0, 599, 600, 601, 1200] {
        if seconds > 0 {
            here.setup_present("key_devbox");
            peer.replace_server();
        }
        home.update_in(cx, |home, _, cx| {
            home.set_now(NOW + f64::from(seconds) * 1000., cx);
            home.read_at_once(cx);
            work.update(cx, |w, cx| w.read_open_at_once("ses_releases", cx));
        });
        cx.run_until_parked();
        let line = work.read_with(cx, |w, cx| w.conversation().unwrap().read(cx).composer().read(cx).note().unwrap().text.to_string());
        assert_eq!(line, if seconds < 600 { "devbox is updating" } else { "devbox isn’t answering" });
        assert_eq!(title(&home, cx).contains("Waiting for"), seconds >= 600);
        assert_eq!(bounds(cx, "fleet-row-key_devbox"), Some(peer_row));
        assert!(!shown(cx, "conversation-notices-more"));
    }
    here.computers_alone();
    here.more_computers(0);
    read_again(&home, cx);
    assert!(!shown(cx, "fleet-row-key_devbox") && !shown(cx, "fleet-row-key_more_0"));
}

#[gpui::test]
fn settings_keeps_the_update_in_place_while_this_computer_switches(cx: &mut TestAppContext) {
    installed(cx, PREVIOUS, false);
    let here = StandIn::at(Replies::Never, NOW);
    here.fleet_phase(2);
    here.row_says("key_devbox", json!({ "status": { "tone": "busy", "words": "Prepared" } }));
    here.setup_update(json!({
        "state": "ready", "version": RELEASE, "away": [],
        "behind": [{ "key": "key_devbox", "name": "devbox" }], "behindReasons": { "key_devbox": "Prepared" }
    }));
    let (home, cx) = open(cx, here.clone());
    computers(&home, cx);
    click(cx, "settings-computer-key_devbox");
    let page = workspace(&home, cx).read_with(cx, |w, cx| w.area_view(Area::Settings).unwrap().read(cx).computers_page().unwrap().clone());
    let notice = page.read_with(cx, |page, _| page.said("notice-behind")).expect("the peer's update");
    let before = bounds(cx, "settings-computer-key_devbox-standing").unwrap();
    for down in [true, false] {
        here.set_down(down);
        read_again(&home, cx);
        assert_eq!(page.read_with(cx, |page, _| page.said("notice-behind")), Some(notice.clone()));
        assert_eq!(bounds(cx, "settings-computer-key_devbox-standing"), Some(before));
        assert!(!shown(cx, "settings-computers-unchecked"));
        if down {
            assert!(page.read_with(cx, |page, _| page.unchecked().is_some() && page.head_menu().is_empty()));
            assert!(!shown(cx, "notice-behind-action"));
        }
    }
}

/// The setup can still say "away" while its update row confirms a switch. The
/// card needn't have been opened (which would ask that computer directly).
#[gpui::test]
fn settings_uses_the_known_switch_even_with_the_card_closed(cx: &mut TestAppContext) {
    installed(cx, PREVIOUS, false);
    let here = StandIn::at(Replies::Never, NOW);
    here.fleet_phase(3);
    here.row_says("key_devbox", json!({ "reach": "away", "status": { "tone": "away", "words": "Offline" } }));
    here.peer_box("key_devbox").unwrap().set_down(true);
    let (home, cx) = open(cx, here.clone());
    computers(&home, cx);
    click(cx, "settings-computer-key_devbox");
    let settings = workspace(&home, cx).read_with(cx, |w, cx| w.area_view(Area::Settings).unwrap().read(cx).settings().unwrap().clone());
    let line = settings.read_with(cx, |view, cx| view.head_said(cx)).unwrap();
    assert_eq!(line.words, "devbox is updating");
    assert!(!shown(cx, "notice-away-action") && !shown(cx, "fleet-card"));
}

#[gpui::test]
fn a_release_remembered_from_one_computer_never_tells_another_to_check(cx: &mut TestAppContext) {
    installed(cx, RELEASE, false);
    let here = StandIn::at(Replies::Never, NOW);
    here.fleet_phase(5);
    here.info_says("releaseTarget", json!("0.8.0-beta.45"));
    here.info_says("releaseStep", json!("ready"));
    let (home, cx) = open(cx, here.clone());
    click(cx, "fleet-chip");
    assert!(shown(cx, "fleet-card-check"));
    here.set_down(true);
    read_again(&home, cx);
    assert!(title(&home, cx).contains("switching versions"));
    assert!(!shown(cx, "fleet-card-check"));
}

#[gpui::test]
fn a_local_switch_that_never_finishes_keeps_its_row_and_can_be_checked_again(cx: &mut TestAppContext) {
    installed(cx, PREVIOUS, false);
    let here = StandIn::at(Replies::Never, NOW);
    here.fleet_phase(2);
    let (home, cx) = open(cx, here.clone());
    click(cx, "fleet-chip");
    let row = bounds(cx, "fleet-row-key_stand_in").unwrap();
    here.set_down(true);
    read_again(&home, cx);
    assert!(!shown(cx, "fleet-here-again"));
    for seconds in [600, 620] {
        home.update_in(cx, |home, _, cx| home.set_now(NOW + f64::from(seconds) * 1000., cx));
        read_again(&home, cx);
        assert_eq!(bounds(cx, "fleet-row-key_stand_in"), Some(row));
        assert!(shown(cx, "fleet-here-again"));
        assert!(shown(cx, "fleet-row-key_devbox"));
    }
    here.set_down(false);
    here.fleet_phase(5);
    click(cx, "fleet-here-again");
    assert!(!shown(cx, "fleet-here-again"));
    assert!(shown(cx, "fleet-mark-checklist-key_stand_in-done"));
}

#[gpui::test]
fn a_kept_failure_does_not_keep_permission_to_retry(cx: &mut TestAppContext) {
    let here = StandIn::at(Replies::Never, NOW);
    here.fleet_sample(true, false, NOW);
    let (home, cx) = open(cx, here.clone());
    click(cx, "fleet-chip");
    assert!(shown(cx, "fleet-card-update-key_devbox"));
    let peer = here.peer_box("key_devbox").unwrap();
    peer.set_down(true);
    read_again(&home, cx);
    assert!(shown(cx, "fleet-why-key_devbox"));
    assert!(!shown(cx, "fleet-card-update-key_devbox"));
    assert!(here.seen_at("POST", "kuvo/update/retry").is_empty());
    peer.set_down(false);
    read_again(&home, cx);
    assert!(shown(cx, "fleet-card-update-key_devbox"));
}

fn installed(cx: &mut TestAppContext, version: &str, rollback: bool) {
    let app = kuvo::updates::stand_in::StandIn::installed(version, None);
    if rollback {
        app.facts.borrow_mut().back = Some((RELEASE.into(), "Kuvo went back to beta.43.".into()));
    }
    cx.update(|cx| kuvo::updates::Updates::install(std::rc::Rc::new(app), None, cx));
}

#[gpui::test]
fn the_checklist_does_not_confirm_a_different_build_of_the_same_version(cx: &mut TestAppContext) {
    installed(cx, RELEASE, false);
    let server = StandIn::at(Replies::Never, NOW);
    server.fleet_update(
        json!({ "target": RELEASE, "stage": "downloading", "phase": "switching", "done": 1, "updating": 1,
            "behind": 0, "failed": 0, "dismissed": false, "failures": [], "shown": true }),
        vec![
            ("key_stand_in", json!({ "current": RELEASE, "target": RELEASE, "state": "up-to-date", "canRetry": false,
                "line": { "words": "Up to date", "brief": "Up to date", "tone": "done", "phase": "done" } })),
            ("key_devbox", json!({ "current": RELEASE, "target": RELEASE, "state": "getting-ready", "canRetry": false,
                "currentSha256": "a".repeat(64), "targetSha256": "b".repeat(64),
                "line": { "words": "Getting ready…", "brief": "Getting ready…", "tone": "working", "phase": "getting-ready" } })),
        ],
    );
    let (_, cx) = open(cx, server);
    click(cx, "fleet-chip");
    assert!(shown(cx, "fleet-mark-checklist-key_stand_in-done"));
    assert!(!shown(cx, "fleet-mark-checklist-key_devbox-done"));
    assert!(shown(cx, "fleet-mark-checklist-key_devbox-warning"));
    assert!(shown(cx, "fleet-why-key_devbox"));
}

#[gpui::test]
fn release_completion_waits_for_the_open_app(cx: &mut TestAppContext) {
    installed(cx, PREVIOUS, false);
    let server = StandIn::at(Replies::Never, NOW);
    server.fleet_phase(5);
    let (_, cx) = open(cx, server);
    assert!(!shown(cx, "fleet-chip-check"), "only the computers updated");
}

#[gpui::test]
fn release_rollback_withdraws_success(cx: &mut TestAppContext) {
    installed(cx, PREVIOUS, true);
    let server = StandIn::at(Replies::Never, NOW);
    server.fleet_phase(5);
    let (_, cx) = open(cx, server);
    assert!(shown(cx, "fleet-chip-warning") && !shown(cx, "fleet-chip-check"));
}

#[gpui::test]
fn release_offline_other_does_not_hold_up_work(cx: &mut TestAppContext) {
    installed(cx, RELEASE, false);
    let server = StandIn::at(Replies::Never, NOW);
    server.fleet_phase(4);
    let (_, cx) = open(cx, server);
    assert!(shown(cx, "fleet-chip-check"));
    click(cx, "fleet-chip");
    assert!(shown(cx, "fleet-row-app") && shown(cx, "fleet-row-key_old"));
}

#[gpui::test]
fn release_wake_and_reconnect_require_features_again(cx: &mut TestAppContext) {
    installed(cx, RELEASE, false);
    let server = StandIn::at(Replies::Never, NOW);
    server.fleet_phase(5);
    let (home, cx) = open(cx, server.clone());
    assert!(shown(cx, "fleet-chip-check"));
    server.set_lacks(&["sessions.list"]);
    home.read_with(cx, |home, _| home.boxes().wake());
    workspace(&home, cx).update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert!(!shown(cx, "fleet-chip-check"), "same version but missing sessions");
    server.set_lacks(&[]);
    read_again(&home, cx);
    assert!(shown(cx, "fleet-chip-check"));
}

#[gpui::test]
fn release_timeout_drops_the_last_confirmation(cx: &mut TestAppContext) {
    installed(cx, RELEASE, false);
    let server = StandIn::at(Replies::Never, NOW);
    server.fleet_phase(5);
    let (home, cx) = open(cx, server.clone());
    assert!(shown(cx, "fleet-chip-check"));
    server.set_down(true);
    read_again(&home, cx);
    assert!(!shown(cx, "fleet-chip-check"));
    click(cx, "fleet-chip");
    assert!(shown(cx, "fleet-row-here") && shown(cx, "fleet-here-again") && shown(cx, "fleet-row-app"));
    assert!(!shown(cx, "fleet-row-key_stand_in"), "no version is said of it");
}

#[gpui::test]
fn release_follows_new_bot_destination(cx: &mut TestAppContext) {
    installed(cx, RELEASE, false);
    let server = StandIn::at(Replies::Never, NOW);
    server.share_setup_lists();
    server.fleet_phase(3);
    let (_, cx) = open(cx, server);
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    assert!(shown(cx, "fleet-chip-check"));
    click(cx, "runs-on-chip");
    click(cx, "menu-item-devbox");
    assert!(!shown(cx, "fleet-chip-check"));
}

/// This Mac's box answers once, then stops: its list is kept, and known to be only what it last
/// said until it answers again.
#[gpui::test]
fn what_a_stopped_box_last_said_isnt_current(cx: &mut TestAppContext) {
    let server = StandIn::at(Replies::Never, NOW);
    server.fleet_phase(2);
    let (home, cx) = open(cx, server.clone());
    let read = |home: &Entity<Home>, cx: &mut VisualTestContext| {
        workspace(home, cx).read_with(cx, |workspace, _| (workspace.computers_current(), workspace.fleet_rows().len()))
    };
    let (current, listed) = read(&home, cx);
    assert!(current && listed > 1);

    server.set_down(true);
    read_again(&home, cx);
    assert_eq!(read(&home, cx), (false, listed));

    server.set_down(false);
    read_again(&home, cx);
    assert_eq!(read(&home, cx), (true, listed));
}

/// The app is on beta.100 and three computers on beta.67, each up to date by the feed it reads, as a
/// release that reached the app first leaves them.
fn behind_the_app(cx: &mut TestAppContext) -> StandIn {
    let (app, theirs) = ("0.8.0-beta.100", "0.8.0-beta.67");
    installed(cx, app, false);
    let server = StandIn::at(Replies::Never, NOW);
    let row = json!({ "current": theirs, "target": theirs, "state": "up-to-date", "canRetry": false,
        "line": { "words": "beta.67 · Up to date", "brief": "Up to date", "tone": "done", "phase": "done" } });
    server.fleet_phase(5);
    server.fleet_update(
        json!({ "target": theirs, "stage": "finished", "phase": "done", "done": 4, "updating": 0, "behind": 0, "failed": 0,
            "dismissed": false, "failures": [], "shown": false }),
        ["key_stand_in", "key_devbox", "key_studio", "key_old"].map(|key| (key, row.clone())).to_vec(),
    );
    server
}

fn title(home: &Entity<Home>, cx: &mut VisualTestContext) -> String {
    workspace(home, cx).read_with(cx, |workspace, cx| workspace.update_title(cx)).expect("the update's title")
}

/// A user's screenshot: for a day, "Preparing" and a spinner on computers with nothing to prepare.
#[gpui::test]
fn computers_that_found_nothing_newer_than_they_run_never_spin(cx: &mut TestAppContext) {
    let server = behind_the_app(cx);
    for each in [Some("key_devbox"), Some("key_studio"), None] {
        let computer = each.map_or_else(|| server.clone(), |key| server.peer_box(key).unwrap());
        computer.info_says("releaseCheck", json!("nothing-newer"));
        computer.info_says("releaseChecked", json!(NOW - 300_000.));
    }
    // (key_old is from before computers said how their checks went.)
    let (home, cx) = open(cx, server.clone());
    assert!(shown(cx, "fleet-chip-waiting") && !shown(cx, "fleet-chip-spinner"));
    click(cx, "fleet-chip");
    for key in ["key_stand_in", "key_devbox", "key_studio", "key_old"] {
        assert!(shown(cx, &format!("fleet-mark-checklist-{key}-still")), "{key}: nothing is under way");
        assert!(!shown(cx, &format!("fleet-mark-checklist-{key}-getting-ready")), "{key}");
    }
    assert!(!title(&home, cx).starts_with("Preparing"), "no computer is preparing");

    // Check Now asks each of them, and says so while they look.
    click(cx, "fleet-card-check");
    for key in ["key_devbox", "key_studio", "key_old"] {
        assert_eq!(server.peer_box(key).unwrap().seen_at("POST", "kuvo/update").len(), 1, "{key} is asked once");
    }
    assert_eq!(server.seen_at("POST", "kuvo/update").len(), 1);
    assert!(!shown(cx, "fleet-card-error"));
    assert!(!shown(cx, "fleet-card-check"), "they're looking already");
    assert!(!shown(cx, "fleet-chip-spinner"), "looking isn't updating");
}

/// One computer downloads, one is asleep, one is off: only the first spins, each says which it is.
#[gpui::test]
fn only_the_computer_that_is_downloading_spins(cx: &mut TestAppContext) {
    let server = behind_the_app(cx);
    server.info_says("releaseCheck", json!("found"));
    server.info_says("releaseTarget", json!("0.8.0-beta.100"));
    server.info_says("releaseStep", json!("getting-ready"));
    server.peer_box("key_devbox").unwrap().info_says("releaseCheck", json!("never"));
    server.peer_box("key_old").unwrap().set_down(true);
    let sandbox = Sandbox::new("nap", "pro", "monthly", "ready", "2027-01-02T00:00:00.000Z")
        .saying(json!({ "standby": { "words": "Standby · wakes automatically" } }), json!({ "reach": "away", "title": "Available" }));
    server.cloud(Cloud::signed_in(vec![sandbox], Licence::Included));
    let (home, cx) = open(cx, server.clone());
    assert!(shown(cx, "fleet-chip-spinner"));
    click(cx, "fleet-chip");
    assert!(shown(cx, "fleet-mark-checklist-key_stand_in-getting-ready"));
    assert!(shown(cx, "fleet-mark-checklist-key_devbox-still"));
    assert!(shown(cx, "fleet-mark-checklist-key_old-off"));
    assert!(shown(cx, "fleet-mark-checklist-key_sb_nap-off"), "asleep");
    assert_eq!(title(&home, cx), "Preparing Kuvo 0.8.0-beta.100");

    // It stops, as an updater that waits to try again does: its spinner stops with it.
    server.info_says("releaseStep", json!("found"));
    click(cx, "fleet-chip");
    click(cx, "fleet-chip");
    assert!(shown(cx, "fleet-mark-checklist-key_stand_in-still"));
    assert!(shown(cx, "fleet-chip-waiting") && !shown(cx, "fleet-chip-spinner"));
}

#[gpui::test]
fn a_refused_check_now_names_the_computer(cx: &mut TestAppContext) {
    let server = behind_the_app(cx);
    server.info_says("releaseCheck", json!("found"));
    server.peer_box("key_devbox").unwrap().refuses_checks("This computer’s box is stopped.");
    let (_, cx) = open(cx, server);
    click(cx, "fleet-chip");
    click(cx, "fleet-card-check");
    assert!(shown(cx, "fleet-card-error"));
}

/// This Mac's Kuvo runs and gives no answer: that's said, not a version or an update of it, and it
/// can be asked again.
#[gpui::test]
fn a_kuvo_that_gives_no_answer_is_said_to_and_asked_again(cx: &mut TestAppContext) {
    let server = behind_the_app(cx);
    server.info_says("releaseCheck", json!("nothing-newer"));
    let (home, cx) = open(cx, server.clone());
    click(cx, "fleet-chip");
    assert!(!shown(cx, "fleet-here-ways") && shown(cx, "fleet-row-key_stand_in"));
    server.set_down(true);
    click(cx, "fleet-chip");
    click(cx, "fleet-chip");
    read_again(&home, cx);
    assert!(shown(cx, "fleet-row-here") && shown(cx, "fleet-here-again") && !shown(cx, "fleet-row-key_stand_in"));
    assert!(shown(cx, "fleet-chip-waiting") && !shown(cx, "fleet-chip-spinner") && !shown(cx, "fleet-here-start"));
    server.set_down(false);
    click(cx, "fleet-here-again");
    assert!(shown(cx, "fleet-row-key_stand_in") && !shown(cx, "fleet-here-ways"));
}
