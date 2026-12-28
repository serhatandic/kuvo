//! A rented computer that sleeps: what's asked of it works, on one wake however much is asked
//! meanwhile; a wake that failed sends nothing and says so; looking never wakes it.

use gpui::{Bounds, Entity, Modifiers, MouseButton, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::stand_in::cloud::{Cloud, Licence, Sandbox};
use kuvo::stand_in::moves::Scenario;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;
use std::time::Duration;

const NOW: f64 = 1_794_650_000_000.0;
const DEVBOX: &str = "key_devbox";
const DIDNT_WAKE: &str = "Couldn’t wake devbox.";

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(2000.)));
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

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    bounds(cx, selector).is_some()
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

fn right_click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen")).center();
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
}

/// devbox and what's on it, listed here, asleep: its wakes wait for the test.
fn sleeping() -> (StandIn, StandIn) {
    let here = StandIn::at(Replies::Never, NOW);
    here.share_setup_lists();
    here.peer_asleep(DEVBOX);
    here.hold_wakes();
    let owner = here.peer_box(DEVBOX).unwrap();
    (here, owner)
}

fn wakes(cx: &mut VisualTestContext, here: &StandIn) {
    here.finish_wake(DEVBOX);
    cx.run_until_parked();
}

fn doesnt_wake(cx: &mut VisualTestContext, here: &StandIn) {
    here.fail_wake(DEVBOX, DIDNT_WAKE);
    cx.run_until_parked();
}

fn ask_to_remove(cx: &mut VisualTestContext) {
    let row = bounds(cx, "project-Billing").expect("Billing, on devbox");
    cx.simulate_mouse_move(row.center(), None, Modifiers::default());
    cx.run_until_parked();
    click(cx, "project-Billing-more");
    click(cx, "menu-item-Remove Project…");
}

fn removal_words(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> (String, String, String) {
    workspace.read_with(cx, |workspace, _| workspace.remove_project_words()).expect("its confirm")
}

// MARK: Removing a project

#[gpui::test]
fn a_project_on_a_sleeping_computer_is_removed_once_its_awake(cx: &mut TestAppContext) {
    let (here, _) = sleeping();
    let (workspace, cx) = open(cx, here.clone());
    ask_to_remove(cx);
    assert_eq!(removal_words(&workspace, cx).2, "Waking devbox…");
    assert!(here.seen_at("GET", "kuvo/projects/remove").is_empty(), "nothing is asked of one that sleeps");
    click(cx, "remove-project-go");
    assert_eq!(here.wakes_asked(DEVBOX), 1, "pressed again, it's the same wake");

    wakes(cx, &here);
    let words = removal_words(&workspace, cx);
    assert_eq!((words.0.as_str(), words.2.as_str()), ("Remove Billing on devbox?", "Remove"));
    click(cx, "remove-project-go");
    assert_eq!(here.seen_at("DELETE", "kuvo/projects").len(), 1);
    assert!(!shown(cx, "remove-project-confirm") && !shown(cx, "project-Billing"));
    assert_eq!(here.wakes_asked(DEVBOX), 1);
}

#[gpui::test]
fn a_removal_goes_on_without_its_confirm_and_is_never_asked_twice(cx: &mut TestAppContext) {
    let (here, _) = sleeping();
    let (workspace, cx) = open(cx, here.clone());
    ask_to_remove(cx);
    wakes(cx, &here);
    // (It sleeps again before Remove is pressed.)
    here.peer_asleep(DEVBOX);
    click(cx, "remove-project-go");
    assert_eq!(removal_words(&workspace, cx).2, "Waking devbox…");
    workspace.update(cx, |workspace, cx| workspace.close_remove_project(cx));
    cx.run_until_parked();
    assert!(!shown(cx, "remove-project-confirm"));

    // Opened again meanwhile, it shows the same removal, and pressing it asks nothing more.
    ask_to_remove(cx);
    assert_eq!(removal_words(&workspace, cx).2, "Waking devbox…");
    click(cx, "remove-project-go");
    workspace.update(cx, |workspace, cx| workspace.close_remove_project(cx));
    wakes(cx, &here);
    assert_eq!(here.seen_at("DELETE", "kuvo/projects").len(), 1);
    assert_eq!(here.wakes_asked(DEVBOX), 2);
    assert!(!shown(cx, "project-Billing") && !shown(cx, "session-action-error"));
}

#[gpui::test]
fn a_removal_whose_computer_didnt_wake_says_so_and_try_again_wakes_it_again(cx: &mut TestAppContext) {
    let (here, _) = sleeping();
    let (workspace, cx) = open(cx, here.clone());
    ask_to_remove(cx);
    doesnt_wake(cx, &here);
    let words = removal_words(&workspace, cx);
    assert_eq!((words.1.as_str(), words.2.as_str()), (DIDNT_WAKE, "Try Again"));
    cx.executor().advance_clock(Duration::from_secs(600));
    cx.run_until_parked();
    assert_eq!(here.wakes_asked(DEVBOX), 1, "never again by itself");
    assert!(here.seen_at("DELETE", "kuvo/projects").is_empty());

    click(cx, "remove-project-go");
    assert_eq!(here.wakes_asked(DEVBOX), 2);
    wakes(cx, &here);
    assert_eq!(removal_words(&workspace, cx).2, "Remove");
}

// MARK: Moving a bot

/// Docs, on devbox, which is a rented computer that sleeps.
fn bot_asleep() -> (StandIn, StandIn) {
    let here = StandIn::at(Replies::Never, NOW);
    let owner = here.peer_box(DEVBOX).unwrap();
    here.move_bot("bot_mira", "devbox");
    owner.add_bot("bot_mira", "Mira", json!({"color":"sky","shape":"round","face":"calm"}));
    owner.set_move_scenario(Scenario::Ready);
    let mut sandbox = Sandbox::new("devbox", "pro", "monthly", "ready", "2027-01-02T00:00:00.000Z");
    sandbox.key = Some(DEVBOX.into());
    sandbox.row = json!({"reach":"away", "title":"Available"});
    sandbox.said = json!({"standby":{"words":"Standby · wakes automatically"}, "botStatus":{"asleep":true, "words":"Asleep on devbox"}});
    here.cloud(Cloud::signed_in(vec![sandbox], Licence::Included));
    here.bot_computer_away("bot_mira", Some(NOW - 60_000.));
    here.hold_wakes();
    (here, owner)
}

fn pick_studio(cx: &mut VisualTestContext) {
    right_click(cx, "elsewhere-bot_mira");
    click(cx, "menu-item-Move to…");
    click(cx, "menu-item-Studio");
}

#[gpui::test]
fn a_bot_on_a_sleeping_computer_moves_once_its_awake(cx: &mut TestAppContext) {
    let (here, owner) = bot_asleep();
    let (workspace, cx) = open(cx, here.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Bots, window, cx));
    cx.run_until_parked();
    right_click(cx, "elsewhere-bot_mira");
    click(cx, "menu-item-Move to…");
    assert!(shown(cx, "menu-item-Studio"), "where it can go is said from what's kept here");
    assert_eq!(here.wakes_asked(DEVBOX), 0, "a menu wakes nothing");
    assert!(owner.seen_at("GET", "kuvo/moves/places").is_empty());

    click(cx, "menu-item-Studio");
    assert_eq!(here.wakes_asked(DEVBOX), 1);
    assert!(!shown(cx, "move-confirm") && !shown(cx, "move-failed"));
    wakes(cx, &here);
    assert_eq!(owner.seen_at("GET", "kuvo/moves/places").len(), 1, "its own computer says what it comes to");
    assert!(shown(cx, "move-confirm"));
    assert!(owner.seen_at("POST", "kuvo/moves").is_empty(), "asked first, as any move is");
    click(cx, "move-go");
    assert_eq!(owner.seen_at("POST", "kuvo/moves").len(), 1);
    assert_eq!(here.wakes_asked(DEVBOX), 1);
}

#[gpui::test]
fn a_move_whose_computer_didnt_wake_says_so_and_try_again_wakes_it_again(cx: &mut TestAppContext) {
    let (here, owner) = bot_asleep();
    let (workspace, cx) = open(cx, here.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Bots, window, cx));
    cx.run_until_parked();
    pick_studio(cx);
    doesnt_wake(cx, &here);
    click(cx, "notifications");
    assert!(shown(cx, "move-failed"));
    assert_eq!((here.wakes_asked(DEVBOX), owner.seen_at("POST", "kuvo/moves").len()), (1, 0));

    click(cx, "move-again");
    assert_eq!(here.wakes_asked(DEVBOX), 2);
    wakes(cx, &here);
    assert!(shown(cx, "move-confirm"));
}

// MARK: A session's menu

#[gpui::test]
fn a_sleeping_computers_session_is_archived_from_its_menu_on_one_wake(cx: &mut TestAppContext) {
    let (here, owner) = sleeping();
    let (workspace, cx) = open(cx, here.clone());
    let row = "session-project-ses_invoices";
    right_click(cx, row);
    assert!(shown(cx, "menu-item-Archive") && !shown(cx, "menu-item-Move to Project…"));
    assert_eq!(here.wakes_asked(DEVBOX), 0);
    assert!(owner.seen_at("GET", "kuvo/sessions/ses_invoices/actions").is_empty());
    click(cx, "menu-item-Archive");
    assert_eq!(here.wakes_asked(DEVBOX), 1);
    assert!(owner.seen_at("POST", "kuvo/sessions/ses_invoices/archive").is_empty());
    wakes(cx, &here);
    assert_eq!(owner.seen_at("POST", "kuvo/sessions/ses_invoices/archive").len(), 1);
    assert!(workspace.read_with(cx, |w, _| w.listing().facts("ses_invoices").unwrap().is_archived()));
}

/// A session that moved there may have the only copy of its files on that computer: only that one
/// says what deleting comes to, and nothing is deleted before it has.
#[gpui::test]
fn deleting_a_sleeping_computers_session_asks_in_that_computers_words(cx: &mut TestAppContext) {
    let (here, owner) = sleeping();
    let (_workspace, cx) = open(cx, here.clone());
    let deleted = |owner: &StandIn| owner.seen_at("DELETE", "kuvo/sessions/ses_invoices").len();
    right_click(cx, "session-project-ses_invoices");
    click(cx, "menu-item-Delete…");
    assert!(shown(cx, "confirm-delete-popover") && !shown(cx, "delete-confirm-message"));
    click(cx, "delete-go");
    assert_eq!((here.wakes_asked(DEVBOX), deleted(&owner)), (1, 0), "there's nothing to confirm yet");

    doesnt_wake(cx, &here);
    assert!(shown(cx, "delete-error"));
    click(cx, "delete-go");
    assert_eq!((here.wakes_asked(DEVBOX), deleted(&owner)), (2, 0), "Try Again asks again");
    wakes(cx, &here);
    assert_eq!(owner.seen_at("GET", "kuvo/sessions/ses_invoices/actions").len(), 1);
    assert!(shown(cx, "delete-confirm-message") && !shown(cx, "delete-error"));
    assert_eq!(deleted(&owner), 0);
    click(cx, "delete-go");
    assert_eq!(deleted(&owner), 1);
}

#[gpui::test]
fn a_delete_closed_while_its_computer_wakes_deletes_nothing(cx: &mut TestAppContext) {
    let (here, owner) = sleeping();
    let (_workspace, cx) = open(cx, here.clone());
    right_click(cx, "session-project-ses_invoices");
    click(cx, "menu-item-Delete…");
    click(cx, "delete-cancel");
    wakes(cx, &here);
    assert!(!shown(cx, "confirm-delete-popover"));
    assert!(owner.seen_at("DELETE", "kuvo/sessions/ses_invoices").is_empty());
}

// MARK: Looking

#[gpui::test]
fn opening_the_app_its_pages_and_its_menus_wakes_nothing(cx: &mut TestAppContext) {
    let (here, owner) = sleeping();
    let before = owner.seen().len();
    let (workspace, cx) = open(cx, here.clone());
    for area in [Area::Bots, Area::Queue, Area::Settings, Area::Sessions] {
        workspace.update_in(cx, |workspace, window, cx| workspace.show_area(area, window, cx));
        cx.run_until_parked();
    }
    right_click(cx, "session-project-ses_invoices");
    cx.simulate_keystrokes("escape");
    // Reconnecting, and an hour of the app being open.
    here.replace_server();
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    cx.executor().advance_clock(Duration::from_secs(3_600));
    cx.run_until_parked();
    assert_eq!(here.wakes_asked(DEVBOX), 0);
    assert_eq!(owner.seen().len(), before, "and nothing is sent to it");
}

fn mark_all_as_read(cx: &mut VisualTestContext) {
    let row = bounds(cx, "header-Chats").expect("Chats");
    cx.simulate_mouse_move(row.center(), None, Modifiers::default());
    cx.run_until_parked();
    click(cx, "chats-more");
    click(cx, "menu-item-Mark All as Read");
}

/// Mark All as Read wakes one that sleeps only for something unread there.
#[gpui::test]
fn marking_all_as_read_leaves_a_computer_with_nothing_unread_asleep(cx: &mut TestAppContext) {
    let (here, owner) = sleeping();
    here.unread("ses_signup", NOW);
    let (_workspace, cx) = open(cx, here.clone());
    mark_all_as_read(cx);
    assert_eq!(here.seen_at("POST", "kuvo/sessions/read").len(), 1);
    assert_eq!((here.wakes_asked(DEVBOX), owner.seen_at("POST", "kuvo/sessions/read").len()), (0, 0));
    assert!(!shown(cx, "session-action-error"));
}

#[gpui::test]
fn marking_all_as_read_wakes_a_computer_with_something_unread_once(cx: &mut TestAppContext) {
    let (here, owner) = sleeping();
    owner.unread("ses_invoices", NOW);
    let (_workspace, cx) = open(cx, here.clone());
    mark_all_as_read(cx);
    assert_eq!((here.wakes_asked(DEVBOX), owner.seen_at("POST", "kuvo/sessions/read").len()), (1, 0));
    wakes(cx, &here);
    assert_eq!((here.wakes_asked(DEVBOX), owner.seen_at("POST", "kuvo/sessions/read").len()), (1, 1));
    assert!(!owner.is_unread("ses_invoices"));
}
