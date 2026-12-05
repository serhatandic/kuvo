//! Mark All as Read from the sidebar, against the stand-in box and another computer's (devbox):
//! the Projects header's ••• marks every computer's conversations read, each by its own box
//! (`POST kuvo/sessions/read`); a project's ••• Mark as Read only that project's, on its computer
//! (`?project=`, never to a box that would read all). A computer that didn't do it is said: its
//! box's words, or that it didn't answer. Read state is the boxes': the tests check theirs.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};

const NOW: f64 = 1_794_650_000_000.0;
const MINUTE: f64 = 60_000.0;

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

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

/// The pointer over `row`, then its ••• (`more`), then `item` in the menu that opens.
fn from_menu(cx: &mut VisualTestContext, row: &str, more: &str, item: &str) {
    let at = bounds(cx, row).unwrap_or_else(|| panic!("{row} isn't on screen")).center();
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.run_until_parked();
    click(cx, more);
    click(cx, &format!("menu-item-{item}"));
}

/// Two computers, each with a reply you haven't read: this one's (Website) and devbox's (Billing).
fn two_unread() -> (StandIn, StandIn) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    stand_in.unread("ses_signup", NOW - MINUTE);
    stand_in.unread("ses_webhook", NOW - MINUTE);
    devbox.unread("ses_invoices", NOW - MINUTE);
    (stand_in, devbox)
}

fn reads(stand_in: &StandIn) -> Vec<String> {
    stand_in.seen_at("POST", "kuvo/sessions/read").into_iter().map(|seen| seen.path).collect()
}

fn said(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, _| workspace.session_menu().action_error.clone())
}

#[gpui::test]
fn mark_all_as_read_asks_every_computer_with_conversations(cx: &mut TestAppContext) {
    let (stand_in, devbox) = two_unread();
    let (workspace, cx) = open(cx, stand_in.clone());
    from_menu(cx, "header-Projects", "projects-more", "Mark All as Read");
    assert_eq!(reads(&stand_in), ["kuvo/sessions/read"], "this computer, all of it");
    assert_eq!(reads(&devbox), ["kuvo/sessions/read"], "devbox, by its own box");
    assert!(!stand_in.is_unread("ses_signup") && !stand_in.is_unread("ses_webhook") && !devbox.is_unread("ses_invoices"));
    assert_eq!(said(&workspace, cx), None);
    // The same menu from a right-click on the header.
    let at = bounds(cx, "header-Projects").unwrap().center();
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    assert!(bounds(cx, "menu-item-Mark All as Read").is_some());
}

/// devbox's Billing, as the app has it (its rows in the stand-in's setup list carry no menu).
const BILLING: &str = "key_devbox:/home/sam/billing";

#[gpui::test]
fn a_projects_mark_as_read_reads_only_it_on_its_computer(cx: &mut TestAppContext) {
    let (stand_in, devbox) = two_unread();
    let (workspace, cx) = open(cx, stand_in.clone());
    workspace.update(cx, |workspace, cx| workspace.mark_project_read(BILLING, cx));
    cx.run_until_parked();
    assert_eq!(reads(&devbox), [format!("kuvo/sessions/read?project={}", kuvo_box::paths::query_value("/home/sam/billing"))]);
    assert!(reads(&stand_in).is_empty(), "nothing asked of this computer");
    assert!(!devbox.is_unread("ses_invoices"));
    assert!(stand_in.is_unread("ses_signup"), "the other project's stay unread");
    assert_eq!(said(&workspace, cx), None);
    // This computer's own project: only its sessions.
    from_menu(cx, "project-Website", "project-Website-more", "Mark as Read");
    assert_eq!(reads(&stand_in), [format!("kuvo/sessions/read?project={}", kuvo_box::paths::query_value(&format!("{}/Projects/website", kuvo::stand_in::HOME)))]);
    assert!(!stand_in.is_unread("ses_signup") && stand_in.is_unread("ses_webhook"), "API's stay unread");
}

/// A computer that doesn't answer, or refuses: the others are still read, and what each didn't do
/// is said, in its box's words where it gave some.
#[gpui::test]
fn a_computer_that_didnt_do_it_is_said(cx: &mut TestAppContext) {
    let (stand_in, devbox) = two_unread();
    devbox.set_down(true);
    let (workspace, cx) = open(cx, stand_in.clone());
    from_menu(cx, "header-Projects", "projects-more", "Mark All as Read");
    assert!(!stand_in.is_unread("ses_signup"), "this computer's are read all the same");
    assert_eq!(said(&workspace, cx).as_deref(), Some("devbox didn’t answer."));
    assert!(bounds(cx, "session-action-error").is_some());

    click(cx, "dismiss-session-error");
    assert_eq!(said(&workspace, cx), None);
}

#[gpui::test]
fn a_computer_that_refuses_is_said_in_its_words(cx: &mut TestAppContext) {
    let (stand_in, devbox) = two_unread();
    devbox.refuse_reads("Its conversations can’t be read now. Try again in a moment.");
    let (workspace, cx) = open(cx, stand_in.clone());
    from_menu(cx, "header-Projects", "projects-more", "Mark All as Read");
    assert_eq!(reads(&devbox).len(), 1, "devbox was asked");
    assert!(!stand_in.is_unread("ses_signup") && devbox.is_unread("ses_invoices"));
    assert_eq!(said(&workspace, cx).as_deref(), Some("Its conversations can’t be read now. Try again in a moment."));
}

/// A computer from before it read one project alone is never asked to (it would read all).
#[gpui::test]
fn an_older_computer_isnt_asked_to_read_one_project(cx: &mut TestAppContext) {
    let (stand_in, devbox) = two_unread();
    devbox.set_lacks(&[kuvo_box::session_actions::READ_PROJECT]);
    let (workspace, cx) = open(cx, stand_in.clone());
    workspace.update(cx, |workspace, cx| workspace.mark_project_read(BILLING, cx));
    cx.run_until_parked();
    assert!(reads(&devbox).is_empty());
    assert!(devbox.is_unread("ses_invoices"));
    assert_eq!(said(&workspace, cx).as_deref(), Some("devbox can’t mark one project as read until it’s updated."));
}


#[gpui::test]
fn mark_all_as_read_also_reads_an_older_computers_conversations(cx: &mut TestAppContext) {
    let (stand_in, devbox) = two_unread();
    devbox.set_lacks(&["sessions.read", "sessions.read.project"]);
    devbox.unread_before_import("ses_invoices");
    let (workspace, cx) = open(cx, stand_in.clone());
    from_menu(cx, "header-Projects", "projects-more", "Mark All as Read");
    assert!(!devbox.is_unread("ses_invoices"), "the older computer's conversation stays unread");
    assert!(reads(&devbox).is_empty(), "never send an unsupported bulk route");
    assert!(!stand_in.is_unread("ses_signup"));
    assert_eq!(said(&workspace, cx), None);
}

#[gpui::test]
fn opening_an_older_computers_unimported_conversation_marks_it_read(cx: &mut TestAppContext) {
    let (stand_in, devbox) = two_unread();
    devbox.set_lacks(&["sessions.read", "sessions.read.project"]);
    devbox.unread_before_import("ses_invoices");
    let (workspace, cx) = open(cx, stand_in);
    click(cx, "session-project-ses_invoices");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)), Some("ses_invoices".into()));
    assert!(!devbox.is_unread("ses_invoices"), "opening the conversation must clear its unread mark on its computer");
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(workspace.read_with(cx, |workspace, _| workspace.listing().facts("ses_invoices").is_some_and(|facts| facts.unread.is_none())));
}

#[gpui::test]
fn a_bare_refusal_names_the_computer_without_a_status_code(cx: &mut TestAppContext) {
    let (stand_in, devbox) = two_unread();
    let (workspace, cx) = open(cx, stand_in);
    for body in [b"{}".as_slice(), b"405 Method Not Allowed", br#"{"message":""}"#] {
        devbox.refuse_reads_as(405, body);
        from_menu(cx, "header-Projects", "projects-more", "Mark All as Read");
        let words = said(&workspace, cx).expect("the refused read is reported");
        assert!(words.contains("devbox") && !words.contains("405"), "{words}");
        click(cx, "dismiss-session-error");
    }
}


#[gpui::test]
fn an_older_computer_reads_its_bots_and_group_chats_as_well(cx: &mut TestAppContext) {
    let (stand_in, devbox) = two_unread();
    stand_in.set_lacks(&["sessions.read", "sessions.read.project"]);
    stand_in.set_bot_now("bot_mira", serde_json::json!({"state": "done", "since": NOW - MINUTE}));
    // Archive a conversation: Mark All leaves archived conversations alone.
    stand_in.set_engine_archived("ses_webhook", true);
    stand_in.unread("ses_docs", NOW - MINUTE);
    stand_in.set_engine_archived("ses_docs", true);
    stand_in.set_bot_now("bot_release", serde_json::json!({"state": "done", "since": NOW - MINUTE}));
    stand_in.hold_session("ses_release", Some("Moving it to another computer."));
    let (_, cx) = open(cx, stand_in.clone());
    from_menu(cx, "header-Projects", "projects-more", "Mark All as Read");
    let client = BoxClient::new(stand_in.clone());
    assert!(!stand_in.is_unread("ses_signup"));
    assert!(stand_in.is_unread("ses_webhook"), "archived conversation is left alone");
    assert!(!devbox.is_unread("ses_invoices"));
    assert!(client.groups().unwrap().iter().all(|group| !group.unread));
    let bots = client.bots_said().unwrap().bots;
    let state = |id: &str| bots.iter().find(|bot| bot.id == id).unwrap().now.state;
    assert_eq!(state("bot_mira"), kuvo_box::areas::BotState::Idle);
    assert_eq!(state("bot_docs"), kuvo_box::areas::BotState::Done, "the archived bot's old seen route must not be used");
    assert_eq!(state("bot_release"), kuvo_box::areas::BotState::Done, "a moving bot must not be marked seen");
    assert!(stand_in.is_unread("ses_docs"));
}


#[gpui::test]
fn an_older_computers_confirmed_single_read_clears_a_stale_dot(cx: &mut TestAppContext) {
    let (stand_in, devbox) = two_unread();
    devbox.set_lacks(&["sessions.read", "sessions.read.project"]);
    devbox.stale_after_read("ses_invoices");
    let (workspace, cx) = open(cx, stand_in);
    click(cx, "session-project-ses_invoices");
    assert!(!devbox.is_unread("ses_invoices"), "the older computer confirmed the read");
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(workspace.read_with(cx, |workspace, _| workspace.listing().facts("ses_invoices").is_some_and(|facts| facts.unread.is_none())), "an old inventory must not bring back a mark the computer confirmed was read");
    // A later turn is a new mark, not covered by the old confirmation.
    click(cx, "session-project-ses_signup");
    devbox.unread("ses_invoices", NOW);
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.listing().facts("ses_invoices").and_then(|facts| facts.unread)), Some(NOW));
}

#[gpui::test]
fn mark_all_as_read_does_not_bring_back_stale_dots_from_an_older_computer(cx: &mut TestAppContext) {
    let (stand_in, devbox) = two_unread();
    stand_in.name_unread_targets();
    for id in ["ses_cms", "ses_limits", "ses_move"] {
        stand_in.set_facts(id, |facts| { facts.as_object_mut().unwrap().remove("asked"); });
    }
    devbox.set_lacks(&["sessions.read", "sessions.read.project"]);
    devbox.stale_after_read("ses_invoices");
    let (workspace, cx) = open(cx, stand_in);
    from_menu(cx, "header-Projects", "projects-more", "Mark All as Read");
    assert!(!devbox.is_unread("ses_invoices"));
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(workspace.read_with(cx, |workspace, _| workspace.listing().facts("ses_invoices").is_some_and(|facts| facts.unread.is_none())));
    assert!(!workspace.read_with(cx, |workspace, _| workspace.listing().has_unread_sessions()));
    assert!(bounds(cx, "rail-sessions-dot-new").is_none());
}


#[gpui::test]
fn a_confirmation_on_one_computer_never_clears_a_new_owners_mark(cx: &mut TestAppContext) {
    let (stand_in, devbox) = two_unread();
    devbox.set_lacks(&["sessions.read", "sessions.read.project"]);
    devbox.stale_after_read("ses_invoices");
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "session-project-ses_invoices");
    assert!(!devbox.is_unread("ses_invoices"));
    click(cx, "session-project-ses_signup");
    // The latest setup list identifies a different owner for the same id and timestamp.
    stand_in.forget_peers();
    stand_in.setup_kept(vec![serde_json::json!({
        "id": "ses_invoices", "computer": {"id": "key_other", "name": "Other"},
        "away": true, "actions": [],
        "facts": {"kind": "chat", "directory": "/home/sam/chats", "created": NOW - 2.0 * MINUTE,
                  "updated": NOW - MINUTE, "unread": NOW - MINUTE}
    })]);
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(workspace.read_with(cx, |workspace, _| {
        workspace.listing().facts("ses_invoices").is_some_and(|facts|
            facts.on.as_ref().is_some_and(|on| on.id == "key_other") && facts.unread == Some(NOW - MINUTE))
    }));
}

#[gpui::test]
fn a_computer_without_either_read_capability_is_named_for_an_update(cx: &mut TestAppContext) {
    let (stand_in, devbox) = two_unread();
    devbox.set_lacks(&["sessions.read", "sessions.read.project", "sessions.actions"]);
    let (workspace, cx) = open(cx, stand_in);
    from_menu(cx, "header-Projects", "projects-more", "Mark All as Read");
    assert!(devbox.is_unread("ses_invoices"));
    assert_eq!(said(&workspace, cx).as_deref(), Some("devbox needs a newer Kuvo Code to mark conversations as read. It catches up by itself."));
}


#[gpui::test]
fn the_rail_opens_an_unread_conversation_in_a_folded_remote_project(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    stand_in.name_unread_targets();
    for id in ["ses_cms", "ses_limits", "ses_move"] {
        stand_in.set_facts(id, |facts| { facts.as_object_mut().unwrap().remove("asked"); });
    }
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    devbox.unread("ses_invoices", NOW - MINUTE);
    let (workspace, cx) = open(cx, stand_in);
    workspace.update(cx, |workspace, cx| workspace.toggle_project(BILLING, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "session-project-ses_invoices").is_none());
    assert!(bounds(cx, "rail-sessions-dot-new").is_some());
    click(cx, "rail-sessions");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)), Some("ses_invoices".into()));
    assert!(!devbox.is_unread("ses_invoices"));
}

#[gpui::test]
fn mark_all_clears_the_rail_dot_for_a_folded_remote_project(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    stand_in.name_unread_targets();
    for id in ["ses_cms", "ses_limits", "ses_move"] {
        stand_in.set_facts(id, |facts| { facts.as_object_mut().unwrap().remove("asked"); });
    }
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    devbox.unread("ses_invoices", NOW - MINUTE);
    let (workspace, cx) = open(cx, stand_in);
    workspace.update(cx, |workspace, cx| workspace.toggle_project(BILLING, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "rail-sessions-dot-new").is_some());
    from_menu(cx, "header-Projects", "projects-more", "Mark All as Read");
    assert!(bounds(cx, "rail-sessions-dot-new").is_none());
    assert!(!devbox.is_unread("ses_invoices"));
}

#[gpui::test]
fn the_rail_does_not_count_an_unread_row_on_an_away_computer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    stand_in.name_unread_targets();
    for id in ["ses_cms", "ses_limits", "ses_move"] {
        stand_in.set_facts(id, |facts| { facts.as_object_mut().unwrap().remove("asked"); });
    }
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    devbox.unread("ses_invoices", NOW - MINUTE);
    stand_in.setup_away("key_devbox", NOW - MINUTE, false);
    let (workspace, cx) = open(cx, stand_in);
    assert!(workspace.read_with(cx, |workspace, _| workspace.listing().facts("ses_invoices").is_some_and(|facts| facts.unread.is_some())));
    assert!(bounds(cx, "rail-sessions-dot-new").is_none(), "the box's reachable target set, not a kept row's old mark");
}

/// An unread conversation out of sight is marked where it is (#5386): a folded project carries the
/// mark the rail counts, folded Chats too, and so does "Show all" over the rows past its first few;
/// once shown, its own row has it instead.
#[gpui::test]
fn a_folded_project_and_show_all_mark_an_unread_conversation_out_of_sight(cx: &mut TestAppContext) {
    use kuvo_box::transport::{Request, Transport as _};
    let website = format!("{}/Projects/website", kuvo::stand_in::HOME);
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    stand_in.name_unread_targets();
    for id in ["ses_cms", "ses_limits", "ses_move"] {
        stand_in.set_facts(id, |facts| { facts.as_object_mut().unwrap().remove("asked"); });
    }
    // Website's oldest is past its first six.
    for _ in 0..6 {
        stand_in.send(&Request::post("kuvo/sessions", serde_json::json!({ "project": website }))).expect("made");
    }
    stand_in.unread("ses_lighthouse", NOW - MINUTE);
    stand_in.unread("ses_lifetimes", NOW - MINUTE);
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    devbox.unread("ses_invoices", NOW - MINUTE);
    let (workspace, cx) = open(cx, stand_in);
    assert!(bounds(cx, "session-project-ses_lighthouse").is_none());
    assert!(bounds(cx, &format!("more-unread-{website}")).is_some(), "Show all carries the mark");
    // Open, a project's own rows show theirs: nothing on its header.
    assert!(bounds(cx, "session-project-ses_invoices").is_some());
    assert!(bounds(cx, "project-unread-Billing").is_none() && bounds(cx, "chats-unread").is_none());
    // Folded, the project and Chats carry it.
    workspace.update(cx, |workspace, cx| workspace.toggle_project(BILLING, cx));
    click(cx, "header-Chats");
    assert!(bounds(cx, "project-unread-Billing").is_some());
    assert!(bounds(cx, "chats-unread").is_some());
    // Shown at last, its row has it, and Show all's mark goes.
    click(cx, &format!("more-{website}"));
    assert!(bounds(cx, "session-project-ses_lighthouse").is_some());
    assert!(bounds(cx, &format!("more-unread-{website}")).is_none());
    // A project folded with nothing unread in it carries none.
    workspace.update(cx, |workspace, cx| workspace.toggle_project(&format!("{}/Projects/mobile", kuvo::stand_in::HOME), cx));
    cx.run_until_parked();
    assert!(bounds(cx, "project-unread-Mobile").is_none());
}

/// The Projects header's ••• (#5347) is there only while the header is under the pointer (or its
/// menu is open), as a session row's actions are: a press where it shows, with the pointer gone
/// from it, opens nothing.
#[gpui::test]
fn the_projects_menu_is_pressed_only_where_its_seen(cx: &mut TestAppContext) {
    let (stand_in, _) = two_unread();
    let (_, cx) = open(cx, stand_in);
    assert!(bounds(cx, "projects-more").is_none(), "not there at rest");
    let header = bounds(cx, "header-Projects").unwrap().center();
    cx.simulate_mouse_move(header, None, Modifiers::default());
    cx.run_until_parked();
    let more = bounds(cx, "projects-more").expect("under the pointer").center();
    // The pointer goes elsewhere: it's gone, and a press where it was opens nothing.
    let away = bounds(cx, "project-Website").unwrap().center();
    cx.simulate_mouse_move(away, None, Modifiers::default());
    cx.run_until_parked();
    assert!(bounds(cx, "projects-more").is_none(), "gone with the pointer");
    cx.simulate_mouse_down(more, gpui::MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(more, gpui::MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert!(bounds(cx, "menu-item-Mark All as Read").is_none(), "nothing opened unseen");
    // Back under the pointer: it opens its menu, and stays while the menu's open.
    cx.simulate_mouse_move(header, None, Modifiers::default());
    cx.run_until_parked();
    click(cx, "projects-more");
    assert!(bounds(cx, "menu-item-Mark All as Read").is_some());
    assert!(bounds(cx, "projects-more").is_some(), "while its menu is open");
}

/// A computer the lists show nothing of (only group chats there, say, or its rows still to come)
/// is asked all the same: its own box knows what it has unread (#5347). One that's away, with
/// nothing of it in the lists, isn't asked or named.
#[gpui::test]
fn mark_all_as_read_asks_a_computer_the_lists_show_nothing_of(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    devbox.unread("ses_invoices", NOW - MINUTE);
    let (workspace, cx) = open(cx, stand_in.clone());
    assert!(bounds(cx, "project-Billing").is_none(), "nothing of devbox in the lists");
    from_menu(cx, "header-Projects", "projects-more", "Mark All as Read");
    assert_eq!(reads(&devbox), ["kuvo/sessions/read"], "devbox, by its own box");
    assert_eq!(reads(&stand_in), ["kuvo/sessions/read"], "this computer");
    assert!(!devbox.is_unread("ses_invoices"));
    assert_eq!(said(&workspace, cx), None, "studio-mini is away and nothing of it is listed");
}
