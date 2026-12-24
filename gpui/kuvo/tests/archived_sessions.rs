//! Finding what was archived, by hand or by Kuvo: the search finds it below the rest, "Archived"
//! at the end of the sessions list opens it all, and it's opened, brought back and deleted from
//! both, with the pointer and with the keyboard. Against the stand-in box.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::sidebar::{self, Line};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const HOUR: f64 = 3_600_000.;
const DAY: f64 = 24. * HOUR;
const WEBSITE: &str = "/Users/sam/Projects/website";

/// Dark mode archived by hand, and one from last month that Kuvo archived itself.
fn archived() -> StandIn {
    let stand_in = StandIn::at(Replies::Never, NOW);
    archive(&stand_in, "ses_dark");
    seed(&stand_in, "ses_lost", "Checkout totals", NOW - 31. * DAY, json!({}));
    stand_in.add_message("ses_lost", json!({ "id": "msg_lost", "type": "user", "text": "The totals round the wrong way in Norway", "time": { "created": NOW - 31. * DAY } }));
    stand_in
}

fn archive(stand_in: &StandIn, session: &str) {
    stand_in.set_facts(session, |facts| facts["archived"] = json!(true));
}

/// An archived session in Website, unless `facts` says otherwise.
fn seed(stand_in: &StandIn, id: &str, title: &str, at: f64, facts: Value) {
    let mut said = json!({ "kind": "project", "project": WEBSITE, "archived": true });
    said.as_object_mut().unwrap().extend(facts.as_object().cloned().unwrap_or_default());
    said.as_object_mut().unwrap().retain(|_, value| !value.is_null());
    stand_in.add_sub_session("ses_signup", id, title, at, said);
}

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let window = cx.add_window(move |window, cx| Workspace::new(BoxClient::new(stand_in), false, window, cx));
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

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    bounds(cx, selector).is_some()
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let rect = bounds(cx, selector).unwrap_or_else(|| panic!("{selector:?} isn't drawn"));
    cx.simulate_click(rect.center(), Modifiers::default());
    cx.run_until_parked();
}

fn point_at(cx: &mut VisualTestContext, selector: &str) {
    let rect = bounds(cx, selector).unwrap_or_else(|| panic!("{selector:?} isn't drawn"));
    cx.simulate_mouse_move(rect.center(), None, Modifiers::default());
    cx.run_until_parked();
}

fn search(cx: &mut VisualTestContext, words: &str) {
    click(cx, "sidebar-search");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input(words);
    cx.run_until_parked();
}

fn read_again(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
}

fn walked(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, _| workspace.walked().map(str::to_owned))
}

fn opened(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned))
}

fn is_archived(workspace: &Entity<Workspace>, session: &str, cx: &mut VisualTestContext) -> bool {
    workspace.read_with(cx, |workspace, _| workspace.session_is_archived(session))
}

#[gpui::test]
fn the_search_finds_archived_sessions_by_name_below_the_rest_and_says_so(cx: &mut TestAppContext) {
    let stand_in = archived();
    stand_in.set_facts("ses_signup", |facts| (facts["title"], facts["updated"]) = (json!("Checkout sign-up"), json!(NOW - 60. * DAY)));
    let (workspace, cx) = open(cx, stand_in);
    search(cx, "checkout");
    let (listed, lost) = (bounds(cx, "session-found-ses_signup").expect("the listed one"), bounds(cx, "session-found-ses_lost").expect("the archived one"));
    assert!(listed.bottom() <= lost.top(), "archived ones come below, though newer");
    assert!(shown(cx, "session-said-ses_lost-Archived · 1mo"), "marked in one word");
    assert!(!shown(cx, "showing-archived"), "with nothing switched first");

    click(cx, "session-found-ses_lost");
    assert_eq!(opened(&workspace, cx).as_deref(), Some("ses_lost"), "it opens to read");
}

#[gpui::test]
fn the_search_finds_archived_sessions_by_words_said_in_them(cx: &mut TestAppContext) {
    let stand_in = archived();
    stand_in.add_message("ses_signup", json!({ "id": "msg_norway", "type": "user", "text": "And Norway?", "time": { "created": NOW - 60. * DAY } }));
    stand_in.set_facts("ses_signup", |facts| facts["updated"] = json!(NOW - 60. * DAY));
    let (workspace, cx) = open(cx, stand_in);
    search(cx, "norway");
    let (listed, lost) = (bounds(cx, "found-ses_signup").expect("the listed one"), bounds(cx, "found-ses_lost").expect("the archived one"));
    assert!(listed.bottom() <= lost.top());
    assert!(shown(cx, "found-archived-ses_lost") && !shown(cx, "found-archived-ses_signup"));

    // With the keyboard: down to it, Return opens it.
    cx.simulate_keystrokes("down down enter");
    cx.run_until_parked();
    assert_eq!(opened(&workspace, cx).as_deref(), Some("ses_lost"));
}

#[gpui::test]
fn archived_opens_from_the_lists_last_line_and_back_leaves_it(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, archived());
    let line = bounds(cx, "open-archived").expect("a last line");
    let lines = workspace.read_with(cx, |workspace, cx| sidebar::lines(workspace, cx));
    assert_eq!(lines.last().map(Line::key).as_deref(), Some("archived"));
    assert!(bounds(cx, "header-Chats").unwrap().bottom() < line.top());

    click(cx, "open-archived");
    assert!(shown(cx, "session-archived-project-ses_dark") && shown(cx, "session-archived-project-ses_lost"), "by hand and by Kuvo");
    assert!(!shown(cx, "session-project-ses_signup") && !shown(cx, "open-archived"));

    click(cx, "session-archived-project-ses_lost");
    assert_eq!(opened(&workspace, cx).as_deref(), Some("ses_lost"));
    assert!(shown(cx, "showing-archived"), "reading one keeps its place in the list");

    click(cx, "showing-archived-back");
    assert!(!shown(cx, "showing-archived") && shown(cx, "session-project-ses_signup"));
}

#[gpui::test]
fn archived_is_walked_opened_and_left_with_the_keyboard(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, archived());
    click(cx, "sidebar-search");
    // Up from the search is the list's end.
    cx.simulate_keystrokes("up enter");
    cx.run_until_parked();
    assert_eq!(walked(&workspace, cx).as_deref(), Some("session-archived-project:ses_dark"), "on its first row");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!shown(cx, "showing-archived"));
    assert_eq!(walked(&workspace, cx).as_deref(), Some("archived"), "back on the line that opened it");

    // Its own search finds only what's archived; Escape clears it first, then leaves.
    cx.simulate_keystrokes("enter up");
    cx.simulate_input("check");
    cx.run_until_parked();
    assert!(shown(cx, "session-found-ses_lost"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(shown(cx, "showing-archived") && shown(cx, "session-archived-project-ses_dark"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!shown(cx, "showing-archived"));

    cx.simulate_keystrokes("enter down enter");
    cx.run_until_parked();
    assert_eq!(opened(&workspace, cx).as_deref(), Some("ses_lost"));
}

#[gpui::test]
fn with_nothing_archived_nothing_says_so(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    assert!(shown(cx, "session-project-ses_signup") && !shown(cx, "open-archived"));
}

#[gpui::test]
fn archived_ones_are_brought_back_and_deleted_with_the_pointer(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, archived());
    click(cx, "open-archived");
    point_at(cx, "session-archived-project-ses_dark");
    click(cx, "unarchive-session-archived-project:ses_dark");
    assert!(!is_archived(&workspace, "ses_dark", cx) && !shown(cx, "session-archived-project-ses_dark"));
    point_at(cx, "session-archived-project-ses_lost");
    click(cx, "delete-session-archived-project:ses_lost");
    click(cx, "delete-go");
    assert!(workspace.read_with(cx, |workspace, _| workspace.listing().facts("ses_lost").is_none()));
    assert!(shown(cx, "sessions-none"), "none left, said");
    click(cx, "showing-archived-back");
    assert!(shown(cx, "session-project-ses_dark") && !shown(cx, "open-archived"));
}

#[gpui::test]
fn found_ones_are_brought_back_from_the_search(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, archived());
    search(cx, "checkout");
    point_at(cx, "session-found-ses_lost");
    click(cx, "unarchive-session-found:ses_lost");
    assert!(!is_archived(&workspace, "ses_lost", cx));
    assert!(shown(cx, "session-found-ses_lost") && !shown(cx, "session-said-ses_lost-Archived · 1mo"), "still found, no longer marked");
}

#[gpui::test]
fn archived_ones_are_brought_back_and_deleted_with_the_keyboard(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, archived());
    click(cx, "sidebar-search");
    cx.simulate_keystrokes("up enter cmd-backspace");
    cx.run_until_parked();
    assert!(!is_archived(&workspace, "ses_dark", cx), "the keys that archive bring back");
    assert_eq!(walked(&workspace, cx).as_deref(), Some("session-archived-project:ses_lost"), "on to the next");
    workspace.update_in(cx, |workspace, window, cx| workspace.trigger_session_action("ses_lost", "delete", kuvo::session_menu::PopoverAnchor::Row("session-archived-project:ses_lost".into()), window, cx));
    cx.run_until_parked();
    click(cx, "delete-go");
    assert!(workspace.read_with(cx, |workspace, _| workspace.listing().facts("ses_lost").is_none()));
}

#[gpui::test]
fn writing_in_an_archived_one_brings_it_back_and_the_list_shows_it(cx: &mut TestAppContext) {
    let stand_in = archived();
    let (workspace, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, _, cx| workspace.toggle_project(WEBSITE, cx));
    click(cx, "open-archived");
    click(cx, "session-archived-project-ses_lost");
    assert!(shown(cx, "is-archived"));
    cx.simulate_input("Is this still so?");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    read_again(&workspace, cx);
    assert_eq!(stand_in.seen_at("POST", "kuvo/sessions/ses_lost/send").len(), 1);
    assert!(!is_archived(&workspace, "ses_lost", cx) && !shown(cx, "is-archived"));
    assert!(!shown(cx, "showing-archived"), "the sessions list again");
    assert!(shown(cx, "session-project-ses_lost"), "with it in its project, unfolded");
}

#[gpui::test]
fn archiving_by_hand_can_be_undone_in_place(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    point_at(cx, "session-project-ses_dark");
    click(cx, "archive-session-project:ses_dark");
    assert!(is_archived(&workspace, "ses_dark", cx) && shown(cx, "archived-toast-1"));
    click(cx, "undo-archive");
    assert!(!is_archived(&workspace, "ses_dark", cx) && shown(cx, "session-project-ses_dark"));
    assert!(!shown(cx, "archived-toast-2") && !shown(cx, "archived-toast-1"));

    // Left alone, it goes by itself.
    point_at(cx, "session-project-ses_dark");
    click(cx, "archive-session-project:ses_dark");
    assert!(shown(cx, "archived-toast-2"));
    cx.executor().advance_clock(kuvo_ui::TOAST_STAYS);
    cx.run_until_parked();
    assert!(!shown(cx, "archived-toast-2") && shown(cx, "open-archived"));
}

#[gpui::test]
fn a_bots_archived_sessions_stay_out_of_the_way(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    seed(&stand_in, "ses_bots", "Checkout watch", NOW - DAY, json!({ "kind": "bot", "bot": "bot_scout", "project": null }));
    stand_in.add_message("ses_bots", json!({ "id": "msg_bots", "type": "user", "text": "Watch Norway", "time": { "created": NOW - DAY } }));
    let (workspace, cx) = open(cx, stand_in.clone());
    assert!(!shown(cx, "open-archived"), "with only a bot's archived there's nothing to open");
    search(cx, "norway");
    assert!(!shown(cx, "found-ses_bots"));
    click(cx, "sidebar-search-clear");
    archive(&stand_in, "ses_dark");
    read_again(&workspace, cx);
    click(cx, "open-archived");
    assert!(shown(cx, "session-archived-project-ses_dark"));
    let lines = workspace.read_with(cx, |workspace, cx| sidebar::lines(workspace, cx));
    assert!(!lines.iter().any(|line| line.key().ends_with("ses_bots")));
}

#[gpui::test]
fn another_computers_archived_sessions_are_there_and_an_away_one_says_so(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    archive(&devbox, "ses_invoices");
    let (workspace, cx) = open(cx, stand_in.clone());
    search(cx, "invoices");
    assert!(shown(cx, "session-found-ses_invoices"));

    // Away: still found and listed, saying when it was seen; bringing it back says why it can't.
    devbox.set_down(true);
    stand_in.setup_away("key_devbox", NOW - 2. * HOUR, false);
    read_again(&workspace, cx);
    assert!(shown(cx, "session-said-ses_invoices-Archived · seen 2h"));
    click(cx, "sidebar-search-clear");
    click(cx, "open-archived");
    assert!(shown(cx, "session-said-ses_invoices-seen 2h"));
    cx.simulate_keystrokes("down cmd-backspace");
    cx.run_until_parked();
    assert!(shown(cx, "session-action-error"));
    assert!(is_archived(&workspace, "ses_invoices", cx) && shown(cx, "session-archived-project-ses_invoices"), "it stays where it was");
}

/// Many: the first few of each project, then more as asked, so they never all draw at once.
#[gpui::test]
fn many_archived_show_a_few_at_a_time(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    for n in 0..200 {
        seed(&stand_in, &format!("ses_old{n}"), &format!("Old work {n}"), NOW - DAY - n as f64 * HOUR, json!({}));
    }
    let (workspace, cx) = open(cx, stand_in);
    let count = |cx: &mut VisualTestContext| workspace.read_with(cx, |workspace, cx| sidebar::lines(workspace, cx).iter().filter(|line| matches!(line, Line::Session { .. })).count());
    let listed = count(cx);
    assert!(listed < 40, "none of them among the sessions: {listed}");
    click(cx, "open-archived");
    assert_eq!(count(cx), sidebar::SHOWN);
    let more = format!("more-archived-project::{WEBSITE}");
    click(cx, &more);
    assert_eq!(count(cx), sidebar::SHOWN + 10);
    click(cx, "showing-archived-back");
    search(cx, "old work");
    assert_eq!(count(cx), sidebar::SHOWN, "the first few it found");
    click(cx, "more-archived-found");
    assert_eq!(count(cx), sidebar::SHOWN + 10);
}
