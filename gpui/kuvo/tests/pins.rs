//! What's pinned on top of the Bots list, as someone uses it: pinning, moving and unpinning from a
//! row's menu, by dragging and with the keyboard, against the stand-in box; and the list under it,
//! whose order work never changes.

use gpui::{Bounds, Entity, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, point, px, size};
use kuvo::area::Area;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1200.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.show_area(Area::Bots, window, cx);
        // (As the app opens it: the keyboard is in the window.)
        window.focus(&gpui::Focusable::focus_handle(workspace, cx), cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

/// The stand-in with these pinned, in this order.
fn with_pins(pins: &[&str]) -> StandIn {
    let stand_in = StandIn::at(Replies::Never, NOW);
    set_pins(&stand_in, pins);
    stand_in
}

fn set_pins(stand_in: &StandIn, pins: &[&str]) {
    stand_in.change_bots(|bots| bots.pins = Some(pins.iter().map(|id| (*id).to_owned()).collect()));
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    bounds(cx, selector).is_some()
}

fn center(cx: &mut VisualTestContext, selector: &str) -> Point<Pixels> {
    bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen")).center()
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    settle(cx);
    let at = center(cx, selector);
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
}

/// A face that moved to the middle or from it is there.
fn settle(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(std::time::Duration::from_millis(400));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

fn menu(cx: &mut VisualTestContext, selector: &str) {
    settle(cx);
    let at = center(cx, selector);
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    assert!(shown(cx, "menu"), "{selector} has a menu");
}

/// Takes hold of `selector` and brings it over `to`, without letting go.
fn drag(cx: &mut VisualTestContext, selector: &str, to: Point<Pixels>) {
    let from = center(cx, selector);
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(from + point(px(6.), px(6.)), Some(MouseButton::Left), Modifiers::default());
    cx.run_until_parked();
    cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::default());
    cx.run_until_parked();
}

fn drop_at(cx: &mut VisualTestContext, at: Point<Pixels>) {
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
}

fn drag_sidebar(cx: &mut VisualTestContext, by: f32) {
    let to = center(cx, "sidebar-edge") + point(px(by), px(0.));
    drag(cx, "sidebar-edge", to);
    drop_at(cx, to);
}

/// The pinned faces that are drawn, in reading order.
fn pinned(cx: &mut VisualTestContext) -> Vec<&'static str> {
    let mut there: Vec<_> = ["bot_chief", "bot_mira", "bot_release", "bot_inbox", "bot_docs", "bot_wren", "bot_scout", "group_chat_grplaunch", "group_chat_grpdesign", "group_chat_grpplanning"].into_iter()
        .filter_map(|id| bounds(cx, &format!("pin-{id}")).map(|at| (f32::from(at.top()) as i32, f32::from(at.left()) as i32, id)))
        .collect();
    there.sort_unstable();
    there.into_iter().map(|(_, _, id)| id).collect()
}

/// The rows under the faces, from the top.
fn rows(cx: &mut VisualTestContext) -> Vec<&'static str> {
    let mut there: Vec<_> = ["bot-bot_chief", "bot-bot_mira", "bot-bot_release", "bot-bot_inbox", "bot-bot_docs", "elsewhere-bot_wren", "elsewhere-bot_scout", "group-group_chat_grplaunch", "group-group_chat_grpdesign", "group-group_chat_grpplanning"].into_iter()
        .filter_map(|row| bounds(cx, row).map(|at| (f32::from(at.top()) as i32, row)))
        .collect();
    there.sort_unstable();
    there.into_iter().map(|(_, row)| row).collect()
}

fn selected(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Bots).unwrap().read(cx).selected().map(str::to_owned))
}

fn read_again(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.read_at_once(cx);
        workspace.read_bots_at_once(cx);
    });
    cx.run_until_parked();
}

#[gpui::test]
fn a_rows_menu_pins_moves_and_unpins_bots_and_group_chats_of_every_computer(cx: &mut TestAppContext) {
    let stand_in = with_pins(&[]);
    let (_, cx) = open(cx, stand_in.clone());
    assert!(!shown(cx, "pins"), "nothing pinned: nothing over the list");
    let before = rows(cx);

    for row in ["bot-bot_mira", "elsewhere-bot_wren", "group-group_chat_grpdesign"] {
        menu(cx, row);
        click(cx, "menu-item-Pin");
        assert!(!shown(cx, row), "{row} is listed once: as a face");
    }
    assert_eq!(pinned(cx), ["bot_mira", "bot_wren", "group_chat_grpdesign"]);
    let (first, last) = (bounds(cx, "pin-bot_mira").unwrap(), bounds(cx, "pin-group_chat_grpdesign").unwrap());
    assert_eq!((first.top(), first.size.height), (last.top(), last.size.height), "three across, each as tall");

    menu(cx, "pin-group_chat_grpdesign");
    assert!(!shown(cx, "menu-item-Pin"));
    click(cx, "menu-item-Move Earlier");
    assert_eq!(pinned(cx), ["bot_mira", "group_chat_grpdesign", "bot_wren"]);
    menu(cx, "pin-bot_mira");
    click(cx, "menu-item-Move Later");
    assert_eq!(pinned(cx), ["group_chat_grpdesign", "bot_mira", "bot_wren"]);
    // (The first can't go earlier.)
    menu(cx, "pin-group_chat_grpdesign");
    click(cx, "menu-item-Move Earlier");
    assert_eq!(pinned(cx), ["group_chat_grpdesign", "bot_mira", "bot_wren"]);
    cx.simulate_keystrokes("escape");

    for face in ["pin-group_chat_grpdesign", "pin-bot_mira", "pin-bot_wren"] {
        menu(cx, face);
        click(cx, "menu-item-Unpin");
    }
    assert!(!shown(cx, "pins"));
    assert_eq!(rows(cx), before, "each is back where it was");
    assert_eq!(stand_in.pin_changes(), [
        "PUT bot_mira -", "PUT bot_wren -", "PUT group_chat_grpdesign -", "PUT group_chat_grpdesign bot_wren", "PUT bot_mira bot_wren",
        "DELETE group_chat_grpdesign -", "DELETE bot_mira -", "DELETE bot_wren -",
    ]);
}

#[gpui::test]
fn a_face_alone_stands_in_the_middle_and_moves_once_as_another_comes_or_goes(cx: &mut TestAppContext) {
    let stand_in = with_pins(&["bot_mira"]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (pins, alone) = (bounds(cx, "pins").unwrap(), bounds(cx, "pin-bot_mira").unwrap());
    assert!((alone.center().x - pins.center().x).abs() <= px(1.), "{alone:?} in {pins:?}");
    // At the sidebar's widths too, as wide as a face among others.
    for by in [-400., 400.] {
        drag_sidebar(cx, by);
        let (pins, face) = (bounds(cx, "pins").unwrap(), bounds(cx, "pin-bot_mira").unwrap());
        assert!((face.center().x - pins.center().x).abs() <= px(1.), "{face:?} in {pins:?}");
        assert!(face.size.width < pins.size.width / 3. + px(1.));
    }
    let middle = bounds(cx, "pin-bot_mira").unwrap();
    let settled = |cx: &mut VisualTestContext| {
        settle(cx);
        bounds(cx, "pin-bot_mira").unwrap()
    };

    // Another comes: from the middle to the left, where it is among three.
    set_pins(&stand_in, &["bot_mira", "bot_docs"]);
    read_again(&workspace, cx);
    let left = bounds(cx, "pins").unwrap().left();
    assert!(bounds(cx, "pin-bot_mira").unwrap().left() > left + px(20.), "it doesn't jump");
    let beside = settled(cx);
    assert_eq!(beside.left(), left);
    assert!((beside.size.width - middle.size.width).abs() <= px(1.));
    assert!(center(cx, "pin-bot_docs").x > beside.right());
    // (Drawn again, it stays.)
    read_again(&workspace, cx);
    assert_eq!(bounds(cx, "pin-bot_mira").unwrap(), beside);

    // And back once it's gone; at once with Reduce Motion.
    set_pins(&stand_in, &["bot_mira"]);
    read_again(&workspace, cx);
    assert!(bounds(cx, "pin-bot_mira").unwrap().left() < middle.left() - px(20.));
    assert_eq!(settled(cx), middle);
    // One that comes before it leaves it where it is.
    set_pins(&stand_in, &["bot_docs", "bot_mira"]);
    read_again(&workspace, cx);
    assert!((center(cx, "pin-bot_mira").x - middle.center().x).abs() <= px(1.));
    set_pins(&stand_in, &["bot_mira"]);
    read_again(&workspace, cx);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    set_pins(&stand_in, &["bot_mira", "bot_docs"]);
    read_again(&workspace, cx);
    assert_eq!(bounds(cx, "pin-bot_mira").unwrap(), beside);
}

/// Three equal places share the row: the first begins and the third ends where a row does, with the
/// gap of two rows between them, each about as tall as it's wide, and with room around its face and name.
#[gpui::test]
fn pinned_faces_line_up_with_the_rows_at_every_width(cx: &mut TestAppContext) {
    let stand_in = with_pins(&["bot_mira", "bot_release", "bot_wren", "group_chat_grplaunch", "bot_scout"]);
    let (_, cx) = open(cx, stand_in.clone());
    let near = |a: Pixels, b: Pixels| (a - b).abs() <= px(0.5);
    let mut sizes = Vec::new();
    // The usual width, the widest and the narrowest with rows.
    for by in [0., 400., -224.] {
        if by != 0. { drag_sidebar(cx, by) }
        let row = bounds(cx, "bot-bot_docs").unwrap();
        let pin = |cx: &mut VisualTestContext, id: &str| ["", "-face", "-name"].map(|part| bounds(cx, &format!("pin-{id}{part}")).unwrap());
        let [first, second, third] = ["bot_mira", "bot_release", "bot_wren"].map(|id| pin(cx, id));
        if by == 0. {
            // (Release Captain takes two lines here, and the two beside it are as tall.)
            let (wide, tall, line) = (first[0].size.width, first[0].size.height, second[2].size.height - first[2].size.height);
            assert!(line > px(10.), "{second:?}");
            assert!(tall - line >= wide * 0.95 && tall - line <= wide * 1.03, "about square with a name on one line: {first:?}");
        }
        assert!(near(second[1].center().x, row.center().x), "{second:?} over {row:?}");
        // One that's selected starts and ends where a selected row does.
        assert!(near(first[0].left(), row.left()) && near(third[0].right(), row.right()), "{first:?} {third:?} over {row:?}");
        for (left, right) in [(&first, &second), (&second, &third)] {
            assert!((right[0].left() - left[0].right() - px(2.)).abs() <= px(1.), "a small, even gap: {left:?} {right:?}");
        }
        for [cell, face, name] in [first, second, third] {
            assert!(near(face.center().x, cell.center().x) && near(name.center().x, face.center().x));
            let beside = if by < 0. { px(3.5) } else { px(7.5) };
            assert!(name.left() >= cell.left() + beside && name.right() <= cell.right() - beside && name.bottom() <= cell.bottom() - px(7.5));
            assert!(face.top() >= cell.top() + px(7.5));
            assert_eq!((face.size.width, cell.size.height), (first[1].size.width, first[0].size.height));
        }
        // The next three stand under them.
        let [fourth, fifth] = ["group_chat_grplaunch", "bot_scout"].map(|id| pin(cx, id));
        assert_eq!((fourth[1].left(), fifth[1].left()), (first[1].left(), second[1].left()));
        assert!(fourth[0].top() > first[0].bottom());
        sizes.push((f32::from(row.size.width), f32::from(first[1].size.width)));
    }
    assert_eq!(sizes, [(263., 51.), (423., 68.), (199., 39.)]);
}

#[gpui::test]
fn dragging_pins_a_row_moves_a_face_and_unpins_it(cx: &mut TestAppContext) {
    let stand_in = with_pins(&["bot_mira", "bot_release", "bot_wren"]);
    let (_, cx) = open(cx, stand_in.clone());
    assert!(!shown(cx, "pin-slot"));

    // A row taken up: a place for it opens after the faces.
    let over = center(cx, "bot-bot_docs") + point(px(0.), px(20.));
    drag(cx, "bot-bot_docs", over);
    assert!(shown(cx, "pin-dragged"), "it follows the pointer");
    let slot = center(cx, "pin-slot");
    drop_at(cx, over);
    assert!(!shown(cx, "pin-slot") && stand_in.pin_changes().is_empty(), "let go over the list: nothing changes");
    drag(cx, "bot-bot_docs", slot);
    drop_at(cx, slot);
    assert_eq!(pinned(cx), ["bot_mira", "bot_release", "bot_wren", "bot_docs"]);

    // Onto a face: pinned in its place.
    let release = center(cx, "pin-bot_release");
    drag(cx, "group-group_chat_grplaunch", release);
    drop_at(cx, release);
    assert_eq!(pinned(cx), ["bot_mira", "group_chat_grplaunch", "bot_release", "bot_wren", "bot_docs"]);

    // A face onto a later one, and onto an earlier one, takes its place.
    let release = center(cx, "pin-bot_release");
    drag(cx, "pin-bot_mira", release);
    drop_at(cx, release);
    assert_eq!(pinned(cx), ["group_chat_grplaunch", "bot_release", "bot_mira", "bot_wren", "bot_docs"]);
    let first = center(cx, "pin-group_chat_grplaunch");
    drag(cx, "pin-bot_docs", first);
    drop_at(cx, first);
    assert_eq!(pinned(cx), ["bot_docs", "group_chat_grplaunch", "bot_release", "bot_mira", "bot_wren"]);

    // Down into the list: unpinned.
    let list = center(cx, "bot-bot_inbox");
    drag(cx, "pin-group_chat_grplaunch", list);
    assert!(!shown(cx, "pin-slot"), "it has a place already");
    drop_at(cx, list);
    assert_eq!(pinned(cx), ["bot_docs", "bot_release", "bot_mira", "bot_wren"]);
    assert!(shown(cx, "group-group_chat_grplaunch"));
}

#[gpui::test]
fn escape_lets_go_of_what_is_dragged_and_a_press_still_opens_it(cx: &mut TestAppContext) {
    let stand_in = with_pins(&["bot_mira"]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let face = center(cx, "pin-bot_mira");
    drag(cx, "bot-bot_docs", face);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!shown(cx, "pin-dragged") && !shown(cx, "pin-slot"));
    drop_at(cx, face);
    assert_eq!(pinned(cx), ["bot_mira"]);
    assert!(stand_in.pin_changes().is_empty());
    click(cx, "pin-bot_mira");
    assert_eq!(workspace.read_with(cx, |workspace, cx| workspace.title(cx).0.map(|title| title.to_string())).as_deref(), Some("Mira"));
}

#[gpui::test]
fn the_keyboard_opens_moves_and_unpins_what_is_pinned(cx: &mut TestAppContext) {
    let stand_in = with_pins(&["bot_mira", "bot_wren", "group_chat_grpdesign"]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let places = if cfg!(target_os = "macos") { "cmd" } else { "alt" };
    for (place, key) in [(2, "elsewhere:bot_wren"), (3, "group_chat:group_chat_grpdesign:keyA"), (1, "bot:bot_mira")] {
        // (From anywhere.)
        cx.dispatch_action(kuvo::area::ShowSessions);
        cx.simulate_keystrokes(&format!("{places}-{place}"));
        cx.run_until_parked();
        assert_eq!(selected(&workspace, cx).as_deref(), Some(key));
        assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Bots);
    }
    cx.simulate_keystrokes(&format!("{places}-7"));
    assert_eq!(selected(&workspace, cx).as_deref(), Some("bot:bot_mira"), "nothing is pinned there");

    // On a face: its place, and its menu.
    workspace.update_in(cx, |_, window, cx| kuvo::bot_face::focus_of("bot:bot_mira", cx).focus(window, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("alt-right");
    cx.run_until_parked();
    assert_eq!(pinned(cx), ["bot_wren", "bot_mira", "group_chat_grpdesign"]);
    cx.simulate_keystrokes("alt-left alt-left");
    cx.run_until_parked();
    assert_eq!(pinned(cx), ["bot_mira", "bot_wren", "group_chat_grpdesign"], "it stops at the start");
    cx.simulate_keystrokes("shift-f10");
    cx.run_until_parked();
    assert!(shown(cx, "menu-item-Unpin"));
    let (menu, face) = (bounds(cx, "menu").unwrap(), bounds(cx, "pin-bot_mira").unwrap());
    assert!(menu.left() >= face.left() && menu.top() > face.top(), "it opens at the face: {menu:?} {face:?}");
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(pinned(cx).len() + stand_in.pin_changes().iter().filter(|change| change.starts_with("DELETE")).count(), 3, "the menu's keys work");
}

#[gpui::test]
fn nine_can_be_pinned_and_a_tenth_says_why_not(cx: &mut TestAppContext) {
    let stand_in = with_pins(&["bot_mira", "bot_release", "bot_inbox", "bot_docs", "bot_wren", "bot_scout", "group_chat_grplaunch", "group_chat_grpdesign", "group_chat_grpplanning"]);
    stand_in.add_bot("bot_ops", "Ops", json!({"color":"orange","shape":"capsule","face":"bright"}));
    let (_, cx) = open(cx, stand_in.clone());
    assert_eq!(pinned(cx).len(), 9);
    let lines: std::collections::BTreeSet<_> = pinned(cx).into_iter().map(|id| f32::from(bounds(cx, &format!("pin-{id}")).unwrap().top()) as i32).collect();
    assert_eq!(lines.len(), 3, "three rows of three");
    menu(cx, "bot-bot_ops");
    assert!(shown(cx, "menu-item-Pin-description"));
    click(cx, "menu-item-Pin");
    assert!(stand_in.pin_changes().is_empty());
    cx.simulate_keystrokes("escape");
    let face = center(cx, "pin-bot_mira");
    drag(cx, "bot-bot_ops", face);
    assert!(!shown(cx, "pin-slot"));
    drop_at(cx, face);
    assert!(stand_in.pin_changes().is_empty());
    assert!(shown(cx, "bot-bot_ops"));
}

#[gpui::test]
fn a_pin_that_could_not_be_saved_goes_back_and_says_why_until_dismissed(cx: &mut TestAppContext) {
    let stand_in = with_pins(&["bot_mira"]);
    let (_, cx) = open(cx, stand_in.clone());
    stand_in.change_bots(|bots| bots.pins_down = true);
    menu(cx, "bot-bot_docs");
    click(cx, "menu-item-Pin");
    assert_eq!(pinned(cx), ["bot_mira"]);
    assert!(shown(cx, "bot-bot_docs"));
    assert!(shown(cx, "pins-not-changed"));
    // Dragged narrow, its mark stays, and a press puts it away.
    drag_sidebar(cx, -200.);
    assert!(!shown(cx, "pins-not-changed"));
    click(cx, "narrow-problem");
    assert!(!shown(cx, "narrow-problem"));
    drag_sidebar(cx, 200.);
    assert!(!shown(cx, "pins-not-changed"));

    stand_in.change_bots(|bots| bots.pins_down = false);
    menu(cx, "bot-bot_docs");
    click(cx, "menu-item-Pin");
    settle(cx);
    assert_eq!(pinned(cx), ["bot_mira", "bot_docs"]);
}

#[gpui::test]
fn pinned_while_the_main_computer_is_away_is_said_once_until_it_has_caught_up(cx: &mut TestAppContext) {
    let stand_in = with_pins(&[]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let waiting = |computer: Option<(&str, bool)>| stand_in.change_bots(|bots| bots.pins_waiting = computer.map(|(computer, updates)| json!({ "computer": computer, "updates": updates })));
    let gone = |cx: &mut VisualTestContext| {
        cx.executor().advance_clock(kuvo_ui::TOAST_STAYS);
        cx.run_until_parked();
    };
    waiting(Some(("lab", false)));
    menu(cx, "bot-bot_mira");
    click(cx, "menu-item-Pin");
    let said = bounds(cx, "toast-Pinned here. Your other computers follow when lab is back.").expect("it's said");
    assert!(said.size.height > px(30.) && said.right() <= bounds(cx, "area-sidebar").unwrap().right(), "all of it, on two lines: {said:?}");
    gone(cx);
    assert!(!shown(cx, "toast-Pinned here. Your other computers follow when lab is back."));
    menu(cx, "bot-bot_docs");
    click(cx, "menu-item-Pin");
    assert!(!shown(cx, "toast-Pinned here. Your other computers follow when lab is back."), "said already");
    settle(cx);
    assert_eq!(pinned(cx), ["bot_mira", "bot_docs"]);

    // It caught up; now it's there, but its Kuvo is older.
    waiting(None);
    read_again(&workspace, cx);
    waiting(Some(("lab", true)));
    menu(cx, "pin-bot_docs");
    click(cx, "menu-item-Unpin");
    assert!(shown(cx, "toast-Unpinned here. Your other computers follow when lab has updated Kuvo."));
}

#[gpui::test]
fn a_pin_of_a_computer_not_heard_yet_keeps_its_place_says_so_and_can_be_unpinned(cx: &mut TestAppContext) {
    let stand_in = with_pins(&["bot_mira"]);
    let (workspace, cx) = open(cx, stand_in.clone());
    set_pins(&stand_in, &["bot_far", "bot_docs", "bot_mira"]);
    stand_in.bots_pending_from("studio-mini", true);
    read_again(&workspace, cx);
    let (coming, docs) = (bounds(cx, "pin-coming-bot_far").expect("its place"), bounds(cx, "pin-bot_docs").unwrap());
    assert!(coming.right() <= docs.left() && coming.size.height == docs.size.height, "the first place is kept for it");
    assert_eq!(pinned(cx), ["bot_docs", "bot_mira"]);

    // Its computer went away before it ever said its bots: still pinned, however long that takes.
    stand_in.bots_pending_from("studio-mini", false);
    read_again(&workspace, cx);
    assert_eq!(bounds(cx, "pin-coming-bot_far"), Some(coming));
    let places = if cfg!(target_os = "macos") { "cmd" } else { "alt" };
    cx.simulate_keystrokes(&format!("{places}-2"));
    cx.run_until_parked();
    assert_eq!(selected(&workspace, cx).as_deref(), Some("bot:bot_docs"), "the places stay as they're seen");

    // It moves and is unpinned as the others are: a press opens its menu.
    click(cx, "pin-coming-bot_far");
    click(cx, "menu-item-Move Later");
    assert!(center(cx, "pin-bot_docs").x < center(cx, "pin-coming-bot_far").x);
    menu(cx, "pin-coming-bot_far");
    click(cx, "menu-item-Unpin");
    assert!(!shown(cx, "pin-coming-bot_far"));
    assert_eq!(stand_in.pin_changes(), ["PUT bot_far bot_mira", "DELETE bot_far -"]);
}

/// An older group chat is listed only on its own computer. Pinned there, it takes a place here too.
#[gpui::test]
fn an_older_group_chat_pinned_on_another_computer_shows_its_place_and_can_be_unpinned(cx: &mut TestAppContext) {
    let stand_in = with_pins(&["bot_mira", "grp_there", "bot_docs"]);
    let (_, cx) = open(cx, stand_in.clone());
    let there = bounds(cx, "pin-coming-grp_there").expect("its place");
    assert!(bounds(cx, "pin-bot_mira").unwrap().right() <= there.left() && there.right() <= bounds(cx, "pin-bot_docs").unwrap().left());
    click(cx, "pin-coming-grp_there");
    click(cx, "menu-item-Unpin");
    assert!(!shown(cx, "pin-coming-grp_there"));
    assert_eq!(stand_in.pin_changes(), ["DELETE grp_there -"]);
}

#[gpui::test]
fn a_pinned_place_opened_from_another_area_is_the_only_step_back(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, with_pins(&["bot_mira", "bot_docs"]));
    let places = if cfg!(target_os = "macos") { "cmd" } else { "alt" };
    cx.simulate_keystrokes(&format!("{places}-1"));
    cx.run_until_parked();
    click(cx, "column-queue");
    cx.simulate_keystrokes(&format!("{places}-2"));
    cx.run_until_parked();
    assert_eq!(selected(&workspace, cx).as_deref(), Some("bot:bot_docs"));
    cx.simulate_keystrokes("secondary-[");
    cx.run_until_parked();
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Queue);
}

#[gpui::test]
fn settings_open_from_a_rows_menu(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, with_pins(&[]));
    menu(cx, "bot-bot_mira");
    click(cx, "menu-item-Bot Settings");
    assert_eq!(selected(&workspace, cx).as_deref(), Some("bot:bot_mira"));
    assert!(workspace.read_with(cx, |workspace, _| workspace.bot_chat().is_none()), "its page, not its conversation");
}

#[gpui::test]
fn search_opens_over_the_window_at_every_width_and_goes_to_what_it_finds(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, with_pins(&[]));
    click(cx, "open-search");
    assert!(shown(cx, "search"));
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Bots, "nothing else changes");
    cx.simulate_input("inbox");
    cx.run_until_parked();
    click(cx, "search-bots/bot:bot_inbox");
    assert!(!shown(cx, "search"));
    assert_eq!(selected(&workspace, cx).as_deref(), Some("bot:bot_inbox"));
}

#[gpui::test]
fn a_partial_read_keeps_the_places_but_only_a_current_list_can_change_them(cx: &mut TestAppContext) {
    let stand_in = with_pins(&["bot_mira", "bot_docs"]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let before = pinned(cx);
    assert_eq!(before, ["bot_mira", "bot_docs"]);
    stand_in.change_bots(|bots| bots.pins_down = true);
    read_again(&workspace, cx);
    assert_eq!(pinned(cx), before);
    menu(cx, "pin-bot_mira");
    assert!(!shown(cx, "menu-item-Unpin") && !shown(cx, "menu-item-Move Later"));
    cx.simulate_keystrokes("escape");
    stand_in.change_bots(|bots| bots.pins_down = false);
    set_pins(&stand_in, &[]);
    read_again(&workspace, cx);
    assert!(pinned(cx).is_empty() && shown(cx, "bot-bot_mira"));
}

#[gpui::test]
fn a_box_from_before_pins_lists_its_bots_and_offers_none(cx: &mut TestAppContext) {
    let stand_in = with_pins(&["bot_mira"]);
    stand_in.set_lacks(&[kuvo_box::bots::PINS]);
    let (_, cx) = open(cx, stand_in.clone());
    assert!(!shown(cx, "pins") && !shown(cx, "pins-failed"));
    assert!(shown(cx, "bot-bot_mira") && shown(cx, "elsewhere-bot_wren") && shown(cx, "group-group_chat_grplaunch"));
    menu(cx, "bot-bot_mira");
    assert!(!shown(cx, "menu-item-Pin") && shown(cx, "menu-item-Bot Settings"));
    cx.simulate_keystrokes("escape");
    let at = center(cx, "bot-bot_docs");
    drag(cx, "bot-bot_mira", at);
    assert!(!shown(cx, "pin-dragged") && !shown(cx, "pin-slot"));
    drop_at(cx, at);
}

#[gpui::test]
fn work_replies_and_questions_never_move_a_row_and_each_names_its_computer(cx: &mut TestAppContext) {
    let stand_in = with_pins(&["bot_inbox"]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let before = rows(cx);
    for (bot, computer) in [("bot_mira", "This Mac"), ("bot_wren", "lab"), ("bot_scout", "studio-mini")] {
        assert!(shown(cx, &format!("bot-computer-{bot}-{computer}")), "{bot}");
    }
    stand_in.set_bot_now("bot_docs", json!({ "working": 2, "asking": 0, "state": "working", "since": NOW }));
    stand_in.set_bot_now("bot_mira", json!({ "working": 0, "asking": 0, "state": "idle", "since": NOW }));
    stand_in.set_bot_reply("bot_wren", "Done, and pushed.");
    stand_in.set_bot_now("bot_release", json!({ "working": 0, "asking": 1, "state": "needsYou", "since": NOW }));
    read_again(&workspace, cx);
    assert!(shown(cx, "bot-bot_docs-at-work") && shown(cx, "bot-bot_release-needs-you"));
    assert_eq!(rows(cx), before);
    assert_eq!(pinned(cx), ["bot_inbox"]);
}

#[gpui::test]
fn two_pinned_with_one_name_say_their_computers(cx: &mut TestAppContext) {
    let stand_in = with_pins(&["bot_mira", "bot_wren"]);
    stand_in.change_bots(|bots| bots.elsewhere.iter_mut().find(|bot| bot["id"] == "bot_wren").unwrap()["name"] = json!("Mira"));
    let (_, cx) = open(cx, stand_in);
    assert!(shown(cx, "pin-bot_mira-beside-This Mac") && shown(cx, "pin-bot_wren-beside-lab"));
}
