//! The one column and what it opens as someone uses them, against the stand-in box (nothing real is
//! reached): bots, sessions, the Work Queue and Settings from it and by the keyboard, hiding it, a
//! narrow window, dragged narrow, what waits on you over the projects, back and forward, and the rings.
//! Clicks and keys go through the window as AppKit hands them on.

use gpui::{AppContext as _, Bounds, Entity, Focusable as _, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, TestAppContext, VisualTestContext, point, px, size};
use kuvo::area::Area;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::stand_in::areas::UsageSample;
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};

const NOW: f64 = 1_794_650_000_000.0;

const TALL: f32 = 1500.;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    // (Tall enough for the bots and every session under them.)
    cx.simulate_resize(size(px(1200.), px(TALL)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        // (As the app opens it: the keyboard is in the window.)
        window.focus(&gpui::Focusable::focus_handle(workspace, cx), cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

fn read_update_offers(workspace: &mut Workspace, cx: &mut gpui::Context<Workspace>) {
    use kuvo_box::boxes::{Pairing, Reach, Row};
    let client = workspace.client().clone();
    let snapshot = client.computers_snapshot().unwrap();
    let shown = snapshot.computers.iter().find(|computer| computer.here).map(|computer| computer.key.clone());
    let rows = snapshot.computers.into_iter().map(|computer| Row {
        reach: if computer.here { Reach::Nearest } else { Reach::Connecting },
        computer,
    }).collect();
    workspace.set_lister(Some(client));
    workspace.set_switching(Some(kuvo::home::Switching { rows, shown, pairing: Pairing::Paired, fleet: snapshot.fleet_update }), cx);
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

fn area(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Area {
    workspace.read_with(cx, |workspace, _| workspace.area())
}

fn title(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, cx| workspace.title(cx).0.map(|title| title.to_string()))
}

#[gpui::test]
fn the_column_keeps_bots_and_sessions_and_each_opens_beside_it(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    click(cx, "session-project-ses_signup");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Fix the sign-up form wiping on a taken email"));

    // Bots: the box's bots, then its group chats, each opening its conversation, the sessions under them.
    cx.dispatch_action(kuvo::area::ShowBots);
    assert_eq!(area(&workspace, cx), Area::Bots);
    assert!(bounds(cx, "bot-bot_mira").is_some());
    assert!(bounds(cx, "group-group_chat_grplaunch").is_some(), "group chats under the bots");
    assert!(bounds(cx, "group-group_chat_grplaunch").unwrap().bottom() < bounds(cx, "session-project-ses_signup").expect("the sessions stay listed").top());
    assert!(bounds(cx, "bots-empty").is_some(), "nothing picked yet");
    click(cx, "group-group_chat_grplaunch");
    assert!(bounds(cx, "group-chat-page").is_some());
    assert_eq!(title(&workspace, cx).as_deref(), Some("Launch crew"));
    click(cx, "bot-bot_mira");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Mira"));

    // Back to Sessions: the conversation that was open.
    cx.dispatch_action(kuvo::area::ShowSessions);
    assert_eq!(area(&workspace, cx), Area::Sessions);
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)), Some("ses_signup".into()));
    assert!(bounds(cx, "placeholder").is_none());
    assert!(bounds(cx, "session-project-ses_signup").is_some());
}

#[gpui::test]
fn sessions_comes_back_to_the_conversation_open_though_another_got_a_reply_meanwhile(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    // (The box names its unread conversations across your computers, and nothing waits on you.)
    stand_in.share_setup_lists();
    for id in ["ses_cms", "ses_limits", "ses_move"] {
        stand_in.set_facts(id, |facts| { facts.as_object_mut().unwrap().remove("asked"); });
    }
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "session-project-ses_signup");
    click(cx, "column-queue");
    assert_eq!(area(&workspace, cx), Area::Queue);
    // Meanwhile another conversation gets a reply: the newest, and unread.
    stand_in.set_facts("ses_webhook", |facts| facts["updated"] = serde_json::json!(NOW));
    stand_in.unread("ses_webhook", NOW);
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(bounds(cx, "session-unread-project-ses_webhook").is_some(), "its row says there's a new reply");

    cx.dispatch_action(kuvo::area::ShowSessions);
    assert_eq!(area(&workspace, cx), Area::Sessions);
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)), Some("ses_signup".into()), "the one that was open");
    assert!(stand_in.is_unread("ses_webhook"), "the other is left for you");
}

#[gpui::test]
fn the_column_reads_the_bots_and_the_queues_count_once_and_opening_the_queue_reads_its_page(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, cx) = open(cx, stand_in.clone());
    let bots = || stand_in.seen_at("GET", "kuvo/bots").len();
    assert_eq!(bots(), 1, "listed from the start");
    let view = "kuvo/work-queue?owner=all&counts=1&rows=100";
    let reads = || stand_in.seen_at("GET", "kuvo/work-queue").into_iter().map(|seen| seen.path).collect::<Vec<_>>();
    assert_eq!(reads(), [view], "the row's count");
    click(cx, "column-queue");
    assert_eq!(stand_in.seen_at("POST", "kuvo/work-queue/seen").len(), 1);
    assert_eq!(reads(), [view, view, view], "refresh the count and open the first page");
    // Going from one to another reads the bots no more often.
    click(cx, "session-project-ses_signup");
    click(cx, "column-queue");
    assert_eq!(bots(), 1);
}

#[gpui::test]
fn the_places_have_their_keys_from_anywhere_in_the_window(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    // From the composer of a conversation, as from anywhere.
    click(cx, "session-project-ses_limits");
    for (keys, expected, shown) in [
        ("ctrl-3", Area::Queue, "queue-list"),
        ("ctrl-4", Area::Settings, "computer-page"),
        ("ctrl-5", Area::Settings, "setting-general"),
        ("ctrl-6", Area::Insights, "bot-bot_inbox"),
        ("ctrl-7", Area::Library, "bot-bot_inbox"),
        ("ctrl-8", Area::Marketplace, "session-project-ses_limits"),
    ] {
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
        assert_eq!(area(&workspace, cx), expected, "{keys}");
        assert!(bounds(cx, shown).is_some(), "{keys} shows {shown}");
    }
    // Back in the conversation, the keyboard is in it: typing goes to its composer.
    click(cx, "session-project-ses_limits");
    cx.simulate_input("ok");
    let composer = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).composer().clone());
    assert_eq!(composer.read_with(cx, |composer, cx| composer.field().read(cx).text().to_owned()), "ok");
}

/// Off a Mac a text field's own Control keys stay its own, whatever a ⌘ shortcut elsewhere on the
/// same keys becomes: the terminal's ⌘C and ⌘V took Ctrl+C and Ctrl+V from every field, and
/// Archive Session's ⌘⌫ its Ctrl+Backspace (#5081).
#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn off_a_mac_a_text_field_keeps_copy_paste_and_delete_word(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    click(cx, "session-project-ses_limits");
    let composer = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).composer().clone());
    let text = |cx: &mut VisualTestContext| composer.read_with(cx, |composer, cx| composer.field().read(cx).text().to_owned());
    cx.simulate_input("one two ");
    cx.simulate_keystrokes("ctrl-a ctrl-c");
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("one two "));
    cx.simulate_keystrokes("ctrl-v ctrl-v");
    cx.run_until_parked();
    assert_eq!(text(cx), "one two one two ");
    cx.simulate_keystrokes("ctrl-backspace");
    cx.run_until_parked();
    assert_eq!(text(cx).trim_end(), "one two one");
}

#[gpui::test]
fn a_hidden_column_stays_hidden_wherever_you_go(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    cx.dispatch_action(kuvo::area::ShowBots);
    assert!(bounds(cx, "area-sidebar").is_some());
    // Hidden by the title bar's button, in Bots.
    click(cx, "toggle-sidebar");
    assert!(bounds(cx, "area-sidebar").is_none());
    // Over to Sessions and back, and on by the keyboard: still hidden, everywhere.
    cx.dispatch_action(kuvo::area::ShowSessions);
    assert_eq!(area(&workspace, cx), Area::Sessions);
    assert!(bounds(cx, "area-sidebar").is_none(), "hidden in Sessions");
    cx.dispatch_action(kuvo::area::ShowBots);
    assert_eq!(area(&workspace, cx), Area::Bots);
    assert!(bounds(cx, "area-sidebar").is_none(), "hidden back in Bots");
    cx.simulate_keystrokes("ctrl-3");
    cx.run_until_parked();
    assert_eq!(area(&workspace, cx), Area::Queue);
    assert!(bounds(cx, "area-sidebar").is_none(), "hidden in the Work Queue");
    // Until you bring it back: then it's out, everywhere.
    click(cx, "toggle-sidebar");
    assert!(bounds(cx, "area-sidebar").is_some());
    click(cx, "column-settings");
    assert!(bounds(cx, "settings-computer-here").is_some());
}

/// The smallest window (720 wide) still has the whole column; one that's narrower hides it.
#[gpui::test]
fn a_narrow_window_hides_the_column_and_its_button_brings_it_out(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    let resize = |cx: &mut VisualTestContext, wide: f32| {
        cx.simulate_resize(size(px(wide), px(TALL)));
        cx.run_until_parked();
    };
    resize(cx, 720.);
    assert!(bounds(cx, "session-project-ses_signup").is_some(), "all of it, in the smallest window");
    resize(cx, 700.);
    assert!(bounds(cx, "area-sidebar").is_none(), "hidden in a narrower one");
    assert!(bounds(cx, "open-search").is_some(), "the search stays in reach");

    // Its button brings it out, beside the conversation, and it stays as you go from one to another.
    click(cx, "toggle-sidebar");
    click(cx, "session-project-ses_signup");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)), Some("ses_signup".into()));
    click(cx, "bot-bot_mira");
    click(cx, "column-queue");
    assert!(bounds(cx, "area-sidebar").is_some());
    click(cx, "session-project-ses_signup");
    cx.simulate_keystrokes("secondary-,");
    cx.run_until_parked();
    click(cx, "leave-settings");
    assert!(bounds(cx, "area-sidebar").is_some(), "Settings only borrowed it");
    click(cx, "toggle-sidebar");
    assert!(bounds(cx, "area-sidebar").is_none());

    // Settings' own list is in it: away, it's out with them, and away again with them.
    cx.simulate_keystrokes("secondary-,");
    cx.run_until_parked();
    assert!(bounds(cx, "setting-general").is_some());
    click(cx, "leave-settings");
    assert!(bounds(cx, "area-sidebar").is_none());

    // A wide window shows it again, and narrowing again hides it.
    resize(cx, 1200.);
    assert!(bounds(cx, "area-sidebar").is_some());
    resize(cx, 700.);
    assert!(bounds(cx, "area-sidebar").is_none());
}

#[gpui::test]
fn switching_areas_in_a_wide_window_still_folds_the_sidebar_when_it_narrows(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    click(cx, "session-project-ses_signup");
    cx.dispatch_action(kuvo::area::ShowBots);
    assert_eq!(area(&workspace, cx), Area::Bots);
    cx.dispatch_action(kuvo::area::ShowSessions);
    assert_eq!(area(&workspace, cx), Area::Sessions);
    cx.simulate_resize(size(px(700.), px(TALL)));
    cx.run_until_parked();
    assert!(bounds(cx, "area-sidebar").is_none());
}

#[gpui::test]
fn the_smallest_window_keeps_the_whole_foot_in_reach(cx: &mut TestAppContext) {
    let (_workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    cx.simulate_resize(size(px(720.), px(480.)));
    cx.run_until_parked();
    let foot = ["ring-0", "more-rings", "column-more", "column-settings"].map(|name| bounds(cx, name).unwrap_or_else(|| panic!("{name}")));
    for pair in foot.windows(2) {
        assert!(pair[0].right() <= pair[1].left(), "beside each other: {pair:?}");
    }
    assert!(foot.iter().all(|each| each.bottom() <= px(480.) && each.right() <= px(280.)), "{foot:?}");
    assert!(bounds(cx, "column-queue").unwrap().bottom() <= foot[0].top());
    // Dragged narrow there's room for one ring, the rest behind "+N", all under each other.
    drag_sidebar(cx, -210.);
    assert!(bounds(cx, "ring-0").is_some() && bounds(cx, "ring-1").is_none(), "fewer rings where there's less room");
    let foot = ["column-queue", "ring-0", "column-more", "column-settings"].map(|name| bounds(cx, name).unwrap_or_else(|| panic!("{name}")));
    for pair in foot.windows(2) {
        assert!(pair[0].bottom() <= pair[1].top(), "under each other: {pair:?}");
    }
    assert!(foot[3].bottom() <= px(480.));
}

#[gpui::test]
fn needs_you_lists_whats_waiting_on_you_across_projects_with_what_each_asks(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    // On top, in the box's order (the newest ask first), each with its project and what it asks.
    let limits = bounds(cx, "needs-ses_limits").expect("the rate limits ask");
    let cms = bounds(cx, "needs-ses_cms").expect("the CMS question");
    let website = bounds(cx, "project-Website").unwrap();
    assert!(limits.top() < cms.top() && cms.top() < website.top());
    assert!(bounds(cx, "needs-ses_signup").is_none(), "one at work isn't waiting on you");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.waiting().sessions), 2);

    // A click opens it, from wherever the window was.
    cx.dispatch_action(kuvo::area::ShowBots);
    cx.dispatch_action(kuvo::area::ShowSessions);
    click(cx, "needs-ses_cms");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)), Some("ses_cms".into()));
}

#[gpui::test]
fn an_answered_ask_leaves_needs_you_as_the_box_says(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    assert!(bounds(cx, "needs-ses_cms").is_some());
    stand_in.set_facts("ses_cms", |facts| {
        facts.as_object_mut().unwrap().remove("asked");
    });
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(bounds(cx, "needs-ses_cms").is_none());
    assert!(bounds(cx, "needs-ses_limits").is_some());
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.waiting().sessions), 1);
}

/// A project's dots are the box's sums (`projects[<dir>].{asking, working}`): how
/// many of its sessions wait on you, else (folded) whether any is at work.
#[gpui::test]
fn a_project_shows_the_boxs_sums_of_who_waits_and_who_works(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    // (Open, a project leaves it to the rows on top; folded, it says so.)
    assert!(bounds(cx, "project-asking-API").is_none() && bounds(cx, "project-asking-Website").is_none());
    click(cx, "project-API");
    click(cx, "project-Mobile");
    assert!(bounds(cx, "project-asking-API").is_some());
    assert!(bounds(cx, "project-asking-Mobile").is_none());
    // The CMS question is answered: Website has one at work and none waiting. Folded, it says so.
    stand_in.set_facts("ses_cms", |facts| {
        facts.as_object_mut().unwrap().remove("asked");
    });
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(bounds(cx, "project-asking-Website").is_none());
    assert!(bounds(cx, "project-working-Website").is_none(), "open, its own session's row says it");
    click(cx, "project-Website");
    assert!(bounds(cx, "project-working-Website").is_some());
    // The one at work stops to ask: it waits, and isn't counted at work.
    stand_in.set_facts("ses_signup", |facts| facts["asked"] = serde_json::json!(NOW));
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(bounds(cx, "project-asking-Website").is_some() && bounds(cx, "project-working-Website").is_none());
}

/// The user's sidebar (#5071): sessions at work said "3m" beside their spinner. A session at work
/// shows no time; once it stops, the time comes back, from when it stopped (its box's `updated`).
#[gpui::test]
fn a_session_at_work_shows_no_time_and_its_time_comes_back_once_it_stops(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_facts("ses_signup", |facts| {
        facts["running"] = serde_json::json!(true);
        facts["updated"] = serde_json::json!(NOW - 3.0 * 60_000.0);
        facts.as_object_mut().unwrap().remove("asked");
    });
    let (workspace, cx) = open(cx, stand_in.clone());
    assert!(bounds(cx, "session-project-ses_signup").is_some());
    assert!(bounds(cx, "session-when-project-ses_signup").is_none(), "at work: no time, and no room kept for one");
    assert!(bounds(cx, "session-said-ses_signup-3m").is_none());
    stand_in.set_facts("ses_signup", |facts| {
        facts["running"] = serde_json::json!(false);
        facts["updated"] = serde_json::json!(NOW - 60_000.0);
    });
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(bounds(cx, "session-said-ses_signup-1m").is_some(), "stopped: the time since it stopped");
}

/// A bot's row is drawn from what the box says it's doing now (`now`): its face in the box's
/// state, and no spinner or count beside it (the bot says it).
#[gpui::test]
fn a_bots_row_shows_what_the_box_says_its_doing_now(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.waiting().bots), 2, "the count is the box's");
    cx.dispatch_action(kuvo::area::ShowBots);
    let drawn = |cx: &mut VisualTestContext, bot: &str| cx.update(|_, cx| kuvo::bot_face::faces(cx).borrow().shown(bot));
    assert_eq!(drawn(cx, "bot_mira"), Some(kuvo_ui::bot::State::NeedsYou), "at work and waiting: needs you");
    assert_eq!(drawn(cx, "bot_docs"), Some(kuvo_ui::bot::State::Done));
    for bot in ["bot_mira", "bot_inbox", "bot_release", "bot_docs"] {
        assert!(bounds(cx, &format!("bot-asking-{bot}")).is_none() && bounds(cx, &format!("bot-working-{bot}")).is_none(), "{bot}");
    }
}

/// Computers lists your computers as the box does (`kuvo/computers`): the one this window shows
/// first, then the others. No Mac is asked for its machines.
#[gpui::test]
fn computers_lists_yours_as_the_box_does(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "column-settings");
    let this = bounds(cx, "settings-computer-here").expect("this one");
    let devbox = bounds(cx, "settings-computer-key_devbox").expect("devbox");
    let studio = bounds(cx, "settings-computer-key_studio").expect("one that's away");
    // Only one that isn't fine says how it stands: the one that's away.
    assert!(bounds(cx, "settings-computer-key_studio-dot").is_some() && bounds(cx, "settings-computer-here-dot").is_none() && bounds(cx, "settings-computer-key_devbox-dot").is_none());
    assert!(this.top() < devbox.top() && devbox.top() < studio.top() && studio.top() < bounds(cx, "settings-computer-key_old").expect("an older one").top());
    assert!(stand_in.seen_at("GET", "kuvo/machines").is_empty());
    click(cx, "settings-computer-key_devbox");
    assert!(title(&workspace, cx).is_some());
    assert!(bounds(cx, "computer-head-name").is_some() && bounds(cx, "computer-page").is_some());
}

/// While the box's list can't be read, the computer this window shows is still there: the window
/// knows which it is.
#[gpui::test]
fn computers_keeps_this_one_while_the_list_cant_be_read(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.computers_readable(false);
    let (_workspace, cx) = open(cx, stand_in);
    click(cx, "column-settings");
    assert!(bounds(cx, "settings-computer-here").is_some());
    assert!(bounds(cx, "settings-computer-key_devbox").is_none());
    // Nothing is claimed of its reach, which only the list says: no dot.
    assert!(bounds(cx, "settings-computer-here-dot").is_none());
}


#[gpui::test]
fn a_box_alone_lists_itself(cx: &mut TestAppContext) {
    let (_workspace, cx) = open(cx, StandIn::empty(Replies::Never));
    click(cx, "column-settings");
    assert!(bounds(cx, "settings-computer-here").is_some());
    assert!(bounds(cx, "settings-computer-key_devbox").is_none());
}

#[gpui::test]
fn back_and_forward_go_where_the_window_has_been(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    let opened = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned));
    assert!(!workspace.read_with(cx, |workspace, _| workspace.can_go_back()));
    click(cx, "session-project-ses_signup");
    click(cx, "session-project-ses_dark");
    click(cx, "column-queue");
    click(cx, "column-settings");
    let settings = title(&workspace, cx);

    cx.simulate_keystrokes("secondary-[");
    assert_eq!((area(&workspace, cx), title(&workspace, cx).as_deref()), (Area::Queue, Some("Work Queue")));
    click(cx, "back");
    assert_eq!((area(&workspace, cx), opened(&workspace, cx).as_deref()), (Area::Sessions, Some("ses_dark")));
    // Back in the conversation still open, the keyboard is in it.
    cx.simulate_input("ok");
    let composer = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).composer().clone());
    assert_eq!(composer.read_with(cx, |composer, cx| composer.field().read(cx).text().to_owned()), "ok");
    click(cx, "back");
    assert_eq!(opened(&workspace, cx).as_deref(), Some("ses_signup"));
    cx.simulate_keystrokes("secondary-] secondary-] secondary-]");
    assert_eq!((area(&workspace, cx), title(&workspace, cx).as_deref()), (Area::Settings, settings.as_deref()));
    assert!(!workspace.read_with(cx, |workspace, _| workspace.can_go_forward()));

    // Going somewhere new drops what was ahead.
    click(cx, "back");
    cx.dispatch_action(kuvo::area::ShowBots);
    assert!(!workspace.read_with(cx, |workspace, _| workspace.can_go_forward()));
}

#[gpui::test]
fn the_rings_past_the_columns_room_open_above_more_and_each_opens_its_card(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    for ring in ["ring-0", "ring-1", "ring-2", "ring-3"] {
        assert!(bounds(cx, ring).is_some(), "{ring}");
    }
    assert!(bounds(cx, "ring-4").is_none(), "four at most");
    // "+2" opens the other two above it, beside each other, and stays where you were.
    let was = area(&workspace, cx);
    click(cx, "more-rings");
    assert_eq!(area(&workspace, cx), was, "no other area opens");
    let more = bounds(cx, "more-rings").unwrap();
    let (four, five) = (bounds(cx, "ring-4").expect("the fifth ring"), bounds(cx, "ring-5").expect("the sixth ring"));
    assert!(four.bottom() < more.top() && four.right() <= five.left() && bounds(cx, "ring-6").is_none());
    // Each opens its card, as one in the row does.
    cx.simulate_mouse_move(four.center(), None, Modifiers::default());
    cx.executor().advance_clock(kuvo::rings::CARD_DELAY);
    cx.run_until_parked();
    settle_entry_motion(cx);
    let card = bounds(cx, "ring-card").expect("the fifth ring's card");
    assert!(card.bottom() <= four.top() + px(0.5), "above it: {card:?} / {four:?}");
}

/// Two rings an account, as the box picks them (`rows[].rings`): its short window outside, its
/// long one inside; an account whose plan has one window, one ring.
#[gpui::test]
fn an_account_has_the_two_rings_the_box_says_or_the_one(cx: &mut TestAppContext) {
    let (_workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    assert!(bounds(cx, "ring-claude-Work-arc-0").is_some() && bounds(cx, "ring-claude-Work-arc-1").is_some());
    let (outer, inner) = (bounds(cx, "ring-claude-Work-arc-0").unwrap(), bounds(cx, "ring-claude-Work-arc-1").unwrap());
    assert!(inner.size.width < outer.size.width && outer.contains(&inner.center()), "the long window inside the short one");
    assert!(bounds(cx, "ring-claude-Work-arc-2").is_none(), "a model's own window is no ring");
    assert!(bounds(cx, "ring-copilot-arc-0").is_some() && bounds(cx, "ring-copilot-arc-1").is_none(), "one window, one ring");
}

/// A plan that ended (the box's `ended`: Grok Build said there's no active subscription) has no ring:
/// the next account takes its place.
#[gpui::test]
fn a_plan_that_ended_has_no_ring(cx: &mut TestAppContext) {
    let (_workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    let second = bounds(cx, "ring-1").expect("a second ring");
    let personal = bounds(cx, "ring-claude-Personal-arc-0").expect("Claude · Personal's ring, next after Claude · Work");
    assert!(second.contains(&personal.center()), "Grok Build's ended plan isn't drawn in its place");
}

/// The rings are this computer's: an account signed in only on another computer (its row's
/// `boxes` never `here`) has no ring here, and the next account takes its place.
#[gpui::test]
fn an_account_signed_in_only_elsewhere_has_no_ring_here(cx: &mut TestAppContext) {
    let (_workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    assert!(bounds(cx, "ring-zai-arc-0").is_none(), "Z.ai is signed in on mini-local only");
    let second = bounds(cx, "ring-1").expect("a second ring");
    let personal = bounds(cx, "ring-claude-Personal-arc-0").expect("Claude · Personal's ring");
    assert!(second.contains(&personal.center()), "the next account of this computer's takes its place");
}

/// Lets an entry motion (`animate_in`, 150 ms) run to its end, a frame at a time at 60 Hz, so a
/// card is measured where it settles and not where it starts.
fn settle_entry_motion(cx: &mut VisualTestContext) {
    for _ in 0..12 {
        cx.executor().advance_clock(std::time::Duration::from_micros(16_667));
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    }
}

/// Resting on a ring opens its card above it, whole in the smallest window. The rings beside it stay
/// in view. The card captures clicks, stays open as the pointer enters it, and closes when the
/// pointer leaves both the ring and card.
#[gpui::test]
fn a_rings_card_opens_above_it_and_takes_its_own_clicks(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_usage_sample(UsageSample::Cards);
    let (workspace, cx) = open(cx, stand_in);
    cx.simulate_resize(size(px(1000.), px(560.)));
    cx.run_until_parked();
    let (ring, beside) = (bounds(cx, "ring-0").unwrap(), bounds(cx, "ring-1").unwrap());
    cx.simulate_mouse_move(ring.center(), None, Modifiers::default());
    cx.run_until_parked();
    assert!(bounds(cx, "ring-card").is_none(), "not before the pointer rests");
    cx.executor().advance_clock(kuvo::rings::CARD_DELAY);
    cx.run_until_parked();
    settle_entry_motion(cx);
    let card = bounds(cx, "ring-card").expect("its card");
    assert!(card.bottom() <= ring.top() + px(0.5) && card.bottom() <= beside.top() + px(0.5), "above the rings: {card:?} over {ring:?}");
    assert!(card.top() >= px(0.) && card.left() >= px(0.), "whole in the window: {card:?}");

    // Onto the card: it stays open. A click on it reaches nothing under it.
    let queue = bounds(cx, "column-queue").unwrap();
    let inside = point(card.left() + px(24.), queue.center().y);
    assert!(card.contains(&inside) && queue.contains(&inside), "the Work Queue's row is under the card");
    cx.simulate_mouse_move(inside, None, Modifiers::default());
    cx.run_until_parked();
    assert!(bounds(cx, "ring-card").is_some(), "moving onto the card keeps it open");
    let before = area(&workspace, cx);
    cx.simulate_click(inside, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(area(&workspace, cx), before, "the click on the card didn't open what's under it");

    // Off both: it closes.
    cx.simulate_mouse_move(gpui::point(px(900.), px(300.)), None, Modifiers::default());
    cx.executor().advance_clock(kuvo::rings::CARD_GRACE);
    cx.run_until_parked();
    assert!(bounds(cx, "ring-card").is_none());
}

/// Across the gap between two rings, an open card moves to the next ring at once.
#[gpui::test]
fn an_open_card_follows_the_pointer_along_the_rings(cx: &mut TestAppContext) {
    let (_workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    let (first, second) = (bounds(cx, "ring-0").unwrap(), bounds(cx, "ring-1").unwrap());
    cx.simulate_mouse_move(first.center(), None, Modifiers::default());
    cx.executor().advance_clock(kuvo::rings::CARD_DELAY);
    cx.run_until_parked();
    assert!(bounds(cx, "ring-card").is_some());
    // Into the gap, then onto the next ring: no wait, the card above it.
    cx.simulate_mouse_move(gpui::point((first.right() + second.left()) / 2., first.center().y), None, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_mouse_move(second.center(), None, Modifiers::default());
    cx.run_until_parked();
    let card = bounds(cx, "ring-card").expect("the card, at once");
    // (The card's own padding, under what's seen of it, reaches the ring.)
    assert!(card.bottom() - kuvo_ui::theme::space::S2 <= second.top() + px(0.5) && card.left() <= second.left() && second.right() <= card.right(), "above the second ring: {card:?} {second:?}");
}

/// The coding agents restarting keep the rings' last readings, marked as updating, their card saying
/// why in the box's words; down, one ring says the box's sentence where they were, with its Try
/// Again, which brings them back.
#[gpui::test]
fn the_rings_keep_their_readings_while_the_agents_restart_and_say_why_while_down(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let rings = workspace.read_with(cx, |workspace, _| workspace.rings().clone());
    let read_again = |cx: &mut VisualTestContext| {
        rings.update(cx, |rings, cx| rings.read_at_once(cx));
        cx.run_until_parked();
    };
    let before = rings.read_with(cx, |rings, _| rings.accounts().map(<[_]>::to_vec)).expect("read");
    stand_in.agents_restarting();
    read_again(cx);
    assert_eq!(rings.read_with(cx, |rings, _| rings.accounts().map(<[_]>::to_vec)), Some(before.clone()), "the last readings stay");
    assert!(rings.read_with(cx, |rings, _| rings.updating()));
    assert!(bounds(cx, "ring-0").is_some() && bounds(cx, "rings-agents-down").is_none());
    let ring = bounds(cx, "ring-0").unwrap().center();
    cx.simulate_mouse_move(ring, None, Modifiers::default());
    cx.executor().advance_clock(kuvo::rings::CARD_DELAY);
    cx.run_until_parked();
    assert!(bounds(cx, "ring-card-updating").is_some(), "its card says why");
    cx.simulate_mouse_move(gpui::point(px(900.), px(300.)), None, Modifiers::default());
    cx.executor().advance_clock(kuvo::rings::CARD_GRACE);
    cx.run_until_parked();

    // Down: the box's sentence where the rings were, with Try Again.
    stand_in.agents_running(false);
    read_again(cx);
    assert!(bounds(cx, "ring-0").is_none());
    let down = bounds(cx, "rings-agents-down").expect("where the rings were");
    assert_eq!(rings.read_with(cx, |rings, _| rings.agents().map(|state| state.message.clone())).as_deref(), Some("The coding agents haven't started."));
    cx.simulate_mouse_move(down.center(), None, Modifiers::default());
    cx.executor().advance_clock(kuvo::rings::CARD_DELAY);
    cx.run_until_parked();
    assert!(bounds(cx, "rings-agents-words").is_some());
    click(cx, "rings-try-again");
    assert_eq!(stand_in.seen_at("POST", "kuvo/agents/start").len(), 1);
    // Running again: read again, the rings back.
    assert!(rings.read_with(cx, |rings, _| rings.agents().is_none()));
    assert_eq!(rings.read_with(cx, |rings, _| rings.accounts().map(<[_]>::to_vec)), Some(before));
    assert!(bounds(cx, "ring-0").is_some() && bounds(cx, "rings-agents-down").is_none());
}

#[gpui::test]
fn limits_events_show_claudes_first_reading_and_remove_its_ring_on_sign_out(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let stand_in = StandIn::at(Replies::Never, NOW);
    // Initially, Claude is signed in but the box has no reading yet.
    stand_in.set_usage_sample(UsageSample::UnmeasuredClaude);
    let client = BoxClient::new(stand_in.clone());
    let rings = cx.new(|cx| kuvo::rings::Rings::new(client, true, cx));
    let wait_for = |cx: &mut TestAppContext, matches: &dyn Fn(&[kuvo_box::areas::Account]) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            if rings.read_with(cx, |rings, _| rings.accounts().is_some_and(matches)) {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "the limits update should arrive without advancing the fallback clock");
            std::thread::yield_now();
        }
    };
    wait_for(cx, &|accounts| stand_in.seen_at("GET", "kuvo/agents/api/kuvo/limits/events").len() == 1
        && matches!(accounts, [claude] if claude.service == "claude" && claude.here() && claude.windows.is_empty()));

    stand_in.complete_usage_refresh(UsageSample::One);
    wait_for(cx, &|accounts| matches!(accounts, [claude] if claude.service == "claude" && claude.here()
        && claude.rings.short.as_ref().is_some_and(|ring| ring.used == 0.46)
        && claude.rings.long.as_ref().is_some_and(|ring| ring.used == 0.38)));

    stand_in.complete_usage_refresh(UsageSample::Stale);
    wait_for(cx, &|accounts| !accounts.iter().any(|account| account.service == "claude" && account.here()));
}

#[gpui::test]
fn with_no_account_an_empty_ring_opens_the_plans_to_sign_in_to(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::empty(Replies::Never));
    assert!(bounds(cx, "ring-0").is_none());
    let before = area(&workspace, cx);
    click(cx, "no-accounts");
    assert!(workspace.read_with(cx, |workspace, _| workspace.opening().is_some()), "the list of plans, over the app");
    assert_eq!(area(&workspace, cx), before, "what's under it stays");
}

#[gpui::test]
fn back_passes_over_a_session_gone_since(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "session-project-ses_signup");
    click(cx, "session-project-ses_webhook");
    cx.dispatch_action(kuvo::area::ShowBots);
    // The webhook session is archived elsewhere, and the list says so.
    stand_in.set_facts("ses_webhook", |facts| facts["archived"] = serde_json::json!(true));
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    click(cx, "back");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)), Some("ses_signup".into()));
    assert_eq!(area(&workspace, cx), Area::Sessions);
}

#[gpui::test]
fn a_held_older_box_shows_each_areas_title_and_one_quiet_line_with_what_moves_it_on(cx: &mut TestAppContext) {
    let stand_in = StandIn::held_older(Replies::Never);
    stand_in.own_update_waits("waiting", 1);
    let (held, detail) = kuvo::workspace::held_words(Some("This Mac"), true);
    stand_in.own_update_words(held, detail);
    let (workspace, cx) = open(cx, stand_in);
    workspace.update_in(cx, |workspace, _, cx| read_update_offers(workspace, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "update-chip").is_some());
    // Sessions: its title and one quiet line, in the gate's words, never a page of its own in the
    // middle, an empty list or a composer that takes nothing.
    assert!(bounds(cx, "area-quiet-title").is_some() && bounds(cx, "area-quiet-line").is_some());
    assert!(bounds(cx, "blocked-held").is_some());
    assert!(bounds(cx, "no-accounts").is_none());
    workspace.read_with(cx, |workspace, cx| {
        assert_eq!(workspace.held_notice(), Some(("This Mac’s Kuvo is older than this app".into(), "It can’t be used here until it’s updated.".into())));
        assert_eq!(workspace.lists(), &kuvo::workspace::Lists::Held);
        let blocked = workspace.blocked(cx).expect("the view");
        assert_eq!((blocked.title.as_str(), blocked.detail.as_str()), ("This Mac’s Kuvo is older than this app", "It can’t be used here until it’s updated."));
        // Never words without a way on: Update Now, here as everywhere.
        assert_eq!(blocked.action.as_ref().map(|(label, _)| label.as_str()), Some("Update Now"));
    });
    // (Beside its line, never under a page's middle.)
    let (line, action) = (bounds(cx, "area-quiet-line").unwrap(), bounds(cx, "blocked-action").expect("Update Now"));
    assert!(action.top() >= line.top() && action.bottom() <= line.bottom());
    for (shown, empty, name) in [(Area::Bots, "bots-empty", "Bots"), (Area::Queue, "queue-empty", "Work Queue")] {
        workspace.update_in(cx, |workspace, window, cx| workspace.show_area(shown, window, cx));
        cx.run_until_parked();
        assert!(bounds(cx, "update-chip").is_some());
        assert!(bounds(cx, "area-quiet-line").is_some(), "{name}: one quiet line");
        assert_eq!(title(&workspace, cx).as_deref(), Some(name), "its title");
        assert!(bounds(cx, empty).is_none(), "{name}: never opened empty");
        assert!(bounds(cx, "bots-empty").is_none() && bounds(cx, "column-foot").is_some(), "{name}: beside it no list drawn empty, and the way to the rest");
    }
    click(cx, "column-settings");
    assert!(bounds(cx, "blocked-held").is_none());
    assert!(bounds(cx, "row-editor").is_some(), "your own settings remain available");
}

/// This Mac's box reports an update offer that asks first. Update Now invokes the box's offer.
#[gpui::test]
fn update_now_on_a_held_mac_asks_its_own_box_to_update(cx: &mut TestAppContext) {
    let stand_in = StandIn::held_older(Replies::Never);
    stand_in.own_update_waits("waiting", 1);
    let (workspace, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, _, cx| read_update_offers(workspace, cx));
    cx.run_until_parked();
    click(cx, "blocked-action");
    assert!(stand_in.seen_at("POST", "kuvo/update").is_empty(), "asked first");
    click(cx, "update-confirm");
    assert_eq!(stand_in.seen_at("POST", "kuvo/update").len(), 1);
}

/// A box that lacks only features this app draws elsewhere (beta.30's bot states, on an earlier
/// Kuvo) is used as it is: no area is held, each draws what the box has, and its update is offered.
#[gpui::test]
fn a_box_behind_on_a_feature_is_used_as_it_is_with_its_update_offered(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_lacks(&["bots.state", "settings.vault", "work.background.items"]);
    stand_in.own_update_waits("waiting", 0);
    stand_in.own_update_words("This Mac’s Kuvo is older than this app".into(), kuvo::workspace::behind_words().into());
    let (workspace, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, _, cx| read_update_offers(workspace, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "blocked-held").is_none());
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.lists().clone()), kuvo::workspace::Lists::Ready);
    cx.dispatch_action(kuvo::area::ShowBots);
    assert!(bounds(cx, "blocked-held").is_none());
    assert!(bounds(cx, "held-area").is_none());
    assert!(bounds(cx, "bot-bot_mira").is_some(), "its bots, as it says them");
    let chip = workspace.read_with(cx, |workspace, _| workspace.update_chip()).expect("its update, offered");
    assert_eq!(chip.detail, kuvo::workspace::behind_words(), "never said to wait while it's in use");
    assert_eq!(chip.action.map(|action| action.label), Some("Update Now".into()));
    // It updates under the open window (its server new): read again, the chip gone.
    stand_in.set_lacks(&[]);
    stand_in.finish_own_update();
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.read_at_once(cx);
        read_update_offers(workspace, cx);
    });
    cx.run_until_parked();
    assert!(workspace.read_with(cx, |workspace, _| workspace.update_chip()).is_none());
    assert!(bounds(cx, "update-chip").is_none());
}

#[gpui::test]
fn a_held_machine_notice_names_the_machine_and_its_update_path(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::held_machine(Replies::Never));
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.held_notice()), Some((
        "build-linux’s Kuvo is older than this app".into(),
        "Kuvo on build-linux needs an update before it can be used here.".into(),
    )));
    assert!(bounds(cx, "update-chip").is_some());
}

#[gpui::test]
fn opening_the_gate_refreshes_the_area_already_on_screen(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_older(true);
    let (workspace, cx) = open(cx, stand_in.clone());
    assert!(bounds(cx, "held-area").is_some());
    assert!(bounds(cx, "bots-empty").is_none());
    stand_in.set_older(false);
    workspace.update_in(cx, |workspace, _, cx| {
        // A live session follower opens the gate and delivers Listing without connected().
        workspace.client().connect().unwrap();
        let mut listing = kuvo_box::Listing::new();
        listing.take(workspace.client().session_list(None).unwrap());
        workspace.take_list(kuvo_box::follow::ListUpdate::Listing(listing), cx);
    });
    cx.run_until_parked();
    assert!(bounds(cx, "update-chip").is_none());
    assert!(bounds(cx, "bot-bot_mira").is_some(), "the column's bots are read, whichever place is open");
    cx.dispatch_action(kuvo::area::ShowSessions);
    workspace.update_in(cx, |workspace, window, cx| {
        window.focus(&gpui::Focusable::focus_handle(workspace.landing().read(cx), cx), cx);
    });
    cx.simulate_input("ready");
    workspace.read_with(cx, |workspace, cx| {
        assert_eq!(workspace.landing().read(cx).field().read(cx).text(), "ready");
    });
}

#[gpui::test]
fn title_bar_button_and_command_b_hide_and_show_the_column(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    assert!(bounds(cx, "area-sidebar").is_some());
    assert!(bounds(cx, "computer-switcher").is_none(), "the title bar has no computer picker");
    click(cx, "toggle-sidebar");
    assert!(bounds(cx, "area-sidebar").is_none());
    cx.simulate_keystrokes("secondary-b");
    cx.run_until_parked();
    assert!(bounds(cx, "area-sidebar").is_some());
    cx.simulate_keystrokes("secondary-b");
    cx.run_until_parked();
    assert!(bounds(cx, "area-sidebar").is_none());
    click(cx, "toggle-sidebar");
    assert!(bounds(cx, "area-sidebar").is_some());
}

/// Search and + end the bar over the column where its rows end, the + as deep as pressed while its
/// menu is open; with the column hidden, Search stands by itself at the same size.
#[gpui::test]
fn search_and_new_end_where_the_rows_do(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    for delta in [0., -64.] {
        if delta != 0. { drag_sidebar(cx, delta) }
        let (search, new) = (bounds(cx, "open-search").unwrap(), bounds(cx, "new-menu").unwrap());
        assert_eq!((search.size, new.size), (gpui::size(px(32.), px(32.)), gpui::size(px(32.), px(32.))));
        assert_eq!((new.left() - search.right(), new.right()), (px(8.), bounds(cx, "area-sidebar").unwrap().right() - px(9.)));
        assert_eq!(search.center().y, bounds(cx, "toggle-sidebar").unwrap().center().y);
    }
    click(cx, "new-menu");
    assert!(bounds(cx, "menu").is_some());
    assert_eq!(bounds(cx, "new-menu").unwrap().size.width, px(32.));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    click(cx, "toggle-sidebar");
    assert_eq!(bounds(cx, "open-search").unwrap().size.width, px(32.));
    assert!(bounds(cx, "new-menu").is_none());
}

/// The column and its button are on every page, and the button hides and shows it there. Search and +
/// go with it to the page's side of the bar, never away.
#[gpui::test]
fn the_column_and_its_button_are_on_every_page(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    for shown in Area::ALL {
        workspace.update_in(cx, |workspace, window, cx| workspace.show_area(shown, window, cx));
        cx.run_until_parked();
        let at = area(&workspace, cx);
        assert_eq!(at, shown);
        let column = bounds(cx, "area-sidebar").unwrap_or_else(|| panic!("{at:?} has the column"));
        assert!(bounds(cx, "open-search").unwrap().right() <= column.right() && bounds(cx, "new-menu").unwrap().right() <= column.right(), "{at:?}");
        assert_eq!(bounds(cx, "leave-settings").is_some(), at == Area::Settings, "{at:?}");
        click(cx, "toggle-sidebar");
        assert!(bounds(cx, "area-sidebar").is_none(), "the button hides it on {at:?}");
        assert!(bounds(cx, "open-search").is_some(), "the search stays on {at:?}");
        click(cx, "toggle-sidebar");
        assert!(bounds(cx, "area-sidebar").is_some(), "and shows it again on {at:?}");
    }
}

/// Over the column: the toggle by the window's buttons, Search and + at the column's end. Over the
/// page: back and forward, a thin divider, the title. With the column hidden all of it is one row,
/// in the same order, without +.
#[gpui::test]
fn the_title_bar_has_the_columns_buttons_over_it_and_the_pages_beside(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    click(cx, "column-queue");
    assert!(bounds(cx, "new-session").is_none(), "New Session is in the menu + opens");
    let order = |cx: &mut gpui::VisualTestContext, names: &[&str]| {
        let all: Vec<_> = names.iter().map(|name| bounds(cx, name).unwrap_or_else(|| panic!("{name} is drawn"))).collect();
        for pair in all.windows(2) {
            assert!(pair[0].right() <= pair[1].left(), "left to right: {pair:?}");
        }
        all
    };
    let shown = order(cx, &["toggle-sidebar", "open-search", "new-menu", "back", "forward", "title-bar-divider", "window-title"]);
    let divider = shown[5];
    assert!(divider.size.width <= px(2.) && divider.size.height < px(kuvo::title_bar::HEIGHT) / 2., "thin and short: {divider:?}");
    let (column, bar) = (bounds(cx, "area-sidebar").unwrap(), bounds(cx, "title-bar-column").unwrap());
    assert_eq!(bar.right(), column.right(), "the bar's column ends where the column does");
    assert!(shown[2].right() <= column.right() && shown[3].left() >= column.right(), "{shown:?}");
    assert!(shown[1].left() - shown[0].right() > px(40.), "search and + stand apart from the toggle: {shown:?}");
    click(cx, "toggle-sidebar");
    let hidden = order(cx, &["toggle-sidebar", "open-search", "back", "forward", "title-bar-divider", "window-title"]);
    assert!(hidden[4].left() - hidden[3].right() <= px(16.), "the divider stays with the group");
}

/// In full screen macOS hides the window's buttons: the toggle starts at the column's own inset, over
/// the strip's middle once it's dragged narrow, and gives the room back in a window.
#[gpui::test]
fn the_toggle_takes_the_window_buttons_room_in_full_screen(cx: &mut TestAppContext) {
    use kuvo::chrome::Frame;
    let (_, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    let toggle = |cx: &mut VisualTestContext, frame: Frame| {
        cx.update(|window, cx| { cx.set_global(frame); window.refresh(); });
        cx.run_until_parked();
        bounds(cx, "toggle-sidebar").unwrap()
    };
    let switch = |cx: &mut VisualTestContext| cx.update(|window, _| window.toggle_fullscreen());
    let windows = Frame::Windows { maximized: false };
    let there = toggle(cx, windows);
    let in_window = toggle(cx, Frame::Mac).left();
    assert_eq!(in_window, px(kuvo::title_bar::LIGHTS));
    switch(cx);
    let inset = px(8.);
    assert_eq!(toggle(cx, Frame::Mac).left(), inset);
    assert_eq!(bounds(cx, "title-bar-column").unwrap().right(), bounds(cx, "area-sidebar").unwrap().right());
    assert_eq!(toggle(cx, windows), there, "Windows' stays where it was");
    click(cx, "toggle-sidebar");
    assert_eq!(toggle(cx, Frame::Mac).left(), inset, "the column hidden");
    cx.update(|_, cx| kuvo::yours::change(kuvo::yours::Change::SidebarWidth(kuvo::sidebar::COMPACT_WIDTH), cx));
    click(cx, "toggle-sidebar");
    let strip = bounds(cx, "area-sidebar").unwrap();
    assert_eq!(strip.size.width, px(kuvo::sidebar::COMPACT_WIDTH));
    assert_eq!(toggle(cx, Frame::Mac).center().x, strip.center().x, "over the strip's middle");
    assert!(bounds(cx, "back").unwrap().left() >= strip.right());
    switch(cx);
    assert_eq!(toggle(cx, Frame::Mac).left(), in_window);
}

fn drag_sidebar(cx: &mut VisualTestContext, delta: f32) {
    let from = bounds(cx, "sidebar-edge").unwrap().center();
    let to = point(from.x + px(delta), from.y);
    let modifiers = Modifiers::default();
    cx.simulate_mouse_down(from, MouseButton::Left, modifiers);
    cx.simulate_mouse_move(to, Some(MouseButton::Left), modifiers);
    cx.simulate_mouse_up(to, MouseButton::Left, modifiers);
    cx.run_until_parked();
}

fn resizable_sidebar_width(cx: &mut VisualTestContext) -> Pixels {
    let sidebar = bounds(cx, "area-sidebar").unwrap();
    let toggle = bounds(cx, "toggle-sidebar").unwrap();
    if sidebar.size.width == px(64.) {
        assert!(bounds(cx, "back").unwrap().left() >= toggle.right(), "one row over the page, dragged narrow");
        assert!(bounds(cx, "open-search").unwrap().right() <= sidebar.right(), "the search is on top of the strip");
    } else {
        assert_eq!(bounds(cx, "title-bar-column").unwrap().right(), sidebar.right(), "the bar's column shares the column's edge");
        for name in ["toggle-sidebar", "open-search", "new-menu"] {
            assert!(bounds(cx, name).unwrap().right() <= sidebar.right(), "{name} fits");
        }
        assert!(bounds(cx, "back").unwrap().left() >= sidebar.right());
    }
    sidebar.size.width
}

#[gpui::test]
fn resizable_sidebar_keeps_a_long_computer_name_inside_the_header(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let name = "WWWWW Engineering Workstation East Coast";
    assert_eq!(name.chars().count(), 40);
    stand_in.set_elsewhere(true);
    stand_in.set_computer_name(name);
    let (workspace, cx) = open(cx, stand_in);
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.box_name().to_string()), name);
    click(cx, "column-queue");
    assert_eq!(resizable_sidebar_width(cx), px(280.));
    drag_sidebar(cx, 150.);
    assert_eq!(resizable_sidebar_width(cx), px(430.));
}

#[gpui::test]
fn resizable_sidebar_switches_to_avatars_below_the_threshold(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_bot_now("bot_mira", serde_json::json!({ "working": 1, "asking": 0, "state": "working", "since": NOW }));
    let (workspace, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    drag_sidebar(cx, -64.);
    assert_eq!(resizable_sidebar_width(cx), px(216.));
    assert!(bounds(cx, "bot-bot_mira").is_some());
    drag_sidebar(cx, -1.);
    assert_eq!(resizable_sidebar_width(cx), px(64.));
    assert!(bounds(cx, "bot-bot_mira").is_none());
    assert!(bounds(cx, "session-project-ses_signup").is_none(), "sessions have no face to show");
    assert!(bounds(cx, "bot-avatar-at-work").is_some());
    assert!(bounds(cx, "bot-avatar-needs-you").is_some());
    // The compact sidebar keeps group chats below the bots, in tiles like theirs, marked as they are.
    let group = bounds(cx, "bot-avatar-group_chat:group_chat_grplaunch:keyA").expect("compact group chat");
    assert_eq!(group.size.width, px(48.));
    assert!(bounds(cx, "group-group_chat_grplaunch-at-work").is_some());
    assert!(bounds(cx, "group-group_chat_grplaunch-when-12m").is_none());
    let mira = bounds(cx, "bot-avatar-bot:bot_mira").unwrap();
    let inbox = bounds(cx, "bot-avatar-bot:bot_inbox").unwrap();
    assert_eq!(mira.size.width, px(48.));
    assert!(inbox.top() > mira.bottom());
    drag_sidebar(cx, -45.);
    assert_eq!(resizable_sidebar_width(cx), px(64.));
    click(cx, "bot-avatar-bot:bot_mira");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Mira"));
    cx.simulate_keystrokes("secondary-b");
    cx.run_until_parked();
    assert!(bounds(cx, "area-sidebar").is_none());
    cx.simulate_keystrokes("secondary-b");
    cx.run_until_parked();
    assert_eq!(resizable_sidebar_width(cx), px(64.));
    drag_sidebar(cx, 152.);
    assert_eq!(resizable_sidebar_width(cx), px(216.));
    assert!(bounds(cx, "bot-bot_mira").is_some());
}

#[gpui::test]
fn resizable_sessions_sidebar_fits_rows_and_times_inside_sidebar_width(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_facts("ses_dark", |facts| {
        facts["title"] = serde_json::json!("Fix the sign-up form wiping on a taken email when the previous invitation has expired");
    });
    let (_, cx) = open(cx, stand_in);
    for (delta, expected) in [(-64., px(216.)), (144., px(360.))] {
        drag_sidebar(cx, delta);
        assert_eq!(resizable_sidebar_width(cx), expected);
        let sidebar = bounds(cx, "area-sidebar").unwrap();
        let search = bounds(cx, "open-search").unwrap();
        let row = bounds(cx, "session-project-ses_dark").unwrap();
        let when = bounds(cx, "session-when-project-ses_dark").unwrap();
        assert!(search.right() <= sidebar.right(), "search fits in sidebar: {search:?} / {sidebar:?}");
        assert!(row.right() <= sidebar.right(), "nested project row fits in sidebar: {row:?} / {sidebar:?}");
        assert!(when.right() <= sidebar.right(), "time label stays inside sidebar: {when:?} / {sidebar:?}");
        assert!(when.right() >= sidebar.right() - px(24.), "time label stays right-aligned: {when:?} / {sidebar:?}");
    }
}

#[gpui::test]
fn resizable_sidebar_search_opens_bots_and_sessions_without_expanding(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_facts("ses_signup", |facts| {
        facts["bot"] = serde_json::json!("bot_mira");
        facts["title"] = serde_json::json!("Fix the sign-up form wiping on a taken email when the previous invitation has expired");
    });
    let (workspace, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    drag_sidebar(cx, -200.);
    click(cx, "open-search");
    assert!(bounds(cx, "search").is_some());
    assert_eq!(resizable_sidebar_width(cx), px(64.));

    cx.simulate_input("in");
    assert!(bounds(cx, "search-bots/bot:bot_inbox").is_some());
    assert!(bounds(cx, "search-sessions/ses_signup").is_some());
    assert!(bounds(cx, "search-mark-ses_signup-claude").is_some(), "its agent's mark, not the bot's face");
    cx.simulate_keystrokes("escape");
    assert!(bounds(cx, "search").is_none());
    assert_eq!(area(&workspace, cx), Area::Bots);
    assert_eq!(resizable_sidebar_width(cx), px(64.));

    click(cx, "open-search");
    cx.simulate_input("inbox helper");
    cx.simulate_keystrokes("enter");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Inbox Helper"));
    assert!(bounds(cx, "search").is_none());
    assert_eq!(resizable_sidebar_width(cx), px(64.));

    click(cx, "open-search");
    cx.simulate_input("redis");
    click(cx, "search-said/ses_limits");
    assert_eq!(area(&workspace, cx), Area::Sessions);
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)).as_deref(), Some("ses_limits"));
    assert!(bounds(cx, "search").is_none());
    assert_eq!(resizable_sidebar_width(cx), px(64.));
    assert!(bounds(cx, "open-search").is_some());

    click(cx, "open-search");
    cx.simulate_input("zzzz");
    assert!(bounds(cx, "search-nothing").is_some());
    cx.simulate_keystrokes("enter");
    assert!(bounds(cx, "search").is_some());
}

#[gpui::test]
fn resizable_sidebar_saves_width_on_this_device_and_double_click_resets_it(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join(kuvo::yours::FILE);
    cx.update(|cx| kuvo::yours::init(Some(path.clone()), cx));
    let (_, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    drag_sidebar(cx, 400.);
    assert_eq!(resizable_sidebar_width(cx), px(440.));
    assert_eq!(kuvo::yours::Store::read(Some(path.clone())).now().sidebar_width, Some(440.));
    cx.simulate_resize(size(px(780.), px(TALL)));
    cx.run_until_parked();
    assert_eq!(resizable_sidebar_width(cx), px(420.), "the conversation keeps its 360");
    cx.simulate_resize(size(px(1200.), px(TALL)));
    cx.run_until_parked();
    assert_eq!(resizable_sidebar_width(cx), px(440.));

    let position = bounds(cx, "sidebar-edge").unwrap().center();
    let modifiers = Modifiers::default();
    let button = MouseButton::Left;
    cx.simulate_event(MouseDownEvent { button, position, modifiers, click_count: 2, first_mouse: false });
    cx.simulate_event(MouseUpEvent { button, position, modifiers, click_count: 2 });
    cx.run_until_parked();
    assert_eq!(resizable_sidebar_width(cx), px(280.));
    assert_eq!(kuvo::yours::Store::read(Some(path)).now().sidebar_width, Some(280.));
}

#[gpui::test]
fn resizable_sidebar_handles_one_bot_and_a_computer_going_away(cx: &mut TestAppContext) {
    let stand_in = StandIn::empty(Replies::Never);
    stand_in.set_elsewhere(true);
    stand_in.set_computer_name("Only Box");
    stand_in.add_bot("solo", "One Bot with a Very Long Name", serde_json::json!({
        "color": "mint", "shape": "round", "face": "calm",
    }));
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    drag_sidebar(cx, -200.);
    assert_eq!(resizable_sidebar_width(cx), px(64.));
    click(cx, "bot-avatar-bot:solo");
    assert_eq!(title(&workspace, cx).as_deref(), Some("One Bot with a Very Long Name"));

    // Its computer goes away: its bots stay as last read, never a page of its own instead.
    stand_in.set_down(true);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(bounds(cx, "blocked-unreached").is_none() && bounds(cx, "held-area").is_none());
    assert!(bounds(cx, "bot-avatar-bot:solo").is_some(), "its rows as last read");
}

#[gpui::test]
fn the_search_stays_when_the_sidebar_is_folded(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    cx.dispatch_action(kuvo::area::ShowBots);
    drag_sidebar(cx, -210.);
    click(cx, "open-search");
    cx.simulate_input("Mira");
    cx.simulate_keystrokes("secondary-b");
    assert!(bounds(cx, "area-sidebar").is_none());
    assert!(bounds(cx, "search-bots/bot:bot_mira").is_some(), "it's the window's, not the sidebar's");
    cx.simulate_keystrokes("escape");
    assert!(bounds(cx, "search").is_none());
}

#[gpui::test]
fn the_keyboard_goes_back_to_the_message_as_the_search_closes_also_with_the_sidebar_folded(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "bot-bot_mira");
    if bounds(cx, "bot-chat").is_some() {
        click(cx, "bot-chat");
    }
    drag_sidebar(cx, -210.);
    let composer = workspace.read_with(cx, |workspace, cx| workspace.bot_chat().unwrap().1.read(cx).composer().clone());
    cx.update(|window, cx| {
        let field = composer.read(cx).field().focus_handle(cx);
        window.focus(&field, cx);
    });
    cx.simulate_input("How did ");
    cx.simulate_keystrokes("secondary-k");
    assert!(bounds(cx, "search").is_some());
    cx.simulate_keystrokes("secondary-b escape");
    assert!(bounds(cx, "area-sidebar").is_none() && bounds(cx, "search").is_none());
    cx.simulate_input("it go?");
    assert_eq!(composer.read_with(cx, |composer, cx| composer.field().read(cx).text().to_owned()), "How did it go?");
}

#[gpui::test]
fn the_compact_sidebar_keeps_its_bots_when_their_computer_goes_away(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    drag_sidebar(cx, -210.);
    assert!(bounds(cx, "bot-avatar-bot:bot_mira").is_some());
    stand_in.set_down(true);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    // Its rows as last read, and the search over them still opens: no page of its own instead.
    assert!(bounds(cx, "blocked-unreached").is_none());
    assert!(bounds(cx, "bot-avatar-bot:bot_mira").is_some());
    click(cx, "open-search");
    cx.simulate_input("Mira");
    cx.run_until_parked();
    assert!(bounds(cx, "search").is_some());
    assert_eq!(area(&workspace, cx), Area::Bots);
}

#[gpui::test]
fn the_keyboard_opens_the_search_with_the_strip_hidden(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    cx.dispatch_action(kuvo::area::ShowBots);
    drag_sidebar(cx, -210.);
    click(cx, "open-search");
    cx.simulate_input("redis");
    click(cx, "search-said/ses_limits");
    cx.simulate_keystrokes("secondary-b");
    assert!(bounds(cx, "area-sidebar").is_none());
    cx.simulate_keystrokes("secondary-k");
    cx.simulate_input("Mira");
    assert!(bounds(cx, "search").is_some());
    assert!(bounds(cx, "search-bots/bot:bot_mira").is_some());
    assert!(bounds(cx, "search-bots/bot:bot_inbox").is_none());
    assert!(bounds(cx, "area-sidebar").is_none(), "searching doesn't bring the column back");
}

#[gpui::test]
fn compact_sidebar_width_leaves_room_for_the_conversation_with_both_panes(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    click(cx, "session-project-ses_signup");
    drag_sidebar(cx, 400.);
    click(cx, "toggle-panel");
    // (Narrow enough that the sidebar gives way for the panel to stay beside the conversation; a
    // window narrower still shows the panel as a sheet over it.)
    cx.simulate_resize(size(px(1000.), px(TALL)));
    cx.run_until_parked();
    assert!(bounds(cx, "area-sidebar").is_some());
    assert!(bounds(cx, "panel-edge").is_some());
    assert!(resizable_sidebar_width(cx) < px(440.), "the sidebar gives way");
    // (But for the panel's hairline.)
    assert!(bounds(cx, "workspace-content").unwrap().size.width >= px(359.));
    drag_sidebar(cx, 100.);
    assert!(bounds(cx, "workspace-content").unwrap().size.width >= px(359.));
    cx.simulate_resize(size(px(1400.), px(TALL)));
    cx.run_until_parked();
    assert_eq!(resizable_sidebar_width(cx), px(440.));
}

#[gpui::test]
fn compact_sidebar_selection_follows_the_open_sessions_bot(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_facts("ses_signup", |facts| facts["bot"] = serde_json::json!("bot_inbox"));
    let (_, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    drag_sidebar(cx, -210.);
    click(cx, "bot-avatar-bot:bot_mira");
    assert!(bounds(cx, "bot-avatar-bot:bot_mira-selected").is_some());
    click(cx, "open-search");
    cx.simulate_input("sign-up");
    click(cx, "search-sessions/ses_signup");
    assert!(bounds(cx, "bot-avatar-bot:bot_inbox-selected").is_some());
    assert!(bounds(cx, "bot-avatar-bot:bot_mira-selected").is_none());
    click(cx, "open-search");
    cx.simulate_input("redis");
    click(cx, "search-said/ses_limits");
    assert!(bounds(cx, "bot-avatar-bot:bot_mira-selected").is_none());
    assert!(bounds(cx, "bot-avatar-bot:bot_inbox-selected").is_none());
}

#[gpui::test]
fn compact_sidebar_has_the_same_local_and_remote_reply_on_hover(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_bot_reply("bot_release", "All checks passed.");
    stand_in.set_bot_reply("bot_wren", "The backup finished.");
    let (_, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    drag_sidebar(cx, -210.);
    for (row, title, words) in [
        ("bot:bot_release", "Release Captain · This Mac".to_owned(), "All checks passed."),
        ("elsewhere:bot_wren", "Wren · lab".to_owned(), "The backup finished."),
    ] {
        let avatar = bounds(cx, &format!("bot-avatar-{row}")).unwrap();
        cx.simulate_mouse_move(avatar.center(), None, Modifiers::default());
        cx.run_until_parked();
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        assert!(bounds(cx, &format!("tooltip-{title}")).is_some(), "{title}");
        assert!(bounds(cx, &format!("tooltip-detail-{words}")).is_some(), "{words}");
    }
}

/// The lower right corner of a face in the narrow sidebar, where its mark is cut out of it.
fn at_the_corner(mark: gpui::Bounds<gpui::Pixels>, face: gpui::Bounds<gpui::Pixels>) -> bool {
    mark.left() > face.center().x && mark.top() > face.center().y && mark.right() <= face.right() + px(4.) && mark.bottom() <= face.bottom() + px(4.)
}

#[gpui::test]
fn compact_sidebar_shows_a_scheduled_wake_badge_and_tooltip(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_bot_now("bot_mira", serde_json::json!({"working":0,"asking":0,"state":"idle"}));
    stand_in.set_bot_wakes("bot_mira", vec![serde_json::json!({
        "id": "at-build", "due": NOW / 1000. + 180., "summary": "Check the build", "cancelKey": "build",
    })], vec![]);
    let (_, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    drag_sidebar(cx, -210.);

    let avatar = bounds(cx, "bot-avatar-bot:bot_mira").unwrap();
    let face = bounds(cx, "bot-avatar-face-bot:bot_mira").unwrap();
    let badge = bounds(cx, "bot-avatar-wake").unwrap();
    assert!(avatar.contains(&badge.center()));
    assert!(at_the_corner(badge, face), "the mark sits at the face's corner");
    cx.simulate_mouse_move(avatar.center(), None, Modifiers::default());
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(bounds(cx, "tooltip-detail-Wakes in 3m. Looks after the website").is_some());
}

#[gpui::test]
fn compact_sidebar_marks_remote_bot_changes(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.refuse_bot_edit("bot_wren", "lab", "The change was declined.");
    let (_, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);

    // Full rows: offline Scout (with a waiting change) shows Offline, online Wren (refused) shows ChangeRefused.
    let scout_row_face = bounds(cx, "bot-bot_scout-avatar").unwrap();
    let wren_row_face = bounds(cx, "bot-bot_wren-avatar").unwrap();
    let row_offline = bounds(cx, "bot-avatar-offline").unwrap();
    let row_refused = bounds(cx, "bot-avatar-change-refused").unwrap();
    assert!(row_offline.left() >= scout_row_face.right()
        && row_offline.center().y >= scout_row_face.top()
        && row_offline.center().y <= scout_row_face.bottom(),
        "full row should show offline mark for offline Scout");
    assert!(row_refused.left() >= wren_row_face.right()
        && row_refused.center().y >= wren_row_face.top()
        && row_refused.center().y <= wren_row_face.bottom(),
        "full row should show refused mark for online Wren");
    assert!(bounds(cx, "bot-avatar-change-waiting").is_none());

    // Compact strip must show the exact same marks at the corner of each face (never NeedsYou for Scout).
    drag_sidebar(cx, -210.);
    let scout_avatar = bounds(cx, "bot-avatar-elsewhere:bot_scout").unwrap();
    let scout_face = bounds(cx, "bot-avatar-face-elsewhere:bot_scout").unwrap();
    let wren_avatar = bounds(cx, "bot-avatar-elsewhere:bot_wren").unwrap();
    let wren_face = bounds(cx, "bot-avatar-face-elsewhere:bot_wren").unwrap();
    let compact_offline = bounds(cx, "bot-avatar-offline").unwrap();
    let compact_refused = bounds(cx, "bot-avatar-change-refused").unwrap();
    assert!(scout_avatar.contains(&compact_offline.center()));
    assert!(at_the_corner(compact_offline, scout_face), "the offline mark sits at the corner of Scout's face");
    assert!(wren_avatar.contains(&compact_refused.center()));
    assert!(at_the_corner(compact_refused, wren_face), "the refused mark sits at the corner of Wren's face");
    assert!(bounds(cx, "bot-avatar-change-waiting").is_none());
    // NeedsYou mark must not appear on Scout's tile.
    let needs_you = bounds(cx, "bot-avatar-needs-you").unwrap();
    assert!(!scout_avatar.contains(&needs_you.center()), "offline Scout must not reuse the NeedsYou blue dot");

    // Hovering Scout still tells the user it is waiting for studio-mini.
    cx.simulate_mouse_move(scout_avatar.center(), None, Modifiers::default());
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(bounds(cx, "tooltip-Scout · studio-mini").is_some() && bounds(cx, "tooltip-detail-Waiting for studio-mini").is_some());
}

/// One of Help's entries: ⋯, then Help, then it.
fn pick_in_help(cx: &mut VisualTestContext, entry: &str) {
    click(cx, "column-more");
    click(cx, "menu-item-Help");
    click(cx, &format!("menu-item-{entry}"));
}

fn open_feedback(cx: &mut VisualTestContext) {
    pick_in_help(cx, "Send Feedback");
    assert!(bounds(cx, "feedback-form").is_some());
}

#[gpui::test]
fn feedback_from_help_waits_for_ten_characters_then_sends(cx: &mut TestAppContext) {
    let stand = StandIn::at(Replies::Never, NOW);
    let (_workspace, cx) = open(cx, stand.clone());
    open_feedback(cx);
    click(cx, "feedback-send");
    assert!(bounds(cx, "feedback-form").is_some());
    cx.simulate_input("123456789");
    cx.simulate_keystrokes("secondary-enter");
    assert!(bounds(cx, "feedback-form").is_some());
    assert!(feedback_sends(&stand).is_empty());
    cx.simulate_input("0");
    cx.run_until_parked();
    click(cx, "feedback-send");
    assert_eq!(feedback_sends(&stand), [with_details("1234567890")]);
    assert!(bounds(cx, "feedback-sent").is_some());
    click(cx, "feedback-done");
    assert!(bounds(cx, "feedback-sent").is_none());
}

/// A draft that couldn't be read: the sheet keeps its name and its place, with one way out and one
/// to try again, and becomes the form once it's read.
#[gpui::test]
fn a_feedback_draft_that_couldnt_be_read_keeps_its_sheet_and_is_read_again(cx: &mut TestAppContext) {
    let stand = StandIn::at(Replies::Never, NOW);
    stand.feedback_unread(true);
    let (_workspace, cx) = open(cx, stand.clone());
    pick_in_help(cx, "Send Feedback");
    let failed = bounds(cx, "feedback-unavailable").expect("the sheet");
    assert!(bounds(cx, "feedback-load-error-words").is_some());
    assert!(bounds(cx, "feedback-x").is_none() && bounds(cx, "feedback-close").is_some());
    click(cx, "feedback-load-error-retry");
    assert!(bounds(cx, "feedback-unavailable").is_some(), "still not read");
    stand.feedback_unread(false);
    click(cx, "feedback-load-error-retry");
    let form = bounds(cx, "feedback-form").expect("the form");
    assert_eq!(form, failed, "nothing moves");
}

/// A message as it's sent: Kuvo's version and the system always go along.
fn with_details(message: &str) -> serde_json::Value {
    serde_json::json!({"message": message, "environment": {"version": "0.8.0", "os": "macOS"}})
}

/// The version can't be read: the message goes without it. A draft kept without it by an earlier
/// Kuvo goes with it, and opening one writes nothing.
#[gpui::test]
fn feedback_goes_also_while_kuvos_version_cant_be_read(cx: &mut TestAppContext) {
    let stand = StandIn::at(Replies::Never, NOW);
    stand.feedback_kept("Keep the sidebar open");
    stand.feedback_versionless(true);
    let (_workspace, cx) = open(cx, stand.clone());
    open_feedback(cx);
    let unread = bounds(cx, "feedback-form").unwrap();
    click(cx, "feedback-close");
    stand.feedback_versionless(false);
    open_feedback(cx);
    assert_eq!(bounds(cx, "feedback-form").unwrap(), unread, "nothing moves");
    assert!(stand.seen_at("POST", "kuvo/feedback").is_empty(), "opening it writes nothing");
    click(cx, "feedback-send");
    stand.feedback_kept("Keep the sidebar open");
    stand.feedback_versionless(true);
    click(cx, "feedback-done");
    open_feedback(cx);
    click(cx, "feedback-send");
    assert!(bounds(cx, "feedback-sent").is_some());
    assert_eq!(feedback_sends(&stand), [with_details("Keep the sidebar open"), serde_json::json!({"message": "Keep the sidebar open"})]);
}

fn feedback_sends(stand: &StandIn) -> Vec<serde_json::Value> {
    stand.seen_at("POST", "kuvo/feedback").into_iter()
        .filter_map(|call| call.body.filter(|body| body["send"] == true))
        .map(|body| body["draft"].clone()).collect()
}

#[gpui::test]
fn feedback_offline_keeps_the_draft_and_retries_only_on_request(cx: &mut TestAppContext) {
    let stand = StandIn::at(Replies::Never, NOW);
    stand.feedback_offline(true);
    let (_workspace, cx) = open(cx, stand.clone());
    open_feedback(cx);
    let message = "Keep the sidebar open";
    cx.simulate_input(message);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(bounds(cx, "feedback-form").is_none());
    open_feedback(cx);
    assert!(feedback_sends(&stand).is_empty());
    cx.simulate_keystrokes("ctrl-enter");
    cx.run_until_parked();
    assert!(bounds(cx, "feedback-retry").is_some());
    click(cx, "feedback-copy");
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some(message));
    click(cx, "feedback-close");
    stand.feedback_offline(false);
    open_feedback(cx);
    assert_eq!(feedback_sends(&stand), [with_details(message)]);
    click(cx, "feedback-retry");
    assert!(bounds(cx, "feedback-sent").is_some());
    assert_eq!(feedback_sends(&stand), vec![with_details(message); 2]);
    let attempts: Vec<_> = stand.seen_at("POST", "kuvo/feedback").into_iter()
        .filter_map(|call| call.body?.get("attempt").cloned())
        .collect();
    assert_eq!(attempts.len(), 2);
    assert!(attempts[0].is_string());
    assert_eq!(attempts[0], attempts[1]);
    click(cx, "feedback-done");
    open_feedback(cx);
    cx.simulate_keystrokes("secondary-enter");
    cx.run_until_parked();
    assert_eq!(feedback_sends(&stand).len(), 2);
}

#[gpui::test]
fn feedback_checks_the_reply_address_before_it_sends(cx: &mut TestAppContext) {
    let stand = StandIn::at(Replies::Never, NOW);
    let (_workspace, cx) = open(cx, stand.clone());
    open_feedback(cx);
    cx.simulate_input("Share this idea");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("sam");
    cx.simulate_keystrokes("secondary-enter");
    cx.run_until_parked();
    assert!(feedback_sends(&stand).is_empty());
    cx.simulate_input("@example.test");
    cx.simulate_keystrokes("secondary-enter");
    cx.run_until_parked();
    assert_eq!(feedback_sends(&stand), [serde_json::json!({
        "message":"Share this idea", "replyEmail":"sam@example.test", "environment":{"version":"0.8.0", "os":"macOS"}
    })]);
    assert!(bounds(cx, "feedback-sent").is_some());
}

#[gpui::test]
fn feedback_and_public_issues_are_separate_help_actions(cx: &mut TestAppContext) {
    let stand = StandIn::at(Replies::Never, NOW);
    let (_workspace, cx) = open(cx, stand.clone());
    open_feedback(cx);
    cx.simulate_input("Private feedback");
    cx.run_until_parked();
    assert!(cx.opened_url().is_none());
    click(cx, "feedback-close");
    pick_in_help(cx, "Report an Issue on GitHub");
    let url = cx.opened_url().unwrap();
    assert!(url.contains("/issues/new?template=feedback.yml"));
    assert!(!url.contains("Private"));
    assert!(feedback_sends(&stand).is_empty());
}
