//! The side panel's browser in the app on A, showing the browser of B, another of your computers
//! (#5240): two real boxes joined as a real setup joins (`kuvo_box/tests/two_computers/harness.rs`),
//! B's browser a real Chrome for Testing, the panel's own view drawing what B sends over the relay
//! and sending B what's typed in its address bar.
//!
//! Needs a Chrome for Testing build as a box keeps one (`chromium-version` beside it), given as
//! `KUVO_TEST_CHROME_BUILD`, so it's run by name: `cargo test -p kuvo --test browser_elsewhere --
//! --ignored`. (Without a browser, B's socket reaching A is checked in `kuvo_box/tests/two_computers`.)

#[path = "../../kuvo_box/tests/two_computers/harness.rs"]
mod harness;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use harness::TwoComputers;
use kuvo::browser_view::{BrowserState, BrowserView};
use kuvo_ui::{Appearance, Theme};

/// A page of this test's own, on 127.0.0.1, until the test ends: its address, and how many times
/// it was asked for.
fn page(title: &'static str) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://127.0.0.1:{}/", listener.local_addr().unwrap().port());
    let asked = Arc::new(AtomicUsize::new(0));
    let counted = asked.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            counted.fetch_add(1, Ordering::SeqCst);
            let mut asked = [0u8; 4096];
            let _ = stream.read(&mut asked);
            let body = format!("<!doctype html><title>{title}</title><h1 style=\"font-size:80px\">{title}</h1>");
            let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        }
    });
    (address, asked)
}

/// Lets the window and the link's threads go on until `check` holds, failing after `within`.
fn until(cx: &mut VisualTestContext, what: &str, within: Duration, check: impl Fn(&mut VisualTestContext) -> bool) {
    let deadline = Instant::now() + within;
    loop {
        cx.run_until_parked();
        if check(cx) {
            return;
        }
        assert!(Instant::now() < deadline, "waited {within:?} for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn drawn(view: &Entity<BrowserView>, cx: &mut VisualTestContext) -> Option<u64> {
    view.read_with(cx, |view, _| view.drawn_frame())
}

#[gpui::test]
#[ignore = "needs KUVO_TEST_CHROME_BUILD, a Chrome for Testing build"]
fn bs_browser_streams_its_pages_into_the_panel_on_a_and_goes_where_its_told(cx: &mut TestAppContext) {
    let build = std::env::var_os("KUVO_TEST_CHROME_BUILD").map(PathBuf::from).expect("KUVO_TEST_CHROME_BUILD: a Chrome for Testing build");
    cx.executor().allow_parking();
    let two = TwoComputers::with_browser(&build);
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    // The panel's browser for a conversation on B, as the app on A makes it.
    let client = two.b_from_a();
    let window = cx.add_window(move |_, cx| BrowserView::new(client, false, cx));
    let view = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(600.), px(440.)));

    let seen = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| format!("{:?}, pages {:?}, drawn {:?}", view.state(), view.pages(), view.drawn_frame())) + &format!(", bar shown {}", cx.debug_bounds("browser-bar").is_some());
    let deadline = Instant::now() + Duration::from_secs(60);
    while drawn(&view, cx).is_none() {
        cx.run_until_parked();
        assert!(Instant::now() < deadline, "no picture of B's browser drawn on A: {}", seen(cx));
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(view.read_with(cx, |view, _| view.state()), BrowserState::Open);
    let first = drawn(&view, cx).unwrap();

    // An address typed in the panel's bar on A: B's browser goes there, and A shows its page.
    let (address, asked) = page("Served for B");
    let bar = cx.debug_bounds("browser-address").expect("the address bar");
    cx.simulate_click(bar.center(), Modifiers::default());
    cx.simulate_input(&address);
    cx.simulate_keystrokes("enter");
    let url = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.page().map(|page| page.url.clone()));
    until(cx, "B's browser at the address typed on A", Duration::from_secs(30), |cx| url(cx).as_deref() == Some(address.as_str()));
    assert!(asked.load(Ordering::SeqCst) > 0, "B's browser asked for the page");
    assert_eq!(view.read_with(cx, |view, cx| view.address().read(cx).text().to_owned()), address.trim_start_matches("http://").trim_end_matches('/'));
    until(cx, "a picture of B's new page drawn on A", Duration::from_secs(30), |cx| drawn(&view, cx).is_some_and(|frame| frame > first));
    // The tab is named after the page once it's read, and keeps that name, not its host.
    until(cx, "the tab named after B's page", Duration::from_secs(30), |cx| view.read_with(cx, |view, _| view.title()) == "Served for B");
    let settle = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < settle {
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |view, _| view.title()), "Served for B", "the tab went back to another name");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[gpui::test]
#[ignore = "needs KUVO_TEST_CHROME_BUILD, a Chrome for Testing build"]
fn two_panel_browser_tabs_keep_their_pages_and_close_only_their_own_target(app: &mut TestAppContext) {
    use kuvo::panel::{Kind, SidePanel};
    let build = std::env::var_os("KUVO_TEST_CHROME_BUILD").map(PathBuf::from).expect("Chrome build");
    app.executor().allow_parking();
    let two = TwoComputers::with_browser(&build);
    app.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = two.b_from_a();
    client.connect().unwrap();
    let window = app.add_window(move |_, cx| {
        let mut panel = SidePanel::new(client, false, cx);
        panel.set_shown(true, cx);
        panel.open(Kind::Browser(0), cx);
        panel
    });
    let panel = window.root(app).unwrap();
    let cx = VisualTestContext::from_window(window.into(), app).into_mut();
    cx.simulate_resize(size(px(600.), px(440.)));
    let selected = |cx: &mut VisualTestContext| panel.read_with(cx, |panel, _| panel.browser());
    let target = |cx: &mut VisualTestContext| selected(cx).and_then(|view| view.read_with(cx, |view, _| view.page().map(|p| p.target_id.clone())));
    let navigate = |cx: &mut VisualTestContext, title| {
        let (address, asked) = page(title);
        let view = selected(cx).unwrap();
        let field = view.read_with(cx, |view, _| view.address().clone());
        // Submit through the address field's real event, independently of window
        // focus: this scenario guards the panel's target routing, not typing.
        field.update(cx, |field, cx| {
            field.set_text(&address, cx);
            cx.emit(kuvo_ui::TextFieldEvent::Submit(address.clone()));
        });
        until(cx, title, Duration::from_secs(30), |cx| selected(cx).unwrap().read_with(cx, |view, _| view.page().is_some_and(|p| p.url == address)));
        assert!(asked.load(Ordering::SeqCst) > 0, "the selected browser requested {title}");
        address
    };
    until(cx, "first browser page", Duration::from_secs(60), |cx| target(cx).is_some());
    let first_id = panel.read_with(cx, |p, _| p.active().unwrap().id);
    let first = target(cx).unwrap();
    let first_address = navigate(cx, "First page");
    panel.update(cx, |p, cx| { p.open_new(cx); p.replace_active(Kind::Browser(0), cx); });
    until(cx, "second browser page", Duration::from_secs(60), |cx| target(cx).is_some());
    let second = target(cx).unwrap();
    assert_ne!(first, second, "a new panel browser must have its own Chrome target");
    let second_address = navigate(cx, "Second page");
    panel.update(cx, |p, cx| p.select(first_id, cx));
    assert_eq!(target(cx).as_deref(), Some(first.as_str()));
    assert_eq!(selected(cx).unwrap().read_with(cx, |v, _| v.page().unwrap().url.clone()), first_address);
    // Dropping a window isn't a tab close. A new panel, as after an app restart,
    // gets both personal tabs back from the same computer.
    drop(panel);
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
    let client = two.b_from_a();
    client.connect().unwrap();
    let window = app.add_window(move |_, cx| {
        let mut panel = SidePanel::new(client, false, cx);
        panel.set_shown(true, cx);
        panel
    });
    let panel = window.root(app).unwrap();
    let cx = VisualTestContext::from_window(window.into(), app).into_mut();
    cx.simulate_resize(size(px(600.), px(440.)));
    let tabs = |cx: &mut VisualTestContext| panel.read_with(cx, |panel, _| {
        panel.strip().unwrap().tabs().iter().filter(|tab| matches!(tab.kind, Kind::Browser(_))).map(|tab| tab.id).collect::<Vec<_>>()
    });
    until(cx, "both personal tabs restored", Duration::from_secs(60), |cx| tabs(cx).len() == 2);
    let ids = tabs(cx);
    let selected = |cx: &mut VisualTestContext| panel.read_with(cx, |panel, _| panel.browser());
    let target = |cx: &mut VisualTestContext| selected(cx).and_then(|view| view.read_with(cx, |v, _| v.page().map(|p| p.target_id.clone())));
    panel.update(cx, |p, cx| p.select(ids[0], cx));
    until(cx, "first page restored", Duration::from_secs(30), |cx| target(cx).as_deref() == Some(first.as_str()));
    panel.update(cx, |p, cx| p.select(ids[1], cx));
    until(cx, "second page restored", Duration::from_secs(30), |cx| target(cx).as_deref() == Some(second.as_str()));
    assert_eq!(selected(cx).unwrap().read_with(cx, |v, _| v.page().unwrap().url.clone()), second_address);
    panel.update(cx, |p, cx| { p.select(ids[0], cx); p.close(ids[1], cx); });
    until(cx, "only second target closed", Duration::from_secs(30), |cx| selected(cx).unwrap().read_with(cx, |v, _| v.pages().page(&second).is_none()));
    assert_eq!(target(cx).as_deref(), Some(first.as_str()));
    assert_eq!(selected(cx).unwrap().read_with(cx, |v, _| v.page().unwrap().url.clone()), first_address);
    assert_eq!(tabs(cx).len(), 1);
}

#[gpui::test]
#[ignore = "needs KUVO_TEST_CHROME_BUILD, a Chrome for Testing build"]
fn the_new_tab_field_opens_an_address_or_search_in_a_fresh_browser_tab(app: &mut TestAppContext) {
    use kuvo::panel::{Kind, Place, SidePanel};
    let build = std::env::var_os("KUVO_TEST_CHROME_BUILD").map(PathBuf::from).expect("Chrome build");
    app.executor().allow_parking();
    let (address, first_requests) = page("Typed address");
    let (search, search_requests) = page("Search results");
    let two = TwoComputers::with_browser_search(&build, &format!("{search}?q=%s"));
    app.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = two.b_from_a();
    client.connect().unwrap();
    let directory = two.b.home.to_string_lossy().into_owned();
    let window = app.add_window(move |_, cx| {
        let mut panel = SidePanel::new(client, false, cx);
        panel.set_conversation_on(None, Some(Place { directory, session: None }), None, false, cx);
        panel.set_shown(true, cx);
        panel
    });
    let panel = window.root(app).unwrap();
    let cx = VisualTestContext::from_window(window.into(), app).into_mut();
    cx.simulate_resize(size(px(600.), px(600.)));
    cx.run_until_parked();
    let submit = |cx: &mut VisualTestContext, text: &str| {
        let field = panel.read_with(cx, |panel, _| panel.search().clone());
        field.update(cx, |field, cx| field.set_text(text, cx));
        cx.run_until_parked();
        assert!(panel.read_with(cx, |panel, _| panel.found().is_none()), "typing does not search files");
        assert_eq!(field.read_with(cx, |field, _| field.placeholder_text().to_owned()), "Search the web or type an address");
        field.update(cx, |_, cx| cx.emit(kuvo_ui::TextFieldEvent::Submit(text.to_owned())));
        cx.run_until_parked();
        assert!(panel.read_with(cx, |panel, _| matches!(panel.active().unwrap().kind, Kind::Browser(_))));
    };
    let page = |cx: &mut VisualTestContext| panel.read_with(cx, |panel, cx| {
        panel.browser()?.read(cx).page().map(|page| (page.target_id.clone(), page.url.clone()))
    });
    submit(cx, &address);
    until(cx, "typed address in its new browser", Duration::from_secs(60), |cx| page(cx).is_some_and(|(_, url)| url == address));
    let first_id = panel.read_with(cx, |panel, _| panel.active().unwrap().id);
    let first = page(cx).unwrap().0;
    assert!(first_requests.load(Ordering::SeqCst) > 0);
    panel.update(cx, |panel, cx| panel.open_new(cx));
    submit(cx, "rust documentation");
    let expected = format!("{search}?q=rust%20documentation");
    until(cx, "local search engine in another browser tab", Duration::from_secs(60), |cx| page(cx).is_some_and(|(_, url)| url == expected));
    assert!(search_requests.load(Ordering::SeqCst) > 0);
    assert_ne!(page(cx).unwrap().0, first);
    panel.update(cx, |panel, cx| panel.select(first_id, cx));
    assert_eq!(page(cx), Some((first, address)));
}
