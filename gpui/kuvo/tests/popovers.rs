//! A card opened from a trigger (the bell, the update chip) toggles: a click on its trigger while
//! it's open closes it and it stays closed; a click anywhere else closes it; Escape closes it. The
//! card over a finished selection goes with a click outside it, and stays gone. Against the
//! stand-in box; clicks and keys through the window.

use gpui::{Bounds, Entity, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, px, size};
use kuvo::conversation::ConversationView;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::selection::UnitId;
use kuvo_ui::{Appearance, Theme};

const NOW: f64 = 1_794_650_000_000.0;
/// The card over a finished selection.
const SELECTION_CARD: &str = "selection-card";

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(1000.)));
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

fn click_at(cx: &mut VisualTestContext, at: Point<Pixels>) {
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
    // (Drawn again, as the next frame would be: a card that came back would show.)
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen")).center();
    click_at(cx, at);
}

/// Opens a card from its trigger, then checks each way it closes: its trigger again, a click
/// elsewhere, Escape.
fn toggles(cx: &mut VisualTestContext, trigger: &str, card: &str) {
    click(cx, trigger);
    assert!(bounds(cx, card).is_some(), "{trigger} opens {card}");
    click(cx, trigger);
    assert!(bounds(cx, card).is_none(), "{trigger} clicked again closes {card}, and it stays closed");
    click(cx, trigger);
    assert!(bounds(cx, card).is_some(), "and opens it again");
    let elsewhere = bounds(cx, "window-title").map(|title| title.center()).unwrap_or(gpui::point(px(600.), px(500.)));
    click_at(cx, elsewhere);
    assert!(bounds(cx, card).is_none(), "a click elsewhere closes {card}");
    click(cx, trigger);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(bounds(cx, card).is_none(), "Escape closes {card}");
}

#[gpui::test]
fn the_notification_bell_toggles_its_card(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    toggles(cx, "notifications", "notifications-card");
}

#[gpui::test]
fn the_update_chip_toggles_its_card(cx: &mut TestAppContext) {
    let stand_in = StandIn::held_older(Replies::Never);
    stand_in.own_update_waits("waiting", 1);
    let (held, detail) = kuvo::workspace::held_words(Some("This Mac"), true);
    stand_in.own_update_words(held, detail);
    let (workspace, cx) = open(cx, stand_in);
    workspace.update_in(cx, |workspace, _, cx| {
        use kuvo_box::boxes::{Pairing, Reach, Row};
        let client = workspace.client().clone();
        let snapshot = client.computers_snapshot().unwrap();
        let shown = snapshot.computers.iter().find(|computer| computer.here).map(|computer| computer.key.clone());
        let rows = snapshot.computers.into_iter().map(|computer| Row { reach: if computer.here { Reach::Nearest } else { Reach::Connecting }, computer }).collect();
        workspace.set_lister(Some(client));
        workspace.set_switching(Some(kuvo::home::Switching { rows, shown, pairing: Pairing::Paired, fleet: snapshot.fleet_update }), cx);
    });
    cx.run_until_parked();
    toggles(cx, "update-chip", "update-card");
}

fn conversation(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<ConversationView> {
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_signup", window, cx));
    cx.run_until_parked();
    workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone())
}

fn at(view: &Entity<ConversationView>, row: &str, path: &[u32], needle: &str, end: bool, cx: &mut VisualTestContext) -> Point<Pixels> {
    view.read_with(cx, |view, _| {
        let units = view.units();
        let (_, units) = units.iter().find(|(key, _)| key.as_ref() == row).unwrap();
        let unit = units.iter().find(|unit| unit.path.as_slice() == path).unwrap();
        let offset = unit.text.find(needle).unwrap() + if end { needle.len() } else { 0 };
        view.selection().point_for(&UnitId::new(row.to_owned(), path), offset).unwrap()
    })
}

/// Selects the reply's "When the server … taken)" with a drag: the card shows over its end.
fn select(view: &Entity<ConversationView>, cx: &mut VisualTestContext) {
    let from = at(view, "msg_s2#3", &[3, 0], "When the server", false, cx);
    let to = at(view, "msg_s2#3", &[3, 0], "(the email is taken)", true, cx);
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert!(bounds(cx, SELECTION_CARD).is_some(), "the card over the selection");
}

#[gpui::test]
fn the_selections_card_goes_with_a_click_outside_it_and_stays_gone(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    // (Tall enough for the reply and all that came after it.)
    cx.simulate_resize(gpui::size(px(1280.), px(1600.)));
    let view = conversation(&workspace, cx);
    // A click in the composer.
    select(&view, cx);
    click(cx, "composer-card");
    assert!(bounds(cx, SELECTION_CARD).is_none(), "a click in the composer takes the card away");
    // A click beside the text (the page's margin), which leaves the selection itself.
    select(&view, cx);
    let (row, page) = (bounds(cx, "entry-msg_s2#3").expect("the reply"), bounds(cx, "conversation-page").expect("the page"));
    click_at(cx, gpui::point(page.left() + px(8.), row.center().y));
    assert!(bounds(cx, SELECTION_CARD).is_none(), "a click beside the text takes the card away, and it doesn't come back");
    // A click on the title bar.
    select(&view, cx);
    click(cx, "notifications");
    assert!(bounds(cx, SELECTION_CARD).is_none(), "a click on the title bar takes it away");
}
