//! Settings in the app on A, with B another of your computers: two real boxes joined as a real setup
//! joins (`kuvo_box/tests/two_computers/harness.rs`), B's reached over the relay as Settings reaches
//! it. Its search finding what's only on B (#5285), and each computer's integration token (#5961).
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

fn click(cx: &mut VisualTestContext, selector: &str) {
    until(cx, selector, Duration::from_secs(30), |cx| cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str())).is_some());
    let at = cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str())).unwrap();
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

fn drawn(cx: &mut VisualTestContext, selector: &str) -> bool {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str())).is_some()
}

/// The token in the open sheet, as it's there now (none: no sheet is open).
fn in_the_sheet(view: &Entity<SettingsView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, cx| view.form().map(|form| form.read(cx).values(cx)["token"].as_str().unwrap_or_default().to_owned()))
}

/// Both computers' tokens listed on the Vault page shown: its folded line, opened once the page has
/// read them (until then the same line says it's reading).
fn open_tokens(view: &Entity<SettingsView>, cx: &mut VisualTestContext, row: &str) {
    until(cx, "both tokens on the page", Duration::from_secs(60), |cx| view.read_with(cx, |view, _| view.row_title("row-integration-tokens")).as_deref() == Some("2 integration tokens"));
    click(cx, "row-integration-tokens");
    until(cx, "the tokens' line open", Duration::from_secs(10), |cx| drawn(cx, row));
}

/// The same integration with a token of its own on A and on B. The app on A shows A's over the Vault
/// page after the check; B's has nothing to show, from A's page or from B's own. Turned to B, or to
/// B's row, while A's token is being read: the late answer shows nowhere.
#[gpui::test]
fn each_computers_integration_token_shows_only_on_its_own_and_never_after_a_switch(cx: &mut TestAppContext) {
    use kuvo::confirm_you::{Answer, SeeValues};
    use kuvo::settings::{Act, At};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    cx.executor().allow_parking();
    let two = TwoComputers::start();
    let (on_a, on_b) = ("dummy-a-5961-only-for-this-test", "dummy-b-5961-only-for-this-test");
    let app = two.integration_tokens(on_a, on_b);
    let (row_a, row_b) = (format!("row-integration-{app}-{}", two.a.key), format!("row-integration-{app}-{}", two.b.key));
    let client = two.app();
    let computers = harness::until("both tokens on A's page", Duration::from_secs(60), || {
        let page = client.settings_page("vault").ok()?;
        let kept = page.rows().filter(|row| row.integration.as_deref() == Some(app)).count() == 2 && page.row(&row_a["row-".len()..])?.actions.first()?.form.as_ref()?.fields[0].shows.is_some();
        kept.then(|| client.computers().ok()).flatten()
    });
    let b_row = client.settings_page("vault").unwrap().row(&row_b["row-".len()..]).cloned().unwrap();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    // Touch ID's stand-in: never the system's. Each is a fresh check, counted as it's asked.
    let asked = Arc::new(AtomicUsize::new(0));
    let check = |cx: &mut VisualTestContext| {
        let count = asked.clone();
        cx.update(|_, cx| cx.set_global(SeeValues::new(move |_: &str| { count.fetch_add(1, Ordering::SeqCst); Answer::Yes }, Instant::now)));
    };
    let (host, cx) = cx.add_window_view(|_, cx| Host { settings: cx.new(|cx| SettingsView::new(client, true, cx)) });
    cx.simulate_resize(size(px(1280.), px(2400.)));
    let view = host.read_with(cx, |host, _| host.settings.clone());
    check(cx);
    view.update(cx, |view, cx| {
        view.set_computers(Reading::Ready(computers), cx);
        view.set_place("box//vault", cx);
        view.shown(cx);
    });
    open_tokens(&view, cx, &row_a);
    click(cx, &row_a);
    assert_eq!(in_the_sheet(&view, cx).as_deref(), Some(""), "nothing read as it opens");
    click(cx, "settings-form-token-show");
    until(cx, "A's token", Duration::from_secs(30), |cx| in_the_sheet(&view, cx).as_deref() == Some(on_a));
    assert_eq!(view.read_with(cx, |view, _| view.place()), "box//vault");
    click(cx, "settings-form-cancel");
    click(cx, &row_b);
    assert!(drawn(cx, "settings-form") && !drawn(cx, "settings-form-token-show"), "B's isn't shown on A");
    assert_eq!(in_the_sheet(&view, cx).as_deref(), Some(""));
    click(cx, "settings-form-cancel");

    // A's token asked for, the check passed and the value read, its answer on its way to the sheet.
    let on_its_way = |cx: &mut VisualTestContext| {
        click(cx, &row_a);
        check(cx);
        let before = asked.load(Ordering::SeqCst);
        view.update(cx, |view, cx| view.form().expect("A's sheet").clone().update(cx, |form, cx| form.show_or_hide("token", cx)));
        while asked.load(Ordering::SeqCst) == before {
            assert!(cx.executor().tick(), "the check is asked");
        }
        assert_eq!(in_the_sheet(&view, cx).as_deref(), Some(""), "not in the sheet yet");
    };
    // Everything that's left goes on, a step at a time: no token is in a sheet at any of them.
    let nothing_shows = |cx: &mut VisualTestContext| {
        for _ in 0..20_000 {
            assert!(in_the_sheet(&view, cx).is_none_or(|token| token.is_empty()), "a late token shows");
            if !cx.executor().tick() {
                break;
            }
        }
    };
    // (With the sheet left open, it does arrive.)
    on_its_way(cx);
    until(cx, "the answer on its way", Duration::from_secs(10), |cx| in_the_sheet(&view, cx).as_deref() == Some(on_a));
    click(cx, "settings-form-cancel");
    on_its_way(cx);
    view.update(cx, |view, cx| view.act(Act::Form { at: At::of("vault", &b_row), action: "show".into(), form: b_row.actions[0].form.clone().unwrap().into() }, cx));
    nothing_shows(cx);
    assert!(drawn(cx, "settings-form") && in_the_sheet(&view, cx).as_deref() == Some(""), "B's sheet, without A's token");
    click(cx, "settings-form-cancel");

    on_its_way(cx);
    view.update(cx, |view, cx| view.set_place(&format!("box/{}/vault", two.b.key), cx));
    nothing_shows(cx);
    assert!(in_the_sheet(&view, cx).is_none(), "A's sheet went with its page");
    // B's own page, from A: its own token has nothing to show here either.
    open_tokens(&view, cx, &row_b);
    for row in [&row_b, &row_a] {
        click(cx, row);
        assert!(drawn(cx, "settings-form") && !drawn(cx, "settings-form-token-show"), "no value is read over the relay");
        assert_eq!(in_the_sheet(&view, cx).as_deref(), Some(""));
        click(cx, "settings-form-cancel");
    }
    view.update(cx, |view, cx| view.set_place("box//vault", cx));
    nothing_shows(cx);
    assert!(in_the_sheet(&view, cx).is_none(), "nor is it there on the way back");
}
