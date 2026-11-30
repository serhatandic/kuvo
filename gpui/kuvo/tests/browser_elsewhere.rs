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
}
