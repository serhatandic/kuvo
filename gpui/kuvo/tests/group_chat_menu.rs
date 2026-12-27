//! Renaming and deleting a group chat, from its row's menu, its title's and the keyboard, against the stand-in box.

use gpui::{Bounds, Entity, Modifiers, MouseButton, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};

const NOW: f64 = 1_794_650_000_000.0;
const DESIGN: &str = "group-group_chat_grpdesign";
const PLANNING: &str = "group-group_chat_grpplanning";
const LAUNCH: &str = "group-group_chat_grplaunch";

fn open(cx: &mut TestAppContext, stand_in: &StandIn) -> (Entity<Workspace>, &'static mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1200.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.show_area(Area::Bots, window, cx);
        window.focus(&gpui::Focusable::focus_handle(workspace, cx), cx);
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

fn press(cx: &mut VisualTestContext, selector: &str, button: MouseButton) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen")).center();
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.simulate_mouse_down(at, button, Modifiers::default());
    cx.simulate_mouse_up(at, button, Modifiers::default());
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    press(cx, selector, MouseButton::Left);
}

/// Picks `entry` in the menu of `selector`'s row.
fn from_menu(cx: &mut VisualTestContext, selector: &str, entry: &str) {
    press(cx, selector, MouseButton::Right);
    click(cx, &format!("menu-item-{entry}"));
}

fn title(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    workspace.update(cx, |workspace, cx| workspace.title(cx).0.unwrap_or_default().to_string())
}

#[gpui::test]
fn a_group_chat_is_renamed_from_its_row(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, &stand_in);
    click(cx, DESIGN);
    assert_eq!(title(&workspace, cx), "Design review");

    from_menu(cx, DESIGN, "Rename…");
    assert!(bounds(cx, "rename-popover").unwrap().top() > bounds(cx, DESIGN).unwrap().top(), "under its row");
    cx.simulate_input("Cards");
    stand_in.group_chats_refuse(Some("Atlas went offline."));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(shown(cx, "rename-popover") && shown(cx, "rename-error"), "why, with what was typed kept");

    stand_in.group_chats_refuse(None);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!shown(cx, "rename-popover"));
    press(cx, DESIGN, MouseButton::Right);
    cx.simulate_keystrokes("escape");
    click(cx, LAUNCH);
    click(cx, DESIGN);
    assert_eq!(title(&workspace, cx), "Cards");
}

#[gpui::test]
fn a_deleted_group_chat_gives_way_to_the_one_below_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, &stand_in);
    let chat = "group_chat:group_chat_grpdesign:keyA";
    click(cx, DESIGN);
    let keys = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Bots).unwrap().read(cx).listed_keys(cx));
    let next = keys[keys.iter().position(|key| key == chat).unwrap() + 1].clone();

    from_menu(cx, DESIGN, "Delete…");
    click(cx, "delete-cancel");
    assert!(!shown(cx, "confirm-delete-popover") && shown(cx, DESIGN), "nothing goes unasked");

    from_menu(cx, DESIGN, "Delete…");
    click(cx, "delete-go");
    assert!(!shown(cx, "confirm-delete-popover") && !shown(cx, DESIGN));
    let picked = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Bots).unwrap().read(cx).selected().map(str::to_owned));
    assert_eq!(picked, Some(next));

    // Another one, while this one is open: it stays open.
    let before = title(&workspace, cx);
    from_menu(cx, PLANNING, "Delete…");
    click(cx, "delete-go");
    assert!(!shown(cx, PLANNING));
    assert_eq!(title(&workspace, cx), before);
}

#[gpui::test]
fn its_title_and_the_keyboard_have_the_same(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, &stand_in);
    click(cx, DESIGN);
    click(cx, "session-more");
    for entry in ["Pin", "Rename…", "Delete…"] {
        assert!(shown(cx, &format!("menu-item-{entry}")), "{entry}");
    }
    click(cx, "menu-item-Rename…");
    assert!(bounds(cx, "rename-popover").unwrap().left() > bounds(cx, DESIGN).unwrap().right(), "under its title");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    // The keys, with the keyboard on its row.
    workspace.update_in(cx, |workspace, window, cx| window.focus(&gpui::Focusable::focus_handle(workspace, cx), cx));
    cx.simulate_keystrokes("secondary-r");
    cx.run_until_parked();
    assert!(shown(cx, "rename-popover"), "⌘R");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.simulate_keystrokes("secondary-shift-backspace");
    cx.run_until_parked();
    assert!(shown(cx, "confirm-delete-popover"), "⇧⌘⌫");
    click(cx, "delete-cancel");

    from_menu(cx, DESIGN, "Pin");
    assert!(shown(cx, "pin-group_chat_grpdesign"));
    from_menu(cx, "pin-group_chat_grpdesign", "Delete…");
    assert!(shown(cx, "confirm-delete-popover"), "pinned, too");
    click(cx, "delete-go");
    assert!(!shown(cx, "pin-group_chat_grpdesign"));
}

#[gpui::test]
fn while_its_computer_is_away_the_menu_says_so(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.group_chats_held("Atlas is offline. Rename or delete it once Atlas is back.");
    let (_workspace, cx) = open(cx, &stand_in);
    from_menu(cx, DESIGN, "Rename…");
    assert!(!shown(cx, "rename-popover"));
    assert!(shown(cx, "menu"), "a disabled entry does nothing");
    click(cx, "menu-item-Pin");
    assert!(shown(cx, "pin-group_chat_grpdesign"), "its pin is this computer's to change");
}

/// With the least room its title has no menu, and the keys use its row.
#[gpui::test]
fn a_crowded_title_leaves_its_menu_to_the_row(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, &stand_in);
    cx.update(|window, cx| {
        cx.set_global(kuvo::chrome::Frame::Windows { maximized: false });
        kuvo::yours::change(kuvo::yours::Change::SidebarWidth(440.), cx);
        window.refresh();
    });
    click(cx, DESIGN);
    assert!(shown(cx, "session-more"));
    cx.simulate_resize(size(px(720.), px(900.)));
    cx.run_until_parked();
    assert!(!shown(cx, "session-more"));
    workspace.update_in(cx, |workspace, window, cx| window.focus(&gpui::Focusable::focus_handle(workspace, cx), cx));
    cx.simulate_keystrokes("secondary-r");
    cx.run_until_parked();
    assert!(shown(cx, "rename-popover") && !shown(cx, "session-more"));
}

/// It left the list: its computer is away, or it's too long ago for the first page. That's no word of it
/// being deleted.
#[gpui::test]
fn an_open_one_that_only_left_the_list_stays_open(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.group_chat_on("group_chat_grpdesign", "keyLab");
    let (workspace, cx) = open(cx, &stand_in);
    click(cx, DESIGN);
    stand_in.group_chat_unlisted("group_chat_grpdesign");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(!shown(cx, DESIGN) && !shown(cx, "group-chat-gone") && shown(cx, "group-chat-page") && shown(cx, "session-more"));
}

#[gpui::test]
fn one_deleted_elsewhere_while_open_says_so(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, &stand_in);
    click(cx, DESIGN);
    let chat = kuvo_box::group_chats::Reference { id: "group_chat_grpdesign".into(), host: "keyA".into() };
    BoxClient::new(stand_in.clone()).delete_group_chat(&chat).unwrap();
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "group-chat-gone") && !shown(cx, "session-more"));
}
