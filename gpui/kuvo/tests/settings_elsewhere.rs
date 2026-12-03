//! Settings' search in the app on A finding what's only on B, another of your computers (#5285):
//! two real boxes joined as a real setup joins (`kuvo_box/tests/two_computers/harness.rs`), each
//! searched by its own box, B's reached over the relay as Settings reaches it.
//!
//! Needs `node` and the box built (`scripts/cargo-box.sh build -p kuvo-box`), as `two_computers`.

#[path = "../../kuvo_box/tests/two_computers/harness.rs"]
mod harness;

use std::time::{Duration, Instant};

use gpui::{AppContext as _, Context, Entity, IntoElement, Modifiers, ParentElement, Render, Styled, TestAppContext, VisualTestContext, Window, div, px, size};
use harness::TwoComputers;
use kuvo::areas::Reading;
use kuvo::settings::{Pick, SettingsView};
use kuvo_ui::{Appearance, Theme};

struct Host {
    settings: Entity<SettingsView>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sidebar = self.settings.update(cx, |settings, cx| settings.sidebar(cx));
        div().size_full().flex().child(div().w(px(272.)).h_full().child(sidebar)).child(div().flex_1().h_full().child(self.settings.clone()))
    }
}

/// Lets the window, the clock and the link's threads go on until `check` holds.
fn until(cx: &mut VisualTestContext, what: &str, within: Duration, check: impl Fn(&mut VisualTestContext) -> bool) {
    let deadline = Instant::now() + within;
    loop {
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        if check(cx) {
            return;
        }
        assert!(Instant::now() < deadline, "waited {within:?} for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[gpui::test]
fn a_setting_only_on_b_is_found_from_as_page_and_opens_on_bs(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let two = TwoComputers::start();
    // Full Access is confirmed on A only. B's local default-mode setting still explains
    // that it must first be confirmed in a conversation, words that aren't on A's page.
    let client = two.app();
    client.allow_full_access().expect("confirm Full Access on A");
    let b = two.b_from_a();
    let line = "Full Access is offered once you've confirmed it in one.";
    let here = client.settings_page("permissions").expect("A's Permissions");
    assert!(here.groups.iter().flat_map(|group| &group.rows).any(|row| row.id == "default-mode" && row.line.as_deref().is_some_and(|text| !text.contains(line))), "A has confirmed Full Access");
    harness::until("B's local default mode", Duration::from_secs(30), || b.settings_page("permissions").ok().filter(|page| page.groups.iter().flat_map(|group| &group.rows).any(|row| row.id == "default-mode" && row.line.as_deref().is_some_and(|text| text.ends_with(line)))));
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let computers = client.computers().expect("your computers, as A lists them");
    let b_name = computers.iter().find(|computer| computer.key == two.b.key).expect("B among them").name.clone();
    let (host, cx) = cx.add_window_view(|_, cx| {
        let settings = cx.new(|cx| SettingsView::new(client, true, cx));
        cx.subscribe(&settings, |host: &mut Host, _, pick: &Pick, cx| host.settings.update(cx, |settings, cx| settings.set_place(&pick.place, cx))).detach();
        Host { settings }
    });
    cx.simulate_resize(size(px(1280.), px(1000.)));
    let view = host.read_with(cx, |host, _| host.settings.clone());
    // The app on A, A's Permissions open.
    view.update(cx, |view, cx| {
        view.set_computers(Reading::Ready(computers), cx);
        view.set_place("box//permissions", cx);
        view.shown(cx);
    });
    until(cx, "A's Permissions", Duration::from_secs(30), |cx| view.read_with(cx, |view, _| view.page_rows().iter().any(|row| row == "row-default-mode")));

    let search = cx.debug_bounds("settings-search").expect("the search");
    cx.simulate_click(search.center(), Modifiers::default());
    cx.simulate_input("offered once");
    let found = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.page_rows().into_iter().find(|row| row == &format!("found-{}-permissions-default-mode", two.b.key)));
    until(cx, "B's default mode among what's found", Duration::from_secs(30), |cx| found(cx).is_some());
    assert!(view.read_with(cx, |view, _| view.found_groups()).contains(&format!("{b_name} › Permissions")));
    assert!(!view.read_with(cx, |view, _| view.page_rows()).iter().any(|row| row.starts_with("found-here-permissions-")), "not on A");

    // Opened: B's Permissions, at its default-mode row.
    let row = found(cx).unwrap();
    let at = cx.debug_bounds(Box::leak(row.clone().into_boxed_str())).expect("the result drawn");
    cx.simulate_click(at.center(), Modifiers::default());
    until(cx, "B's Permissions, with its local default mode", Duration::from_secs(30), |cx| view.read_with(cx, |view, _| view.place() == format!("box/{}/permissions", two.b.key) && view.page_words().contains(line)));
    assert_eq!(view.read_with(cx, |view, _| view.computer_name()), b_name);
    assert!(!view.read_with(cx, |view, _| view.is_searching()));
    // At its row: the default-mode row is drawn.
    until(cx, "B's default-mode row on screen", Duration::from_secs(10), |cx| cx.debug_bounds("row-default-mode").is_some());
}
