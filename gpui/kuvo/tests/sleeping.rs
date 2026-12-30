//! A rented computer that sleeps: what's asked of it works, on one wake however much is asked
//! meanwhile; a wake that failed sends nothing and says so; looking never wakes it.

use gpui::{Bounds, Entity, Modifiers, MouseButton, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::stand_in::cloud::{Cloud, Licence, Sandbox};
use kuvo::stand_in::insights::Sample;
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

fn removals(here: &StandIn) -> usize {
    here.seen_at("DELETE", "kuvo/projects").len()
}

// MARK: Removing a project

#[gpui::test]
fn asking_to_remove_a_project_wakes_nothing_and_confirming_it_wakes_once(cx: &mut TestAppContext) {
    let (here, _) = sleeping();
    let (workspace, cx) = open(cx, here.clone());
    ask_to_remove(cx);
    let words = removal_words(&workspace, cx);
    assert_eq!((words.0.as_str(), words.2.as_str()), ("Remove Billing on devbox?", "Remove"));
    click(cx, "remove-project-cancel");
    assert!(!shown(cx, "remove-project-confirm"));
    assert_eq!((here.wakes_asked(DEVBOX), removals(&here)), (0, 0), "looked at and cancelled, it cost nothing");

    ask_to_remove(cx);
    click(cx, "remove-project-go");
    assert_eq!(removal_words(&workspace, cx).2, "Waking devbox…");
    click(cx, "remove-project-go");
    assert_eq!((here.wakes_asked(DEVBOX), removals(&here)), (1, 0), "pressed again, it's the same wake");
    wakes(cx, &here);
    assert_eq!((here.wakes_asked(DEVBOX), removals(&here)), (1, 1), "it finishes by itself");
    assert!(!shown(cx, "remove-project-confirm") && !shown(cx, "project-Billing"));
}

/// Its folder may have become one it can't delete: only that computer knows, and it's asked again.
#[gpui::test]
fn a_folder_is_only_deleted_as_its_own_computer_says_it(cx: &mut TestAppContext) {
    let (here, owner) = sleeping();
    owner.keep_project_folders("Its folder stays: a session is still working there.");
    let (workspace, cx) = open(cx, here.clone());
    ask_to_remove(cx);
    workspace.update(cx, |workspace, cx| workspace.pick_delete_folder(true, cx));
    click(cx, "remove-project-go");
    wakes(cx, &here);
    assert_eq!(removals(&here), 0, "nothing goes that wasn't confirmed");
    let words = removal_words(&workspace, cx);
    assert!(words.1.contains("a session is still working there"), "{words:?}");
    assert_eq!(words.2, "Remove");
    click(cx, "remove-project-go");
    assert_eq!((here.wakes_asked(DEVBOX), removals(&here)), (1, 1));
}

#[gpui::test]
fn a_folder_it_says_the_same_of_goes_without_asking_again(cx: &mut TestAppContext) {
    let (here, _) = sleeping();
    let (workspace, cx) = open(cx, here.clone());
    ask_to_remove(cx);
    workspace.update(cx, |workspace, cx| workspace.pick_delete_folder(true, cx));
    click(cx, "remove-project-go");
    wakes(cx, &here);
    let sent = here.seen_at("DELETE", "kuvo/projects");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].body.as_ref().unwrap()["deleteFolder"], "/home/sam/billing");
}

#[gpui::test]
fn a_removal_goes_on_without_its_confirm_and_is_never_asked_twice(cx: &mut TestAppContext) {
    let (here, _) = sleeping();
    let (workspace, cx) = open(cx, here.clone());
    ask_to_remove(cx);
    click(cx, "remove-project-go");
    workspace.update(cx, |workspace, cx| workspace.close_remove_project(cx));
    cx.run_until_parked();
    assert!(!shown(cx, "remove-project-confirm"));

    // Opened again meanwhile, it shows the same removal, and pressing it asks nothing more.
    ask_to_remove(cx);
    assert_eq!(removal_words(&workspace, cx).2, "Waking devbox…");
    click(cx, "remove-project-go");
    workspace.update(cx, |workspace, cx| workspace.close_remove_project(cx));
    wakes(cx, &here);
    assert_eq!((here.wakes_asked(DEVBOX), removals(&here)), (1, 1));
    assert!(!shown(cx, "project-Billing") && !shown(cx, "session-action-error"));
}

#[gpui::test]
fn a_removal_cancelled_while_its_computer_wakes_removes_nothing(cx: &mut TestAppContext) {
    let (here, _) = sleeping();
    let (_workspace, cx) = open(cx, here.clone());
    ask_to_remove(cx);
    click(cx, "remove-project-go");
    click(cx, "remove-project-cancel");
    wakes(cx, &here);
    assert_eq!(removals(&here), 0);
    assert!(shown(cx, "project-Billing") && !shown(cx, "remove-project-confirm"));
}

#[gpui::test]
fn a_removal_whose_computer_didnt_wake_says_so_and_try_again_wakes_it_again(cx: &mut TestAppContext) {
    let (here, _) = sleeping();
    let (workspace, cx) = open(cx, here.clone());
    ask_to_remove(cx);
    click(cx, "remove-project-go");
    doesnt_wake(cx, &here);
    let words = removal_words(&workspace, cx);
    assert_eq!((words.1.as_str(), words.2.as_str()), (DIDNT_WAKE, "Try Again"));
    cx.executor().advance_clock(Duration::from_secs(600));
    cx.run_until_parked();
    assert_eq!((here.wakes_asked(DEVBOX), removals(&here)), (1, 0), "never again by itself");

    click(cx, "remove-project-go");
    wakes(cx, &here);
    assert_eq!((here.wakes_asked(DEVBOX), removals(&here)), (2, 1));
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

fn moves(owner: &StandIn) -> usize {
    owner.seen_at("POST", "kuvo/moves").len()
}

fn open_bots(cx: &mut TestAppContext, here: StandIn) -> &mut VisualTestContext {
    let (workspace, cx) = open(cx, here);
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Bots, window, cx));
    cx.run_until_parked();
    cx
}

#[gpui::test]
fn a_bot_on_a_sleeping_computer_moves_once_its_confirmed(cx: &mut TestAppContext) {
    let (here, owner) = bot_asleep();
    let cx = open_bots(cx, here.clone());
    pick_studio(cx);
    assert!(shown(cx, "move-confirm"), "asked at once, from what's kept here");
    click(cx, "move-cancel");
    assert_eq!((here.wakes_asked(DEVBOX), moves(&owner)), (0, 0), "looked at and cancelled, it cost nothing");
    assert!(owner.seen_at("GET", "kuvo/moves/places").is_empty());

    pick_studio(cx);
    click(cx, "move-go");
    assert_eq!((here.wakes_asked(DEVBOX), moves(&owner)), (1, 0));
    assert!(!shown(cx, "move-confirm") && !shown(cx, "move-failed"));
    wakes(cx, &here);
    assert_eq!(owner.seen_at("GET", "kuvo/moves/places").len(), 1, "its own computer says what it comes to");
    assert!(!shown(cx, "move-confirm"), "the same: it isn't asked twice");
    assert_eq!((here.wakes_asked(DEVBOX), moves(&owner)), (1, 1));
}

#[gpui::test]
fn a_move_that_comes_to_something_else_is_asked_once_more(cx: &mut TestAppContext) {
    let (here, owner) = bot_asleep();
    let cx = open_bots(cx, here.clone());
    pick_studio(cx);
    owner.set_move_scenario(Scenario::SideChats);
    click(cx, "move-go");
    wakes(cx, &here);
    assert!(shown(cx, "move-confirm"));
    assert_eq!(moves(&owner), 0);
    click(cx, "move-go");
    assert_eq!((here.wakes_asked(DEVBOX), moves(&owner)), (1, 1));
}

/// Which of its sessions can go is only that computer's to say: once it's up, they're offered.
#[gpui::test]
fn a_sleeping_computers_bot_is_asked_about_its_sessions_once_its_up(cx: &mut TestAppContext) {
    let (here, owner) = bot_asleep();
    owner.set_move_sessions(json!({"count":3,"stayingCount":0,"revision":"r1","staying":[]}));
    let cx = open_bots(cx, here.clone());
    pick_studio(cx);
    assert!(shown(cx, "move-confirm") && !shown(cx, "move-sessions"));
    click(cx, "move-go");
    wakes(cx, &here);
    assert!(shown(cx, "move-sessions"));
    assert_eq!(moves(&owner), 0);
    click(cx, "move-sessions");
    click(cx, "move-go");
    assert_eq!((here.wakes_asked(DEVBOX), moves(&owner)), (1, 1));
    assert_eq!(owner.seen_at("POST", "kuvo/moves")[0].body.as_ref().unwrap()["takeSessions"], "r1");
}

/// Ticked from what's kept here and confirmed, then woken to find `now` there.
fn moves_with_sessions<'a>(cx: &'a mut TestAppContext, kept: serde_json::Value, now: serde_json::Value) -> (StandIn, StandIn, &'a mut VisualTestContext) {
    let (here, owner) = bot_asleep();
    owner.set_move_sessions(now);
    owner.keep_move_sessions(kept);
    let cx = open_bots(cx, here.clone());
    pick_studio(cx);
    assert!(shown(cx, "move-sessions"), "offered at once, from what's kept here");
    click(cx, "move-sessions");
    click(cx, "move-go");
    wakes(cx, &here);
    (here, owner, cx)
}

#[gpui::test]
fn a_sleeping_computers_bot_takes_the_sessions_ticked_without_asking_twice(cx: &mut TestAppContext) {
    let same = json!({"count":2,"stayingCount":0,"revision":"r1","staying":[]});
    let (here, owner, cx) = moves_with_sessions(cx, same.clone(), same);
    assert!(!shown(cx, "move-confirm"));
    assert_eq!((here.wakes_asked(DEVBOX), moves(&owner)), (1, 1));
    assert_eq!(owner.seen_at("POST", "kuvo/moves")[0].body.as_ref().unwrap()["takeSessions"], "r1");
}

/// As many as before, but one is another: that isn't what was agreed to.
#[gpui::test]
fn another_session_in_the_place_of_one_ticked_is_asked_about_again(cx: &mut TestAppContext) {
    let (here, owner, cx) = moves_with_sessions(cx,
        json!({"count":2,"stayingCount":0,"revision":"r1","staying":[]}),
        json!({"count":2,"stayingCount":0,"revision":"r2","staying":[]}));
    assert!(shown(cx, "move-confirm") && shown(cx, "move-sessions-changed"));
    assert_eq!(moves(&owner), 0);
    click(cx, "move-go");
    assert_eq!((here.wakes_asked(DEVBOX), moves(&owner)), (1, 1));
    assert_eq!(owner.seen_at("POST", "kuvo/moves")[0].body.as_ref().unwrap()["takeSessions"], "r2");
}

/// Settings files named only once it's up are a new choice, not other sessions.
#[gpui::test]
fn settings_files_a_sleeping_computer_names_once_up_are_asked_about(cx: &mut TestAppContext) {
    let (_, owner, cx) = moves_with_sessions(cx,
        json!({"count":2,"stayingCount":0,"revision":"r1","staying":[]}),
        json!({"count":2,"stayingCount":0,"revision":"r2","staying":[],"settings":[{"id":"ses_site","title":"Website","files":[".env"]}]}));
    assert!(shown(cx, "move-settings") && !shown(cx, "move-sessions-changed"));
    assert_eq!(moves(&owner), 0);
}

/// Left unticked, what became of them changes nothing about the move.
#[gpui::test]
fn sessions_left_unticked_dont_ask_twice(cx: &mut TestAppContext) {
    let (here, owner) = bot_asleep();
    owner.set_move_sessions(json!({"count":2,"stayingCount":0,"revision":"r2","staying":[]}));
    owner.keep_move_sessions(json!({"count":3,"stayingCount":0,"revision":"r1","staying":[]}));
    let cx = open_bots(cx, here.clone());
    pick_studio(cx);
    click(cx, "move-go");
    wakes(cx, &here);
    assert!(!shown(cx, "move-confirm"));
    assert_eq!((here.wakes_asked(DEVBOX), moves(&owner)), (1, 1));
    assert!(owner.seen_at("POST", "kuvo/moves")[0].body.as_ref().unwrap()["takeSessions"].is_null());
}

#[gpui::test]
fn a_move_whose_computer_didnt_wake_says_so_and_try_again_wakes_it_again(cx: &mut TestAppContext) {
    let (here, owner) = bot_asleep();
    let cx = open_bots(cx, here.clone());
    pick_studio(cx);
    click(cx, "move-go");
    doesnt_wake(cx, &here);
    click(cx, "notifications");
    assert!(shown(cx, "move-failed"));
    assert_eq!((here.wakes_asked(DEVBOX), moves(&owner)), (1, 0));

    click(cx, "move-again");
    assert_eq!(here.wakes_asked(DEVBOX), 2);
    wakes(cx, &here);
    assert_eq!((here.wakes_asked(DEVBOX), moves(&owner)), (2, 1));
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

fn deletions(owner: &StandIn) -> usize {
    owner.seen_at("DELETE", "kuvo/sessions/ses_invoices").len()
}

fn ask_to_delete(cx: &mut VisualTestContext) {
    right_click(cx, "session-project-ses_invoices");
    click(cx, "menu-item-Delete…");
}

#[gpui::test]
fn deleting_a_sleeping_computers_session_asks_at_once_and_wakes_once_its_confirmed(cx: &mut TestAppContext) {
    let (here, owner) = sleeping();
    let (_workspace, cx) = open(cx, here.clone());
    ask_to_delete(cx);
    assert!(shown(cx, "delete-confirm-message"));
    click(cx, "delete-cancel");
    assert_eq!((here.wakes_asked(DEVBOX), deletions(&owner)), (0, 0), "looked at and cancelled, it cost nothing");

    ask_to_delete(cx);
    click(cx, "delete-go");
    assert_eq!((here.wakes_asked(DEVBOX), deletions(&owner)), (1, 0));
    doesnt_wake(cx, &here);
    assert!(shown(cx, "delete-error"));
    click(cx, "delete-go");
    assert_eq!((here.wakes_asked(DEVBOX), deletions(&owner)), (2, 0), "Try Again wakes it again");
    wakes(cx, &here);
    assert_eq!((here.wakes_asked(DEVBOX), deletions(&owner)), (2, 1), "it finishes by itself");
    assert!(!shown(cx, "confirm-delete-popover") && !shown(cx, "session-project-ses_invoices"));
}

#[gpui::test]
fn new_activity_during_wake_asks_again_before_deleting(cx: &mut TestAppContext) {
    let (here, owner) = sleeping();
    let (_workspace, cx) = open(cx, here.clone());
    ask_to_delete(cx);
    click(cx, "delete-go");
    owner.set_facts("ses_invoices", |row| row["updated"] = json!(1234));
    wakes(cx, &here);
    assert_eq!(deletions(&owner), 0);
    assert!(shown(cx, "confirm-delete-popover"));
    assert!(shown(cx, "delete-change-This session changed since you opened Delete."));
    click(cx, "delete-go");
    assert_eq!(owner.seen_at("DELETE", "kuvo/sessions/ses_invoices")[0].body.as_ref().unwrap()["seen"]["used"], 1234);
}

#[gpui::test]
fn delete_on_wake_knows_a_message_waits_but_not_when_it_arrived(cx: &mut TestAppContext) {
    let (here, owner) = sleeping();
    owner.set_queue("ses_invoices", vec![json!({
        "id":"msg_earlier", "words":"Earlier", "files":[], "on":"box", "delivery":"queue", "held":true
    })]);
    let (_workspace, cx) = open(cx, here.clone());
    ask_to_delete(cx);
    click(cx, "delete-go");
    wakes(cx, &here);
    assert_eq!(deletions(&owner), 0);
    assert!(!shown(cx, "delete-change-A message was added."));
    assert!(shown(cx, "delete-change-A message is waiting."));
}

/// A session that moved there may have the only copy of its files on that computer: nothing is
/// deleted before what only that computer knows was asked.
#[gpui::test]
fn deleting_what_only_its_computer_knows_of_is_asked_once_more(cx: &mut TestAppContext) {
    let (here, owner) = sleeping();
    owner.keep_worktree_changes("ses_invoices");
    let (_workspace, cx) = open(cx, here.clone());
    ask_to_delete(cx);
    click(cx, "delete-go");
    wakes(cx, &here);
    assert!(shown(cx, "confirm-delete-popover") && !shown(cx, "delete-error"));
    assert_eq!(deletions(&owner), 0);
    click(cx, "delete-go");
    assert_eq!((here.wakes_asked(DEVBOX), deletions(&owner)), (1, 1));
}

#[gpui::test]
fn a_delete_cancelled_while_its_computer_wakes_deletes_nothing(cx: &mut TestAppContext) {
    let (here, owner) = sleeping();
    let (_workspace, cx) = open(cx, here.clone());
    ask_to_delete(cx);
    click(cx, "delete-go");
    click(cx, "delete-cancel");
    wakes(cx, &here);
    assert_eq!(deletions(&owner), 0);
    assert!(!shown(cx, "confirm-delete-popover") && shown(cx, "session-project-ses_invoices"));
}

#[gpui::test]
fn a_delete_put_away_while_its_computer_wakes_goes_on_and_isnt_asked_twice(cx: &mut TestAppContext) {
    let (here, owner) = sleeping();
    let (_workspace, cx) = open(cx, here.clone());
    ask_to_delete(cx);
    click(cx, "delete-go");
    cx.simulate_click(gpui::point(px(1000.), px(1900.)), Modifiers::default());
    cx.run_until_parked();
    assert!(!shown(cx, "confirm-delete-popover"));
    ask_to_delete(cx);
    assert!(!shown(cx, "confirm-delete-popover"), "its row says so");
    wakes(cx, &here);
    assert_eq!((here.wakes_asked(DEVBOX), deletions(&owner)), (1, 1));
}

/// Invoices, a chat of its own on devbox.
fn chat_asleep() -> (StandIn, StandIn) {
    let (here, owner) = sleeping();
    owner.set_facts("ses_invoices", |facts| {
        facts["kind"] = json!("chat");
        facts.as_object_mut().unwrap().remove("project");
    });
    (here, owner)
}

fn pick_billing(cx: &mut VisualTestContext) {
    right_click(cx, "session-chat-ses_invoices");
    click(cx, "menu-item-Move to Project…");
    click(cx, "menu-item-Billing");
}

#[gpui::test]
fn a_sleeping_computers_chat_moves_into_a_project_there_once_its_picked(cx: &mut TestAppContext) {
    let (here, owner) = chat_asleep();
    let (workspace, cx) = open(cx, here.clone());
    right_click(cx, "session-chat-ses_invoices");
    click(cx, "menu-item-Move to Project…");
    assert!(shown(cx, "menu-item-Billing"), "its projects are kept here");
    assert_eq!(here.wakes_asked(DEVBOX), 0, "a menu wakes nothing");
    click(cx, "menu-item-Billing");
    assert_eq!(here.wakes_asked(DEVBOX), 1);
    wakes(cx, &here);
    assert_eq!((here.wakes_asked(DEVBOX), owner.seen_at("POST", "kuvo/sessions/ses_invoices/move").len()), (1, 1));
    assert_eq!(workspace.read_with(cx, |w, _| w.listing().facts("ses_invoices").unwrap().project.clone()).as_deref(), Some("key_devbox:/home/sam/billing"));
}

#[gpui::test]
fn a_picked_project_that_is_gone_is_said_once_its_computer_is_up(cx: &mut TestAppContext) {
    let (here, owner) = chat_asleep();
    let (workspace, cx) = open(cx, here.clone());
    pick_billing(cx);
    owner.drop_project("/home/sam/billing");
    wakes(cx, &here);
    assert!(shown(cx, "session-action-error"));
    assert!(workspace.read_with(cx, |w, _| w.listing().facts("ses_invoices").unwrap().project.is_none()));
}

// MARK: Looking

#[gpui::test]
fn opening_the_app_its_pages_and_its_menus_wakes_nothing(cx: &mut TestAppContext) {
    let (here, owner) = sleeping();
    let before = owner.seen().len();
    let (workspace, cx) = open(cx, here.clone());
    for area in [Area::Bots, Area::Queue, Area::Insights, Area::Settings, Area::Sessions] {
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

fn mark_everything_as_read(cx: &mut VisualTestContext) {
    let row = bounds(cx, "header-Chats").expect("Chats");
    cx.simulate_mouse_move(row.center(), None, Modifiers::default());
    cx.run_until_parked();
    click(cx, "chats-more");
    click(cx, "menu-item-Mark Everything as Read");
}

fn unread_here(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    workspace.read_with(cx, |workspace, _| workspace.listing().facts("ses_invoices").unwrap().unread.is_some())
}

/// What's read of one that sleeps counts here at once, and it hears of it the next time it's awake.
#[gpui::test]
fn marking_all_as_read_wakes_nothing_and_goes_along_later(cx: &mut TestAppContext) {
    let (here, owner) = sleeping();
    owner.unread("ses_invoices", NOW);
    let (workspace, cx) = open(cx, here.clone());
    assert!(unread_here(&workspace, cx));
    mark_everything_as_read(cx);
    assert!(!unread_here(&workspace, cx) && !shown(cx, "session-action-error"));
    assert_eq!((here.wakes_asked(DEVBOX), owner.seen_at("POST", "kuvo/sessions/read").len()), (0, 0));
    assert!(owner.is_unread("ses_invoices"));
    // (Something else wakes it.)
    here.finish_wake(DEVBOX);
    assert!(!owner.is_unread("ses_invoices"));
}

#[gpui::test]
fn reading_a_sleeping_computers_conversation_wakes_nothing_and_goes_along_later(cx: &mut TestAppContext) {
    let (here, owner) = sleeping();
    owner.unread("ses_invoices", NOW);
    let (workspace, cx) = open(cx, here.clone());
    click(cx, "session-project-ses_invoices");
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(!unread_here(&workspace, cx));
    assert_eq!(here.wakes_asked(DEVBOX), 0);
    here.finish_wake(DEVBOX);
    assert!(!owner.is_unread("ses_invoices"));
}

/// This computer's box can't keep it yet: it stays unread, and the other is neither woken nor asked.
#[gpui::test]
fn a_box_that_cant_keep_whats_read_leaves_a_sleeping_computer_alone(cx: &mut TestAppContext) {
    let (here, owner) = sleeping();
    here.set_lacks(&[kuvo_box::session_actions::READ_MARKS]);
    owner.unread("ses_invoices", NOW);
    let (workspace, cx) = open(cx, here.clone());
    mark_everything_as_read(cx);
    assert!(unread_here(&workspace, cx) && !shown(cx, "session-action-error"));
    assert_eq!(here.seen_at("POST", "kuvo/sessions/read").len(), 1, "only this computer's own");
    assert_eq!((here.wakes_asked(DEVBOX), owner.seen_at("POST", "kuvo/sessions/read").len()), (0, 0));
}

// MARK: Insights

/// How old its figures are comes from its box here, and asking them to be counted again leaves it
/// asleep.
#[gpui::test]
fn insights_shows_a_sleeping_computers_usage_without_waking_it(cx: &mut TestAppContext) {
    let (here, owner) = sleeping();
    here.set_insights(Sample::ComputerAsleep { heard: true });
    let (workspace, cx) = open(cx, here.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Insights, window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "insights-total-cost") && shown(cx, "insights-computers-0"));
    // It handed over all it used before it slept: there's nothing to say about it.
    here.set_insights(Sample::Full);
    click(cx, "insights-refresh");
    cx.executor().advance_clock(Duration::from_secs(21));
    cx.run_until_parked();
    assert!(shown(cx, "insights-total-cost") && !shown(cx, "insights-computers"));
    assert_eq!(here.wakes_asked(DEVBOX), 0);
    assert!(owner.seen_at("GET", "kuvo/agents/api/kuvo/insights/summary").is_empty());
}

// MARK: The side panel

use kuvo::panel::{Arrival, Kind};
use kuvo::terminal::TerminalState;
use kuvo_box::follow::ConversationUpdate;
use kuvo_box::messages::{Away, AwayComputer, RentalWake};

/// What a tab says of itself when it couldn't be read or started.
const ERRORS: [&str; 8] = ["terminal-failed", "terminal-unavailable", "file-failed", "changes-failed", "branches-failed", "process-failed", "subagents-failed", "browser-failed"];

fn errors(cx: &mut VisualTestContext) -> Vec<&'static str> {
    ERRORS.into_iter().filter(|error| cx.debug_bounds(error).is_some()).collect()
}

/// Every kind of tab that works on the conversation's computer.
fn open_tab(workspace: &Entity<Workspace>, tab: &str, cx: &mut VisualTestContext) {
    workspace.update(cx, |workspace, cx| match tab {
        "file" => workspace.show_panel(Kind::File("/home/sam/billing/README.md".into()), cx),
        "files" => workspace.show_panel(Kind::Files, cx),
        "changes" => workspace.show_panel(Kind::Changes, cx),
        "branches" => workspace.show_panel(Kind::Branches, cx),
        "terminal" => workspace.show_panel(Kind::Terminal(0), cx),
        "browser" => workspace.show_panel(Kind::Browser(0), cx),
        "subagents" => workspace.arrive(Arrival::Subagents(None), cx),
        "output" => {
            let command = serde_json::from_value(json!({"id":"sh_1", "command":"cargo test", "started": NOW})).unwrap();
            workspace.arrive(Arrival::Process { session: "ses_invoices".into(), command }, cx);
        }
        other => panic!("no such tab: {other}"),
    });
    cx.run_until_parked();
}

const TABS: [&str; 8] = ["terminal", "file", "files", "changes", "branches", "browser", "subagents", "output"];

/// devbox has the file and the folder the tabs show.
fn has_billing(owner: &StandIn) {
    owner.put_folder("/home/sam/billing", vec!["src"], vec!["README.md"]);
    owner.put_file("/home/sam/billing/README.md", b"# Billing".to_vec());
}

/// Invoices was read here before devbox slept: its last copy is kept.
fn keeps_invoices(here: &StandIn) {
    here.finish_wake(DEVBOX);
    kuvo::conversation::read_now(&BoxClient::new(here.clone()), "ses_invoices").expect("the conversation");
    here.peer_asleep(DEVBOX);
}

/// Invoices open, on devbox, as its box says it.
fn open_invoices(cx: &mut TestAppContext, here: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (workspace, cx) = open(cx, here);
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_invoices", window, cx));
    cx.run_until_parked();
    (workspace, cx)
}

/// A tab opened while its sandbox wakes only waits, says so once, and opens by itself; it's an
/// error only once the sandbox couldn't be woken.
#[gpui::test]
fn a_tab_opened_while_its_computer_wakes_waits_and_opens_by_itself(cx: &mut TestAppContext) {
    let here = StandIn::at(Replies::Never, NOW);
    here.share_setup_lists();
    let owner = here.peer_box(DEVBOX).unwrap();
    has_billing(&owner);
    let live = kuvo::conversation::read_now(&BoxClient::new(owner.clone()), "ses_invoices").expect("the conversation");
    let (workspace, cx) = open_invoices(cx, here.clone());
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().cloned()).expect("the conversation");
    let says = |cx: &mut VisualTestContext, wake: Option<(&str, &str, Option<&str>)>| {
        let mut conversation = live.clone();
        if let Some((state, message, retry)) = wake {
            conversation.away = Some(Away { computer: AwayComputer { id: DEVBOX.into(), name: "devbox".into() }, last_seen: Some(NOW - 60_000.), updating: false, back_at: None, standby: true, missing: false });
            conversation.wake = Some(RentalWake { state: state.into(), message: message.into(), retry: retry.map(str::to_owned) });
        }
        view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation), cx));
        cx.run_until_parked();
    };
    for tab in TABS {
        owner.set_down(true);
        says(cx, Some(("starting", "Waking devbox…", None)));
        open_tab(&workspace, tab, cx);
        assert_eq!(errors(cx), [""; 0], "{tab}: only waited for");
        assert!(shown(cx, "panel-rental-wake") && !shown(cx, "panel-notices"), "{tab}: said once, in its place");

        says(cx, Some(("retry", "Couldn’t wake devbox", Some("Try Again"))));
        assert_eq!(errors(cx), [""; 0], "{tab}: said once");
        assert!(shown(cx, "panel-rental-wake-retry"), "{tab}: it couldn't be woken");

        says(cx, Some(("starting", "Waking devbox…", None)));
        assert!(!shown(cx, "panel-rental-wake-retry"), "{tab}");
        owner.set_down(false);
        says(cx, None);
        assert_eq!(errors(cx), [""; 0], "{tab}: open by itself");
        assert!(!shown(cx, "panel-rental-wake"), "{tab}: open by itself");
        // Asleep again: what's shown stays, with the wait over it.
        owner.set_down(true);
        says(cx, Some(("starting", "Waking devbox…", None)));
        if !matches!(tab, "browser") {
            assert!(shown(cx, "panel-notices"), "{tab}: over what it shows");
        }
        assert_eq!(errors(cx), [""; 0], "{tab}");
        owner.set_down(false);
        says(cx, None);
        workspace.update(cx, |workspace, cx| workspace.panel().update(cx, |panel, cx| {
            let id = panel.active().unwrap().id;
            panel.close(id, cx);
        }));
        cx.run_until_parked();
    }
}

/// Opened by the user on a computer that sleeps, a tab wakes it once and opens by itself.
#[gpui::test]
fn a_tab_opened_on_a_sleeping_computer_wakes_it_once_and_opens(cx: &mut TestAppContext) {
    for tab in TABS {
        let (here, owner) = sleeping();
        has_billing(&owner);
        keeps_invoices(&here);
        let mut cx = cx.clone();
        let (workspace, cx) = open_invoices(&mut cx, here.clone());
        assert_eq!(here.wakes_asked(DEVBOX), 0, "{tab}: opening its conversation from what's kept wakes nothing");
        open_tab(&workspace, tab, cx);
        assert_eq!(here.wakes_asked(DEVBOX), 1, "{tab}");
        assert_eq!(errors(cx), [""; 0], "{tab}");
        doesnt_wake(cx, &here);
        assert_eq!(here.wakes_asked(DEVBOX), 1, "{tab}: not again by itself");
        let again = ["panel-rental-wake-retry", "terminal-failed-retry", "file-failed-retry"].into_iter().find(|again| cx.debug_bounds(again).is_some()).unwrap_or_else(|| panic!("{tab}: no Try Again"));
        click(cx, again);
        assert_eq!(here.wakes_asked(DEVBOX), 2, "{tab}: Try Again wakes it again");
        wakes(cx, &here);
        assert_eq!(errors(cx), [""; 0], "{tab}");
        assert!(!shown(cx, "panel-rental-wake") && !shown(cx, "panel-asleep"), "{tab}: open");
        assert_eq!(here.wakes_asked(DEVBOX), 2, "{tab}");
    }
}

/// The app opened with your settings kept at `path`, on Invoices with its panel as it was.
fn open_kept<'a>(cx: &'a mut TestAppContext, path: &std::path::Path, here: StandIn) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    let path = path.to_owned();
    cx.update(|cx| kuvo::yours::init(Some(path), cx));
    let (workspace, cx) = open(cx, here);
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.restore("nearest".into(), window, cx);
        workspace.open_read_at_once("ses_invoices", window, cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

/// The app opened again with a tab showing beside a sleeping computer's conversation: nothing is
/// read or started there until it's asked for, and then on one wake.
#[gpui::test]
fn a_tab_from_last_time_wakes_nothing_until_its_opened(cx: &mut TestAppContext) {
    for tab in ["terminal", "file", "files", "changes", "branches", "browser"] {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("desktop").join(kuvo::yours::FILE);
        let mut cx = cx.clone();
        {
            let awake = StandIn::at(Replies::Never, NOW);
            awake.share_setup_lists();
            has_billing(&awake.peer_box(DEVBOX).unwrap());
            let (workspace, cx) = open_kept(&mut cx, &path, awake);
            open_tab(&workspace, tab, cx);
            cx.update(|window, _| window.remove_window());
        }
        let (here, owner) = sleeping();
        has_billing(&owner);
        keeps_invoices(&here);
        let (workspace, cx) = open_kept(&mut cx, &path, here.clone());
        assert!(shown(cx, "side-panel"), "{tab}: open, as it was");
        assert_eq!(here.wakes_asked(DEVBOX), 0, "{tab}");
        assert!(owner.seen_at("POST", "api/pty").is_empty());
        assert!(shown(cx, "panel-asleep") && errors(cx).is_empty(), "{tab}: said, with the way to wake it");
        click(cx, "panel-asleep-retry");
        assert_eq!(here.wakes_asked(DEVBOX), 1, "{tab}");
        assert!(shown(cx, "panel-rental-wake"), "{tab}");
        wakes(cx, &here);
        assert!(!shown(cx, "panel-rental-wake") && !shown(cx, "panel-asleep") && errors(cx).is_empty(), "{tab}: open");
        if tab == "terminal" {
            let terminal = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).terminal()).unwrap();
            assert_eq!(terminal.read_with(cx, |terminal, _| terminal.state()), TerminalState::Running);
        }
        assert_eq!(here.wakes_asked(DEVBOX), 1, "{tab}");
        cx.update(|window, _| window.remove_window());
    }
}

/// A rented computer has its cloud wherever a computer is picked or named by its icon.
#[gpui::test]
fn a_rented_computer_has_its_cloud_in_runs_on(cx: &mut TestAppContext) {
    let (here, _owner) = sleeping();
    let (workspace, cx) = open_invoices(cx, here);
    let composer = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).composer().clone());
    composer.read_with(cx, |composer, _| {
        assert_eq!(composer.computer_icon(Some(DEVBOX)), kuvo_ui::IconName::Cloud);
        assert_eq!(composer.computer_icon(Some("key_studio")), kuvo_ui::IconName::Computer);
        assert_eq!(composer.computer_icon(None), kuvo_ui::IconName::Computer);
    });
}
