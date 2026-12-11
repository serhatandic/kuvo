//! A computer's Settings tabs read whole (`settings.tabs`, #5807), against the stand-in box
//! answering as the real one does: a tab is drawn only once all of it has come, never part by
//! part. Nothing shows for a moment, then one quiet "Reading…"; no answer for a while, Try Again;
//! a tab read before stays as it was while its computer is away, its changes off. Accounts,
//! Models and Usage are drawn from the pages the box describes, in its words.
//!
//! The tabs are read on threads of their own (a computer slow to answer holds nothing up), so
//! these wait for them on the clock of the wall, and move the window's clock only to pass its
//! moments.

use std::time::{Duration, Instant};

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::settings::{SettingsView, UNANSWERED};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1280.), px(1800.)));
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

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

fn settings(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<SettingsView> {
    workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Settings).and_then(|view| view.read(cx).settings().cloned())).expect("Settings")
}

/// Lets the threads a tab is read on answer, without moving the window's clock, until `check`.
fn until(cx: &mut VisualTestContext, what: &str, check: impl Fn(&mut VisualTestContext) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        cx.run_until_parked();
        if check(cx) {
            return;
        }
        assert!(Instant::now() < deadline, "waited for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn rows(view: &Entity<SettingsView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, _| view.page_rows())
}

/// This computer's settings, its Overview read whole.
fn this_computer(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<SettingsView> {
    click(cx, "rail-settings");
    click(cx, "settings-computer-here");
    let view = settings(workspace, cx);
    until(cx, "its Overview", |cx| rows(&view, cx).iter().any(|row| row == "row-state"));
    view
}

/// The user's (12-09): "most setting views load sections in parallel which causes gradual layout
/// shift". A tab is drawn whole or not at all: one quiet "Reading…" (kuvo_ui's, which shows
/// nothing its first moment), then all of its sections at once, from one answer.
#[gpui::test]
fn a_tab_shows_one_reading_line_then_all_of_it_at_once(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.settings_tabs(true);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = this_computer(&workspace, cx);
    stand_in.hold_settings_tabs(true);
    click(cx, "settings-tab-accounts");
    // Asked: one quiet line in place of all of it, and none of its parts.
    assert!(rows(&view, cx).is_empty(), "nothing of it yet: {:?}", rows(&view, cx));
    assert_eq!(view.read_with(cx, |view, _| view.page_words()).trim(), "Reading…");
    assert!(bounds(cx, "page-loading").is_some(), "the page's one loading line");
    // A moment on, still only that.
    cx.executor().advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.page_words()).trim(), "Reading…");
    assert!(rows(&view, cx).is_empty());
    // Its answer: both its sections, together, in the box's words.
    stand_in.hold_settings_tabs(false);
    until(cx, "the whole tab", |cx| !rows(&view, cx).is_empty());
    let cards: Vec<String> = view.read_with(cx, |view, _| view.page_cards()).into_iter().map(|(heading, _)| heading).collect();
    assert!(cards.iter().any(|heading| heading == "Coding Agents") && cards.iter().any(|heading| heading == "Notices"), "{cards:?}");
    assert!(rows(&view, cx).iter().any(|row| row == "row-account-agents-claude-code") && rows(&view, cx).iter().any(|row| row == "row-underTenPercent"));
    assert!(!view.read_with(cx, |view, _| view.page_words()).contains("Reading…"));
    // One answer for the tab: no section, and none of Accounts' own routes, asked one by one.
    assert_eq!(stand_in.seen_at("GET", "kuvo/settings/tabs/accounts").len(), 1);
    for one in ["kuvo/settings/accounts", "kuvo/settings/usage", "kuvo/accounts/catalog", "kuvo/agents/api/kuvo/usage/settings"] {
        assert!(stand_in.seen_at("GET", one).is_empty(), "{one} wasn't asked by itself");
    }
}

/// No answer for a while: what didn't come and Try Again, in place of the tab; Try Again asks
/// for it whole again, and it's drawn once it comes.
#[gpui::test]
fn a_tab_with_no_answer_offers_try_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.settings_tabs(true);
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = this_computer(&workspace, cx);
    stand_in.hold_settings_tabs(true);
    click(cx, "settings-tab-browser");
    cx.executor().advance_clock(UNANSWERED - std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(bounds(cx, "settings-tab-unanswered").is_none(), "not yet");
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(bounds(cx, "settings-tab-unanswered").is_some() && bounds(cx, "settings-tab-unanswered-retry").is_some(), "Try Again");
    assert!(rows(&view, cx).is_empty());
    click(cx, "settings-tab-unanswered-retry");
    until(cx, "asked again", |_| stand_in.seen_at("GET", "kuvo/settings/tabs/browser").len() == 2);
    assert!(bounds(cx, "settings-tab-unanswered").is_none(), "waiting again");
    stand_in.hold_settings_tabs(false);
    until(cx, "the tab", |cx| rows(&view, cx).iter().any(|row| row == "row-search-engine"));
}

/// Another computer away: the tab read from it before stays as it was, under the line that says
/// how old it is, with its changes off; it's never drawn half or empty.
#[gpui::test]
fn an_away_computers_tab_stays_whole_with_its_line_and_its_changes_off(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    devbox.settings_tabs(true);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "rail-settings");
    click(cx, "settings-computer-key_devbox");
    let view = settings(&workspace, cx);
    click(cx, "settings-tab-browser");
    until(cx, "devbox's Browser", |cx| rows(&view, cx).iter().any(|row| row == "row-tidies"));
    assert_eq!(devbox.seen_at("GET", "kuvo/settings/tabs/browser").len(), 1, "read whole");
    assert_eq!(view.read_with(cx, |view, _| view.row_changes("row-tidies")), Some(true));
    // Away now.
    let mut computers = workspace.read_with(cx, |workspace, _| match workspace.computers() {
        kuvo::areas::Reading::Ready(computers) => computers.clone(),
        _ => panic!("your computers read"),
    });
    computers.iter_mut().filter(|computer| computer.key == "key_devbox").for_each(|computer| computer.reach = "away".into());
    view.update(cx, |view, cx| view.set_computers(kuvo::areas::Reading::Ready(computers), cx));
    until(cx, "the line", |cx| view.read_with(cx, |view, _| view.stale_line()).is_some());
    let kept = rows(&view, cx);
    assert!(kept.iter().any(|row| row == "row-tidies") && kept.iter().any(|row| row == "row-search-engine"), "the tab as it was: {kept:?}");
    assert_eq!(view.read_with(cx, |view, _| view.row_changes("row-tidies")), Some(false), "its changes off");
    assert!(!view.read_with(cx, |view, _| view.page_words()).contains("Reading…"));
}
