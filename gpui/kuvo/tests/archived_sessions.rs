//! Finding what was archived, by hand or by Kuvo: the search finds it below the rest, "Archived"
//! at the end of the column opens a page of it all, and it's opened, brought back and deleted there,
//! with the pointer and with the keyboard. Against the stand-in box.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::sidebar::{self, Line};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::{SessionsPage, Workspace};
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
    if !shown(cx, "search") {
        click(cx, "open-search");
    }
    cx.simulate_keystrokes("secondary-a backspace");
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
    let (listed, lost) = (bounds(cx, "search-sessions/ses_signup").expect("the listed one"), bounds(cx, "search-sessions/ses_lost").expect("the archived one"));
    assert!(listed.bottom() <= lost.top(), "archived ones come below, though newer");
    assert!(!shown(cx, "sessions-page"), "with nothing switched first");

    click(cx, "search-sessions/ses_lost");
    assert_eq!(opened(&workspace, cx).as_deref(), Some("ses_lost"), "it opens to read");
}

#[gpui::test]
fn the_search_finds_archived_sessions_by_words_said_in_them(cx: &mut TestAppContext) {
    let stand_in = archived();
    stand_in.add_message("ses_signup", json!({ "id": "msg_norway", "type": "user", "text": "And Norway?", "time": { "created": NOW - 60. * DAY } }));
    stand_in.set_facts("ses_signup", |facts| facts["updated"] = json!(NOW - 60. * DAY));
    let (workspace, cx) = open(cx, stand_in);
    search(cx, "norway");
    let (listed, lost) = (bounds(cx, "search-said/ses_signup").expect("the listed one"), bounds(cx, "search-said/ses_lost").expect("the archived one"));
    assert!(listed.bottom() <= lost.top());

    // With the keyboard: down to it from the first, Return opens it.
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(opened(&workspace, cx).as_deref(), Some("ses_lost"));
}

#[gpui::test]
fn archived_opens_a_page_from_the_columns_last_line_and_back_leaves_it(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, archived());
    let line = bounds(cx, "open-archived").expect("a last line");
    let lines = workspace.read_with(cx, |workspace, _| sidebar::lines(workspace));
    assert_eq!(lines.last().map(Line::key).as_deref(), Some("archived"));
    assert!(bounds(cx, "header-Chats").unwrap().bottom() < line.top());

    click(cx, "open-archived");
    assert!(shown(cx, "session-archived-project-ses_dark") && shown(cx, "session-archived-project-ses_lost"), "by hand and by Kuvo");
    assert!(shown(cx, "sessions-page-title") && shown(cx, "session-project-ses_signup"), "your sessions stay beside it");

    click(cx, "session-archived-project-ses_lost");
    assert_eq!(opened(&workspace, cx).as_deref(), Some("ses_lost"));
    assert!(!shown(cx, "sessions-page"));
    click(cx, "back");
    assert!(shown(cx, "session-archived-project-ses_lost"), "back in the list after reading one");

    click(cx, "back");
    assert!(!shown(cx, "sessions-page"));
}

#[gpui::test]
fn archived_is_walked_opened_and_left_with_the_keyboard(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, archived());
    cx.update(|window, cx| {
        let list = workspace.read(cx).list_focus().clone();
        window.focus(&list, cx);
    });
    // Up from nothing is the column's end.
    cx.simulate_keystrokes("up enter");
    cx.run_until_parked();
    assert_eq!(walked(&workspace, cx).as_deref(), Some("session-archived-project:ses_dark"), "on its first row");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!shown(cx, "sessions-page"), "Escape goes back to where you were");

    click(cx, "open-archived");
    cx.simulate_keystrokes("down down enter");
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
    assert!(shown(cx, "archived-none"), "none left, said");
    assert!(shown(cx, "session-project-ses_dark") && !shown(cx, "open-archived"));
}

#[gpui::test]
fn archived_ones_are_brought_back_and_deleted_with_the_keyboard(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, archived());
    click(cx, "open-archived");
    cx.simulate_keystrokes("down secondary-backspace");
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
    assert!(shown(cx, "session-project-ses_lost"), "in its project in the column, unfolded");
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
    assert!(!shown(cx, "search-said/ses_bots"));
    cx.simulate_keystrokes("escape");
    archive(&stand_in, "ses_dark");
    read_again(&workspace, cx);
    click(cx, "open-archived");
    assert!(shown(cx, "session-archived-project-ses_dark"));
    assert!(!shown(cx, "session-archived-project-ses_bots") && !shown(cx, "session-archived-chat-ses_bots"));
}

#[gpui::test]
fn another_computers_archived_sessions_are_there_and_an_away_one_says_so(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    archive(&devbox, "ses_invoices");
    let (workspace, cx) = open(cx, stand_in.clone());
    search(cx, "invoices");
    assert!(shown(cx, "search-sessions/ses_invoices"));
    cx.simulate_keystrokes("escape");

    // Away: still found and listed, saying when it was seen; bringing it back says why it can't.
    devbox.set_down(true);
    stand_in.setup_away("key_devbox", NOW - 2. * HOUR, false);
    read_again(&workspace, cx);
    search(cx, "invoices");
    assert!(shown(cx, "search-sessions/ses_invoices"));
    cx.simulate_keystrokes("escape");
    click(cx, "open-archived");
    assert!(shown(cx, "session-said-ses_invoices-seen 2h"));
    cx.simulate_keystrokes("down secondary-backspace");
    cx.run_until_parked();
    assert!(shown(cx, "session-action-error"));
    assert!(is_archived(&workspace, "ses_invoices", cx) && shown(cx, "session-archived-project-ses_invoices"), "it stays where it was");
}

/// Every chat has a folder of its own, and a computer's are one group: "Chats", or "Chats" and the
/// other computer's name, which its rows then don't say again.
#[gpui::test]
fn archived_chats_are_one_group_for_each_computer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    for n in 0..8 {
        let chat = |on: &str| json!({ "kind": "chat", "project": null, "directory": format!("/Users/sam/.kuvo-code/chats/{on}{n}") });
        seed(&stand_in, &format!("ses_here{n}"), &format!("Here {n}"), NOW - DAY - n as f64 * HOUR, chat("here"));
        devbox.add_sub_session("ses_invoices", &format!("ses_there{n}"), &format!("There {n}"), NOW - DAY - n as f64 * HOUR, {
            let mut facts = chat("there");
            facts["archived"] = json!(true);
            facts.as_object_mut().unwrap().remove("project");
            facts
        });
    }
    let (workspace, cx) = open(cx, stand_in);
    click(cx, "open-archived");
    let heads = workspace.read_with(cx, |workspace, _| {
        sidebar::page_lines(workspace, &SessionsPage::Archived).iter().filter_map(|line| match line {
            Line::ArchivedGroup { title, .. } => Some(title.clone()),
            _ => None,
        }).collect::<Vec<_>>()
    });
    assert_eq!(heads, ["Chats", "Chats · devbox"]);
    let count = |cx: &mut VisualTestContext, on: &str| (0..8).filter(|n| shown(cx, &format!("session-archived-chat-ses_{on}{n}"))).count();
    assert_eq!((count(cx, "here"), count(cx, "there")), (sidebar::SHOWN, sidebar::SHOWN));
    assert!(shown(cx, "session-said-ses_here0-1d") && shown(cx, "session-said-ses_there0-1d"), "the heading says the computer");
    click(cx, "more-archived-chat:key_devbox:");
    assert_eq!((count(cx, "here"), count(cx, "there")), (sidebar::SHOWN, 8));
}

/// With archived chats on one other computer alone, their heading still says which.
#[gpui::test]
fn chats_archived_on_another_computer_alone_say_which(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    devbox.add_sub_session("ses_invoices", "ses_there", "There", NOW - DAY, json!({ "kind": "chat", "directory": "/home/sam/.kuvo-code/chats/a", "archived": true }));
    let (_workspace, cx) = open(cx, stand_in);
    click(cx, "open-archived");
    assert!(shown(cx, "header-Chats · devbox") && shown(cx, "session-said-ses_there-1d"));
}

/// A page's rows are as wide as it is: there's no room beside one for the preview the narrow
/// column's rows show, and it says its whole title itself. The column's own still show it.
#[gpui::test]
fn a_pages_rows_open_no_preview_over_the_list_or_the_column(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    for n in 0..4 {
        seed(&stand_in, &format!("ses_old{n}"), &format!("Old work {n}"), NOW - DAY - n as f64 * HOUR, json!({}));
    }
    stand_in.with_bots_sessions();
    let (workspace, cx) = open(cx, stand_in);
    let previewed = |cx: &mut VisualTestContext, row: &str, id: &str| {
        point_at(cx, row);
        shown(cx, &format!("session-card-{id}"))
    };
    for page in [SessionsPage::Archived, SessionsPage::BotsOf(WEBSITE.into())] {
        workspace.update_in(cx, |workspace, window, cx| workspace.open_sessions_page(page.clone(), window, cx));
        cx.run_until_parked();
        let rows: Vec<_> = workspace.read_with(cx, |workspace, _| sidebar::page_lines(workspace, &page)).into_iter().filter_map(|line| match line {
            Line::Session { id, section } => Some((format!("session-{section}-{id}"), id)),
            _ => None,
        }).collect();
        assert!(rows.len() > 2, "{page:?}: {rows:?}");
        for width in [1600., 1200., 760.] {
            cx.simulate_resize(size(px(width), px(1400.)));
            cx.run_until_parked();
            for (row, id) in [rows.first().unwrap(), rows.last().unwrap()] {
                assert!(!previewed(cx, row, id), "{row} at {width}");
            }
        }
        cx.simulate_resize(size(px(1200.), px(1400.)));
        cx.run_until_parked();
        assert!(previewed(cx, "session-project-ses_signup", "ses_signup"), "the column's own stays");
    }
}

/// Many: the first few of each project, then more as asked, so they never all draw at once.
#[gpui::test]
fn many_archived_show_a_few_at_a_time(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    for n in 0..200 {
        seed(&stand_in, &format!("ses_old{n}"), &format!("Old work {n}"), NOW - DAY - n as f64 * HOUR, json!({}));
    }
    let (workspace, cx) = open(cx, stand_in);
    let listed = workspace.read_with(cx, |workspace, _| sidebar::lines(workspace).iter().filter(|line| matches!(line, Line::Session { .. })).count());
    assert!(listed < 40, "none of them among the sessions: {listed}");
    let count = |cx: &mut VisualTestContext| (0..200).filter(|n| shown(cx, &format!("session-archived-project-ses_old{n}"))).count();
    click(cx, "open-archived");
    assert_eq!(count(cx), sidebar::SHOWN);
    let more = format!("more-archived-project::{WEBSITE}");
    click(cx, &more);
    assert_eq!(count(cx), sidebar::SHOWN + 10);
}
