//! Remove Kuvo from a computer (#5111), as someone uses it against the stand-in box (nothing real
//! is reached): the sheet each computer's own box describes, both choices with neither picked, the
//! uncommitted work All Data would delete and the box it asks to have ticked, the main computer's
//! role moving first, a computer that's away (unlinked now, never wiped later), and the Advanced
//! tab opening the same sheet; and a rented sandbox, which is cancelled, never removed. Clicks go
//! through the window. What the removal does on the computer
//! itself is the box's, tested in `box/crates/kuvo_setup/tests/leaving.rs`.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::computers::ComputersView;
use kuvo::remove_kuvo::{Follow, RemoveKuvo, Removes};
use kuvo::stand_in::areas::removal_sheet;
use kuvo::stand_in::cloud::{Cloud, Licence, Sandbox};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::areas::{RemovalSheet, RemovalStarted};
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, Entity<ComputersView>, &mut VisualTestContext) {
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
    click(cx, "rail-settings");
    let page = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Settings).and_then(|view| view.read(cx).computers_page().cloned())).expect("Computers' page");
    (workspace, page, cx)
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

fn sent(stand_in: &StandIn, method: &str, route: &str) -> Option<serde_json::Value> {
    stand_in.seen_at(method, route).last().map(|seen| seen.body.clone().unwrap_or(serde_json::Value::Null))
}

/// This Mac, the main computer, and devbox (with `dirty` uncommitted work), each describing its
/// own removal.
fn removing(dirty: bool) -> (StandIn, StandIn) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.setup_roles();
    stand_in.removes_kuvo(removal_sheet("Stand-in Mac", Some("devbox"), false, true), removal_sheet("devbox", None, dirty, false));
    let devbox = stand_in.peer_box("key_devbox").expect("devbox's box");
    (stand_in, devbox)
}

fn ready(page: &Entity<ComputersView>, cx: &mut VisualTestContext) -> Option<bool> {
    page.read_with(cx, |page, cx| page.sheet_ready(cx))
}

/// Remove… opens the sheet devbox's own box describes: both choices, neither picked, so its red
/// button does nothing until one is; Keep Data then goes to devbox itself.
#[gpui::test]
fn neither_choice_is_picked_until_one_is_and_keep_data_goes_to_that_computer(cx: &mut TestAppContext) {
    let (stand_in, devbox) = removing(false);
    let (_, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-key_devbox");
    click(cx, "action-remove-button");
    assert_eq!(page.read_with(cx, |page, _| page.sheet_open()), Some("remove-kuvo"));
    assert!(shown(cx, "remove-kuvo-keep") && shown(cx, "remove-kuvo-all"));
    assert!(shown(cx, "remove-kuvo-size"), "All Data says its size");
    assert!(!shown(cx, "remove-kuvo-uncommitted") && !shown(cx, "remove-kuvo-main"));
    assert_eq!(ready(&page, cx), Some(false), "nothing is picked for you");
    click(cx, "computers-sheet-go");
    assert!(devbox.seen_at("POST", "kuvo/removal").is_empty(), "a wipe is never one press away");

    click(cx, "remove-kuvo-keep");
    assert_eq!(ready(&page, cx), Some(true));
    click(cx, "computers-sheet-go");
    assert_eq!(sent(&devbox, "POST", "kuvo/removal"), Some(json!({ "choice": "keep" })));
    assert!(stand_in.seen_at("POST", "kuvo/removal").is_empty(), "this Mac's own Kuvo stays");
    assert!(stand_in.seen_at("POST", "kuvo/computers/key_devbox/unlink-and-wipe").is_empty());
    assert!(shown(cx, "remove-kuvo-removing"));
}

/// All Data on a computer with uncommitted work: each worktree is listed, and the button waits for
/// the box confirming they'll be deleted; what's sent says how many the user was shown.
#[gpui::test]
fn all_data_with_uncommitted_work_waits_for_its_box_ticked(cx: &mut TestAppContext) {
    let (stand_in, devbox) = removing(true);
    let (_, page, cx) = open(cx, stand_in);
    click(cx, "settings-computer-key_devbox");
    click(cx, "action-remove-button");
    assert!(shown(cx, "remove-kuvo-uncommitted"), "the uncommitted work is listed before any choice");
    assert!(shown(cx, "remove-kuvo-copy-0") && shown(cx, "remove-kuvo-copy-1"), "another computer's paths are copied, not opened");
    assert!(!shown(cx, "remove-kuvo-discard"), "Keep Data needs no box ticked");
    click(cx, "remove-kuvo-all");
    assert!(shown(cx, "remove-kuvo-discard"));
    assert_eq!(ready(&page, cx), Some(false));
    click(cx, "computers-sheet-go");
    assert!(devbox.seen_at("POST", "kuvo/removal").is_empty());
    click(cx, "remove-kuvo-discard");
    assert_eq!(ready(&page, cx), Some(true));
    click(cx, "computers-sheet-go");
    assert_eq!(sent(&devbox, "POST", "kuvo/removal"), Some(json!({ "choice": "all", "discard": 2 })));
}

/// The main computer: the sheet says first who takes its role, in its box's words.
#[gpui::test]
fn the_main_computer_says_its_role_moves_first(cx: &mut TestAppContext) {
    let (stand_in, _) = removing(false);
    let (_, page, cx) = open(cx, stand_in.clone());
    click(cx, "settings-computer-here");
    click(cx, "action-remove-button");
    assert_eq!(page.read_with(cx, |page, _| page.sheet_open()), Some("remove-kuvo"));
    assert!(shown(cx, "remove-kuvo-main"));
    click(cx, "remove-kuvo-all");
    click(cx, "computers-sheet-go");
    assert_eq!(sent(&stand_in, "POST", "kuvo/removal"), Some(json!({ "choice": "all" })));
    // (The box leaves the setup itself, its role handed over first: the app asks nothing else.)
    assert!(stand_in.seen_at("POST", "kuvo/computers/key_stand_in/unlink").is_empty());
    assert!(stand_in.seen_at("POST", "kuvo/setup/handover").is_empty());
}

/// A computer that's away is unlinked now, its trust revoked, its files left alone: never a wipe
/// left for when it's back, and never a removal asked of a box that can't answer.
#[gpui::test]
fn an_away_computer_is_unlinked_now_and_never_wiped_later(cx: &mut TestAppContext) {
    let (stand_in, _) = removing(false);
    stand_in.more_computers(3);
    let (workspace, page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("computer:key_more_2", window, cx));
    cx.run_until_parked();
    click(cx, "action-remove-button");
    assert_eq!(page.read_with(cx, |page, _| page.sheet_open()), Some("unlink-away"));
    assert!(shown(cx, "unlink-away-now") && shown(cx, "unlink-away-files"));
    click(cx, "computers-sheet-go");
    assert_eq!(sent(&stand_in, "POST", "kuvo/computers/key_more_2/unlink"), Some(json!({})));
    assert!(stand_in.seen_at("POST", "kuvo/computers/key_more_2/unlink-and-wipe").is_empty());
    assert!(stand_in.seen_at("GET", "kuvo/removal").is_empty() && stand_in.seen_at("POST", "kuvo/removal").is_empty());
}

/// The Advanced tab's Remove Kuvo opens the same sheet, on the computer's page in Computers.
#[gpui::test]
fn the_advanced_tab_opens_the_same_sheet(cx: &mut TestAppContext) {
    let (stand_in, _) = removing(false);
    let (workspace, page, cx) = open(cx, stand_in);
    workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("box//advanced", window, cx));
    cx.run_until_parked();
    let settings = workspace
        .read_with(cx, |workspace, cx| workspace.area_view(workspace.area()).and_then(|view| view.read(cx).settings().cloned()))
        .expect("Settings");
    settings.update(cx, |view, cx| view.act(kuvo::settings::Act::RemoveKuvo, cx));
    cx.run_until_parked();
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Settings);
    assert_eq!(page.read_with(cx, |page, _| page.sheet_open()), Some("remove-kuvo"));
    assert!(shown(cx, "remove-kuvo-main"), "this Mac's own sheet");
}

/// A rented sandbox is cancelled, never removed: its box's Advanced tab offers Cancel Sandbox…,
/// which opens the sandbox's own Cancel Sandbox on its page in Computers (asked first; its export
/// is on that page once it ends), and a Remove asked of it (an older box's) opens the same, never
/// the Remove sheet.
#[gpui::test]
fn a_rented_sandbox_is_cancelled_never_removed(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_in(vec![Sandbox::new("ci-runner", "pro", "yearly", "ready", "2026-12-28T00:00:00.000Z")], Licence::Included));
    // (Its Advanced tab as a sandbox's box describes it.)
    stand_in.rented_sandbox();
    let (workspace, page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, _, cx| workspace.account().clone().update(cx, |account, cx| account.refresh(cx)));
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| workspace.show_setting("box//advanced", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "row-cancel-sandbox") && !shown(cx, "row-remove-kuvo"), "Cancel Sandbox, never Remove Kuvo");
    let settings = workspace
        .read_with(cx, |workspace, cx| workspace.area_view(workspace.area()).and_then(|view| view.read(cx).settings().cloned()))
        .expect("Settings");
    settings.update(cx, |view, cx| view.act(kuvo::settings::Act::CancelSandbox, cx));
    cx.run_until_parked();
    // (The page of the computer the tab is for: here the stand-in's own, which has no plan of
    // the account's to cancel, so its page alone.)
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Settings);
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), kuvo::computers::Shown::This);
    assert_eq!(page.read_with(cx, |page, _| page.confirm_words()), None);

    // A sandbox's own Cancel, as its Advanced tab asks for it by its key: asked first, then
    // cancelled at the box.
    let cancel = |page: &Entity<ComputersView>, cx: &mut VisualTestContext| page.read_with(cx, |page, _| page.confirm_words().map(|(title, _, _)| title));
    workspace.update_in(cx, |workspace, window, cx| workspace.show_in_computers("cancel-sandbox:key_sb_ci-runner", window, cx));
    cx.run_until_parked();
    assert_eq!(cancel(&page, cx).as_deref(), Some("Cancel ci-runner?"));
    assert_eq!(page.read_with(cx, |page, _| page.sheet_open()), None);
    click(cx, "computers-confirm-go");
    assert_eq!(stand_in.cloud_now().unwrap().cancelled, vec!["sub_ci-runner".to_owned()]);
}

/// Remove asked of a rented sandbox (as an older box still offers it) opens its Cancel Sandbox,
/// never the Remove sheet, and asks nothing of its box.
#[gpui::test]
fn remove_asked_of_a_sandbox_opens_its_cancel(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.cloud(Cloud::signed_in(vec![Sandbox::new("ci-runner", "pro", "yearly", "ready", "2026-12-28T00:00:00.000Z")], Licence::Included));
    stand_in.removes_kuvo(removal_sheet("Stand-in Mac", None, false, true), removal_sheet("devbox", None, false, false));
    let (workspace, page, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, _, cx| workspace.account().clone().update(cx, |account, cx| account.refresh(cx)));
    cx.run_until_parked();
    page.update(cx, |page, cx| page.open_removal("key_sb_ci-runner", cx));
    cx.run_until_parked();
    assert_eq!(page.read_with(cx, |page, _| page.sheet_open()), None);
    assert_eq!(page.read_with(cx, |page, _| page.confirm_words().map(|(title, _, _)| title)).as_deref(), Some("Cancel ci-runner?"));
    assert!(stand_in.seen_at("GET", "kuvo/removal").is_empty() && stand_in.seen_at("POST", "kuvo/removal").is_empty());
}

/// This PC's Kuvo, which stops answering once it has handed the removal over, and whose erase then
/// fails (Windows' uninstall asks how it ended).
struct StopsThenFails {
    asked: std::sync::atomic::AtomicUsize,
}

impl Removes for StopsThenFails {
    fn sheet(&self) -> Result<RemovalSheet, String> {
        serde_json::from_value(removal_sheet("this PC", None, false, false)).map_err(|error| error.to_string())
    }

    fn remove(&self, _: &str, _: Option<usize>) -> Result<RemovalStarted, String> {
        Ok(RemovalStarted { state: "removing".into(), ..Default::default() })
    }

    fn standing(&self) -> Result<RemovalSheet, String> {
        if self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0 {
            return Err("it isn’t answering".into());
        }
        Ok(RemovalSheet { state: Some("removing".into()), ..self.sheet()? })
    }

    fn ended(&self, choice: &str) -> Result<(), String> {
        assert_eq!(choice, "all");
        Err("Another program has something in Kuvo’s folder open.".into())
    }
}

/// A removal that failed after Kuvo had stopped says so, with the choices there again: never that
/// everything is gone.
#[gpui::test]
fn a_removal_that_fails_once_kuvo_stopped_is_never_called_done(cx: &mut TestAppContext) {
    cx.update(|cx| Theme::init(Appearance::Light, cx));
    let asks = std::sync::Arc::new(StopsThenFails { asked: Default::default() });
    let view = cx.update(|cx| gpui::AppContext::new(cx, |cx| RemoveKuvo::new(Some(asks), "this PC".into(), true, true, cx)));
    view.update(cx, |view, cx| view.read(cx));
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        view.pick("all", false, cx);
        view.go(cx);
    });
    for _ in 0..5 {
        cx.executor().advance_clock(Follow::EVERY);
        cx.run_until_parked();
    }
    view.read_with(cx, |view, _| {
        assert_eq!(view.refused(), Some("Another program has something in Kuvo’s folder open."));
        assert_eq!(view.ready(), Some(true), "it can be asked again");
    });
}

/// In a window of its own, what was refused is shown with the buttons still there.
#[gpui::test]
fn its_own_window_grows_to_show_why_it_failed(cx: &mut TestAppContext) {
    cx.update(|cx| Theme::init(Appearance::Light, cx));
    let asks = std::sync::Arc::new(StopsThenFails { asked: Default::default() });
    let window = cx.add_window(move |_, cx| RemoveKuvo::new(Some(asks), "this PC".into(), true, true, cx).in_a_window());
    let view = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(600.), px(348.)));
    view.update(cx, |view, cx| view.read(cx));
    cx.run_until_parked();
    assert_eq!(cx.update(|window, _| window.viewport_size().height), px(348.), "its choices fit");
    view.update(cx, |view, cx| {
        view.pick("all", false, cx);
        view.go(cx);
    });
    for _ in 0..5 {
        cx.executor().advance_clock(Follow::EVERY);
        cx.run_until_parked();
    }
    assert!(shown(cx, "sheet-problem"));
    // (The test's window only notes the size it's asked for.)
    let asked = cx.update(|window, _| window.bounds().size);
    cx.simulate_resize(asked);
    let go = bounds(cx, "computers-sheet-go").expect("its button");
    let height = cx.update(|window, _| window.viewport_size().height);
    assert!(height > px(348.) && go.bottom() <= height, "the button ends at {:?} of {height:?}", go.bottom());
}
