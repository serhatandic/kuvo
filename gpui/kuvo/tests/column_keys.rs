//! The column with the keyboard alone, and what it does once you've gone elsewhere: Tab reaches its
//! list and goes on, only the row the keyboard is on takes the session keys, what couldn't be done
//! is said in sight, and Settings gives you back a place that's still there. Against the stand-in
//! box.

use gpui::{Bounds, Entity, Focusable as _, KeyUpEvent, Keystroke, Modifiers, Pixels, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px, size};
use kuvo::area::Area;
use kuvo::bots::BotsEvent;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn, tall: f32) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(tall)));
    workspace.update_in(cx, |workspace, window, cx| {
        window.activate_window();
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

fn press(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(keys);
    // (What has the keyboard is pressed as the key comes up.)
    if keys.ends_with("enter") {
        cx.simulate_event(KeyUpEvent { keystroke: Keystroke::parse("enter").unwrap() });
    }
    cx.run_until_parked();
}

fn walked(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, _| workspace.walked().map(str::to_owned))
}

fn opened(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned))
}

fn area(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Area {
    workspace.read_with(cx, |workspace, _| workspace.area())
}

/// Whether the keyboard is on the bot or group chat `key`'s row.
fn on_bot(cx: &mut VisualTestContext, key: &str) -> bool {
    cx.update(|window, cx| kuvo::bot_face::focus_of(key, cx).is_focused(window))
}

/// Down to the row `key`, from wherever the keyboard is in the column.
fn walk_to(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, key: &str) {
    workspace.update_in(cx, |workspace, window, cx| window.focus(workspace.list_focus(), cx));
    for _ in 0..100 {
        if walked(workspace, cx).as_deref() == Some(key) {
            return;
        }
        press(cx, "down");
    }
    panic!("the keyboard never reached {key}");
}

/// Tab goes through the whole window: into the column, from its bots to the sessions under them, and
/// on to what's below; Shift-Tab back the same way.
#[gpui::test]
fn tab_reaches_the_bots_then_the_sessions_and_goes_on(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW), 1500.);
    workspace.update_in(cx, |workspace, window, cx| window.focus(&workspace.focus_handle(cx), cx));
    let first_bot = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| {
        let keys = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Bots).unwrap().read(cx).listed_keys(cx));
        keys.into_iter().find(|key| on_bot(cx, key))
    };
    let mut tabs = 0;
    while first_bot(&workspace, cx).is_none() {
        press(cx, "tab");
        tabs += 1;
        assert!(tabs < 40, "Tab never reaches the column");
    }
    assert_eq!(walked(&workspace, cx), None);
    press(cx, "down tab");
    assert_eq!(walked(&workspace, cx).as_deref(), Some("needs:ses_limits"), "one Tab goes past the other bots");
    press(cx, "down tab");
    let in_list = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| {
        cx.update(|window, cx| workspace.read(cx).list_focus().is_focused(window))
    };
    assert!(!in_list(&workspace, cx) && first_bot(&workspace, cx).is_none(), "and one past the other sessions");
    let mut back = 0;
    while !in_list(&workspace, cx) {
        press(cx, "shift-tab");
        back += 1;
        assert!(back < 5, "Shift-Tab comes back to the list");
    }
    press(cx, "shift-tab");
    assert!(first_bot(&workspace, cx).is_some(), "then to the bots");
    press(cx, "shift-tab");
    assert!(!in_list(&workspace, cx) && first_bot(&workspace, cx).is_none(), "and out of the column's list");
}

/// The row the arrows were on is only where the keyboard comes back to: with the keyboard elsewhere,
/// the session keys are for the conversation open and Return for what has the keyboard.
#[gpui::test]
fn a_row_the_keyboard_has_left_takes_no_keys(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), 1500.);
    click(cx, "session-project-ses_signup");
    walk_to(&workspace, cx, "session-project:ses_dark");
    let title_bar = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| {
        workspace.update_in(cx, |workspace, window, cx| window.focus(&workspace.focus_handle(cx), cx));
        cx.run_until_parked();
    };
    title_bar(&workspace, cx);
    press(cx, "secondary-backspace");
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_dark/archive").is_empty(), "not the row left behind");
    assert_eq!(stand_in.seen_at("POST", "kuvo/sessions/ses_signup/archive").len(), 1, "the conversation open");

    // Return on a button of the column's foot presses it, not the row.
    walk_to(&workspace, cx, "session-project:ses_dark");
    press(cx, "tab enter");
    assert_ne!(opened(&workspace, cx).as_deref(), Some("ses_dark"));
}

/// Beside the Work Queue the column's sessions are the same: their keys work there too.
#[gpui::test]
fn the_session_keys_work_on_a_row_beside_another_place(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), 1500.);
    click(cx, "column-queue");
    walk_to(&workspace, cx, "session-project:ses_dark");
    press(cx, "secondary-r");
    assert!(shown(cx, "rename-popover"), "at its row");
    press(cx, "escape");
    walk_to(&workspace, cx, "session-project:ses_dark");
    press(cx, "secondary-backspace");
    assert_eq!(stand_in.seen_at("POST", "kuvo/sessions/ses_dark/archive").len(), 1);
    assert_eq!(area(&workspace, cx), Area::Queue);
}

/// A row walked to isn't kept as the keyboard's place once another place opens.
#[gpui::test]
fn opening_another_place_forgets_the_row_walked_to(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW), 1500.);
    walk_to(&workspace, cx, "session-project:ses_dark");
    click(cx, "column-queue");
    assert_eq!(walked(&workspace, cx), None);
    walk_to(&workspace, cx, "session-project:ses_dark");
    click(cx, "bot-bot_mira");
    assert_eq!(walked(&workspace, cx), None);
}

/// Left with the conversation before it deleted meanwhile, Settings gives back the place before that.
#[gpui::test]
fn settings_gives_back_the_last_place_still_there(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), 1500.);
    click(cx, "session-project-ses_signup");
    click(cx, "session-project-ses_dark");
    click(cx, "column-settings");
    stand_in.remove_session("ses_dark");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    click(cx, "leave-settings");
    assert_eq!((area(&workspace, cx), opened(&workspace, cx).as_deref()), (Area::Sessions, Some("ses_signup")));
}

/// A bot's delete answered once you're in a conversation leaves you there.
#[gpui::test]
fn a_delete_answered_late_doesnt_take_the_window_to_the_bots(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW), 1500.);
    click(cx, "bot-bot_mira");
    click(cx, "session-project-ses_signup");
    let page = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Bots).unwrap().read(cx).page().unwrap().clone());
    page.update(cx, |_, cx| cx.emit(BotsEvent::Deleted("bot:bot_mira".into())));
    cx.run_until_parked();
    assert_eq!((area(&workspace, cx), opened(&workspace, cx).as_deref()), (Area::Sessions, Some("ses_signup")));
    press(cx, "ctrl-1");
    assert_eq!(area(&workspace, cx), Area::Bots);
    let chat = workspace.read_with(cx, |workspace, _| workspace.bot_chat().map(|(session, _)| session.to_owned()));
    assert_eq!(chat, None, "and the bots don't come back with the deleted one's chat");
}

/// Why a session couldn't do as asked stays in sight however far the column is scrolled, and with
/// the column hidden or down to its faces it's said over the page.
#[gpui::test]
fn what_couldnt_be_done_is_said_in_sight(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), 560.);
    let list = bounds(cx, "sidebar-lists").unwrap();
    cx.simulate_event(ScrollEvent { position: list.center(), delta: ScrollDelta::Pixels(point(px(0.), px(-5000.))), ..Default::default() });
    cx.run_until_parked();
    let refuse = |cx: &mut VisualTestContext| {
        stand_in.hold_session("ses_dark", Some("This session is moving to another computer."));
        workspace.update_in(cx, |workspace, window, cx| workspace.archive_session("ses_dark", true, window, cx));
        cx.run_until_parked();
    };
    let window = Bounds::new(point(px(0.), px(0.)), size(px(1200.), px(560.)));
    refuse(cx);
    let said = bounds(cx, "session-action-error").expect("said");
    let column = bounds(cx, "area-sidebar").unwrap();
    assert!(window.contains(&said.center()) && column.contains(&said.center()), "in the column, in sight: {said:?}");
    click(cx, "dismiss-session-error");
    assert!(!shown(cx, "session-action-error"));

    click(cx, "toggle-sidebar");
    refuse(cx);
    let said = bounds(cx, "session-action-error").expect("said with the column hidden");
    assert!(window.contains(&said.center()), "{said:?}");
    click(cx, "dismiss-session-error");
    assert!(!shown(cx, "session-action-error"));
}

/// Settings' pages are in the column: a window made narrow while you're in them keeps them.
#[gpui::test]
fn narrowing_the_window_in_settings_keeps_its_pages(cx: &mut TestAppContext) {
    let (_workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW), 1000.);
    click(cx, "column-settings");
    cx.simulate_resize(size(px(700.), px(1000.)));
    cx.run_until_parked();
    assert!(shown(cx, "leave-settings") && shown(cx, "setting-general"));
    click(cx, "leave-settings");
    assert!(!shown(cx, "area-sidebar"), "and it's away again with them");
}

/// Tab stays in what's open over the window: the search keeps what's typed, and a menu its keys.
#[gpui::test]
fn tab_stays_in_what_is_open(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW), 900.);
    workspace.update_in(cx, |workspace, window, cx| window.focus(&workspace.focus_handle(cx), cx));
    press(cx, "secondary-k");
    cx.simulate_input("sign");
    cx.run_until_parked();
    assert!(shown(cx, "search-sessions/ses_signup"), "found");
    for _ in 0..4 {
        press(cx, "tab");
        assert!(shown(cx, "search") && shown(cx, "search-sessions/ses_signup"), "the search stays, with what it found");
    }
    press(cx, "escape");
    assert!(!shown(cx, "search"));

    walk_to(&workspace, cx, "session-project:ses_dark");
    press(cx, "shift-f10");
    let open = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| {
        workspace.read_with(cx, |workspace, _| workspace.session_menu().row_menus.get("session-project:ses_dark").is_some_and(|menu| menu.is_open()))
    };
    assert!(open(&workspace, cx), "the row the keyboard is on has its menu by key");
    press(cx, "tab tab escape");
    assert!(!open(&workspace, cx), "Escape still reaches it");
    assert!(cx.update(|window, cx| workspace.read(cx).list_focus().is_focused(window)), "and the keyboard comes back");
    assert_eq!(walked(&workspace, cx).as_deref(), Some("session-project:ses_dark"));

    // A name being changed: round its buttons, and back into it.
    press(cx, "secondary-r");
    let field = cx.update(|window, cx| window.focused(cx));
    press(cx, "tab");
    assert_ne!(cx.update(|window, cx| window.focused(cx)), field);
    press(cx, "shift-tab");
    assert_eq!(cx.update(|window, cx| window.focused(cx)), field);
    press(cx, "tab tab tab");
    assert_eq!(cx.update(|window, cx| window.focused(cx)), field, "past Cancel and Rename, to the name");
    press(cx, "escape");

    // (A project's row has its menu by key too.)
    walk_to(&workspace, cx, "header:Chats");
    press(cx, "shift-f10");
    assert!(workspace.read_with(cx, |workspace, _| workspace.session_menu().row_menus.get("header:Chats").is_some_and(|menu| menu.is_open())));
    press(cx, "escape");

    // (A sheet covers the window, wherever the keyboard was when it opened.)
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.show_shortcuts("", window, cx);
        window.focus(&workspace.focus_handle(cx), cx);
    });
    cx.run_until_parked();
    let away = cx.update(|window, cx| window.focused(cx));
    for _ in 0..5 {
        press(cx, "tab");
        let at = cx.update(|window, cx| window.focused(cx));
        assert!(at == away || cx.update(|window, cx| workspace.read(cx).shortcuts().unwrap().focus_handle(cx).contains_focused(window, cx)), "never what it covers");
    }
}

/// A press in the column takes the keyboard off the row it was on: the session keys do nothing
/// there till it's on one again.
#[gpui::test]
fn a_press_elsewhere_in_the_list_leaves_the_row(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone(), 1500.);
    click(cx, "session-project-ses_signup");
    walk_to(&workspace, cx, "session-project:ses_dark");
    click(cx, "header-Chats");
    assert_eq!(walked(&workspace, cx), None);
    press(cx, "secondary-backspace");
    for session in ["ses_dark", "ses_signup"] {
        assert!(stand_in.seen_at("POST", &format!("kuvo/sessions/{session}/archive")).is_empty(), "{session}");
    }
}
