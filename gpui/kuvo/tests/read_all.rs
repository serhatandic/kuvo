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
    workspace.read_with(cx, |workspace, _| workspace.session_menu().action_error.as_ref().map(|error| error.words.clone()))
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

    devbox.set_down(false);
    click(cx, "retry-session-error");
    assert!(!devbox.is_unread("ses_invoices"));
    assert_eq!(reads(&stand_in).len(), 1, "retry only the computer that failed");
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
    assert!(bounds(cx, "retry-session-error").is_some());
    assert_eq!(said(&workspace, cx).as_deref(), Some("Its conversations can’t be read now. Try again in a moment."));
}

/// A computer from before it read one project alone is never asked to (it would read all).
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
fn opening_a_remote_session_before_its_first_reply_tells_its_computer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    devbox.set_facts("ses_invoices", |facts| {
        facts["line"] = serde_json::json!(["ses_lead"]);
        facts["running"] = true.into();
        facts.as_object_mut().unwrap().remove("unread");
    });
    let (_workspace, cx) = open(cx, stand_in);
    click(cx, "session-project-ses_invoices");
    assert_eq!(devbox.seen_at("POST", "kuvo/sessions/ses_invoices/read").len(), 1);
}

#[gpui::test]
fn the_rail_opens_an_unread_conversation_in_a_folded_remote_project(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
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
