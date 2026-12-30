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
use serde_json::json;

/// A page of this test's own, on 127.0.0.1, until the test ends: its address, and how many times
/// it was asked for.
fn page(title: &'static str) -> (String, Arc<AtomicUsize>) {
    serve(format!("<!doctype html><title>{title}</title><h1 style=\"font-size:80px\">{title}</h1>"))
}

fn serve(body: String) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://127.0.0.1:{}/", listener.local_addr().unwrap().port());
    let asked = Arc::new(AtomicUsize::new(0));
    let counted = asked.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            counted.fetch_add(1, Ordering::SeqCst);
            let mut asked = [0u8; 4096];
            let _ = stream.read(&mut asked);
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
    client.connect().unwrap();
    let window = cx.add_window(move |_, cx| BrowserView::new(client, false, cx));
    let view = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(600.), px(440.)));

    until(cx, "the browser overview", Duration::from_secs(60), |cx| {
        cx.debug_bounds("browser-overview").is_some()
    });
    assert_eq!(view.read_with(cx, |view, _| view.state()), BrowserState::Open);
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
    until(cx, "a picture of B's new page drawn on A", Duration::from_secs(30), |cx| drawn(&view, cx).is_some());
    // The tab is named after the page once it's read, and keeps that name, not its host.
    until(cx, "the tab named after B's page", Duration::from_secs(30), |cx| {
        view.read_with(cx, |view, _| view.page().unwrap().title.clone()) == "Served for B"
    });
    let settle = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < settle {
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |view, _| view.page().unwrap().title.clone()),
            "Served for B",
            "the tab went back to another name"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[gpui::test]
#[ignore = "needs KUVO_TEST_CHROME_BUILD, a Chrome for Testing build"]
fn one_browser_panel_keeps_both_pages_and_closes_only_the_selected_target(app: &mut TestAppContext) {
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
    let click = |cx: &mut VisualTestContext, id: String| {
        let id = Box::leak(id.into_boxed_str());
        until(cx, "tab control", Duration::from_secs(60), |cx| {
            cx.debug_bounds(id).is_some()
        });
        let center = cx.debug_bounds(id).unwrap().center();
        cx.simulate_click(center, Modifiers::default());
        cx.run_until_parked();
    };
    until(cx, "overview", Duration::from_secs(60), |cx| {
        cx.debug_bounds("browser-overview").is_some()
    });
    let first_address = navigate(cx, "First page");
    let first = target(cx).unwrap();
    click(cx, "browser-overview-button".into());
    cx.simulate_resize(size(px(600.), px(1000.)));
    cx.run_until_parked();
    click(cx, "browser-new-tab".into());
    until(cx, "a fresh browser tab", Duration::from_secs(30), |cx| {
        target(cx).is_some_and(|id| id != first) && cx.debug_bounds("browser-overview").is_none()
    });
    let second_address = navigate(cx, "Second page");
    let second = target(cx).unwrap();
    assert_ne!(first, second);
    click(cx, "browser-overview-button".into());
    click(cx, format!("browser-tab-{first}"));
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
        panel.open(Kind::Browser(0), cx);
        panel
    });
    let panel = window.root(app).unwrap();
    let cx = VisualTestContext::from_window(window.into(), app).into_mut();
    cx.simulate_resize(size(px(600.), px(1100.)));
    let browser = panel.read_with(cx, |p, _| p.browser().unwrap());
    until(cx, "both tabs restored", Duration::from_secs(60), |cx| {
        browser.read_with(cx, |view, _| {
            view.pages().page(&first).is_some_and(|p| p.url == first_address)
                && view.pages().page(&second).is_some_and(|p| p.url == second_address)
        })
    });
    let selector: &'static str = Box::leak(format!("browser-tab-{second}").into_boxed_str());
    let center = cx.debug_bounds(selector).unwrap().center();
    cx.simulate_mouse_move(center, None, Modifiers::default());
    cx.run_until_parked();
    click(cx, format!("close-{second}"));
    until(cx, "only second target closed", Duration::from_secs(30), |cx| {
        browser.read_with(cx, |v, _| v.pages().page(&second).is_none())
    });
    assert!(browser.read_with(cx, |v, _| v.pages().page(&first).is_some()));
    assert_eq!(panel.read_with(cx, |p, _| p.strip().unwrap().tabs().len()), 1);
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
    assert_eq!(panel.read_with(cx, |p, _| p.active().unwrap().id), first_id);
    assert!(panel.read_with(cx, |p, cx| {
        p.browser()
            .unwrap()
            .read(cx)
            .pages()
            .page(&first)
            .is_some_and(|p| p.url == address)
    }));
}

/// A watches a green form on B while a second conversation works in red pages in
/// the same Chrome. Each page reports the clicks and keys it actually received.
#[gpui::test]
#[ignore = "needs KUVO_TEST_CHROME_BUILD, a Chrome for Testing build"]
fn another_conversations_browser_tools_leave_the_panel_and_its_input_on_our_page(app: &mut TestAppContext) {
    use kuvo::panel::{Kind, SidePanel};

    let build = PathBuf::from(std::env::var_os("KUVO_TEST_CHROME_BUILD").unwrap());
    app.executor().allow_parking();
    let two = TwoComputers::with_browser(&build);
    for session in ["ses_form", "ses_other"] {
        two.agents("B", "agents.seed", json!([session, {"directory":two.b.home}]));
    }
    let tool = |name: &str, args| two.agents("B", "agents.browser", json!(["ses_other", name, args]));
    let form = |name: &str, color: &str| serve(format!(r#"<!doctype html><title>{name}</title>
        <button style="position:fixed;inset:0;border:0;outline:none;background:{color}">{name}</button>
        <script>onclick=()=>document.title+='!';onkeydown=e=>document.title+=e.key</script>"#)).0;
    let mine = form("Form", "lime");
    let other = form("Other", "red");
    let next = form("Next", "red");
    app.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = two.b_from_a();
    client.connect().unwrap();
    let window = app.add_window(move |_, cx| {
        let mut panel = SidePanel::new(client, false, cx);
        panel.set_conversation_on(Some("ses_form".into()), None, None, false, cx);
        panel.set_shown(true, cx);
        panel.open(Kind::Browser(0), cx);
        panel
    });
    let panel = window.root(app).unwrap();
    let cx = VisualTestContext::from_window(window.into(), app).into_mut();
    cx.simulate_resize(size(px(600.), px(480.)));
    let view = panel.read_with(cx, |panel, _| panel.browser().unwrap());
    view.update(cx, |view, cx| view.open_address(mine.clone(), cx));
    let green = |view: &BrowserView| view.page_pixels().is_some_and(|p| p[1] > 200 && p[2] < 50);
    let wait = Duration::from_secs(30);
    until(cx, "the green form", wait, |cx| view.read_with(cx, |v, _| {
        green(v) && v.page().is_some_and(|p| p.url == mine && p.title == "Form")
    }));
    let target = view.read_with(cx, |v, _| v.page().unwrap().target_id.clone());
    // Check every notified picture and address, including changes between tool calls.
    let selected = target.clone();
    let _watch = cx.update(|_, cx| cx.observe(&view, move |view, cx| {
        let v = view.read(cx);
        assert_eq!(v.page().map(|p| &p.target_id), Some(&selected));
        assert_eq!(v.address().read(cx).text(), mine.trim_start_matches("http://").trim_end_matches('/'));
        assert!(green(v), "unexpected frame {:?} with pixel {:?}, active {:?}, title {:?}",
            v.drawn_frame(), v.page_pixels().map(|p| &p[..4]), v.pages().active, v.page().unwrap().title);
    }));
    let opened = |cx: &mut VisualTestContext, url: &str| {
        until(cx, "the other conversation's tab", wait, |cx| {
            view.read_with(cx, |v, _| v.pages().pages.iter().any(|p| p.url == url && p.session.as_deref() == Some("ses_other")))
        });
    };
    let input = |cx: &mut VisualTestContext, key: &str, expected: &str| {
        let point = cx.debug_bounds("browser-page").unwrap().center();
        cx.simulate_click(point, Modifiers::default());
        cx.simulate_input(key);
        until(cx, "the page reporting the key", wait, |cx| {
            view.read_with(cx, |v, _| v.pages().pages.iter().any(|p| p.title.ends_with(key)))
        });
        view.read_with(cx, |v, cx| {
            let received = v.pages().pages.iter().find(|p| p.title.ends_with(key)).unwrap();
            assert_eq!(received.title, expected, "address {:?}, green picture = {}, input reached {}",
                v.address().read(cx).text(), green(v), received.url);
        });
    };
    tool("browser_new_tab", json!({"url":other}));
    opened(cx, &other);
    until(cx, "a picture of the selected tab", wait, |cx| view.read_with(cx, |v, _| v.page_pixels().is_some()));
    input(cx, "a", "Form!a");
    let number = view.read_with(cx, |v, _| v.pages().pages.iter().position(|p| p.url == other).unwrap() + 1);
    tool("browser_new_tab", json!({"url":next}));
    opened(cx, &next);
    let snapshot = tool("browser_tabs", json!({"action":"switch", "tab":number}));
    let index: u32 = snapshot.as_str().unwrap().lines().find(|line| line.starts_with('[') && line.contains("Other"))
        .unwrap().split_once(']').unwrap().0[1..].parse().unwrap();
    input(cx, "b", "Form!a!b");
    tool("browser_click", json!({"index":index}));
    until(cx, "the agent's click", wait, |cx| {
        view.read_with(cx, |v, _| v.pages().pages.iter().any(|p| p.url == other && p.title == "Other!"))
    });
    // A local panel brings the form to the front again. A screenshot now
    // activates the agent's tab, even though the agent didn't ask to switch.
    let local = two.on_b().open_browser_view().unwrap();
    local.ask(&kuvo_box::browser_view::Command::PanelView {
        target_id: target.clone(), width: 600, height: 400, scale: 1.,
        session: Some("ses_form".into()), follow: false,
    }).unwrap();
    until(cx, "the form active again on B", wait, |cx| {
        view.read_with(cx, |v, _| v.pages().active.as_ref() == Some(&target))
    });
    tool("browser_screenshot", json!({}));
    until(cx, "the agent's tab active on B", wait, |cx| {
        view.read_with(cx, |v, _| v.pages().active.as_ref().and_then(|id| v.pages().page(id)).is_some_and(|p| p.url == other))
    });
    input(cx, "c", "Form!a!b!c");
    local.close();
    // With the other agent still in front, our agent should find the form
    // shared over the relay. It must not create or switch us to an empty tab.
    two.agents("B", "agents.browser", json!(["ses_form", "browser_screenshot", {}]));
    until(cx, "our agent back on the shared form", wait, |cx| {
        view.read_with(cx, |v, _| v.pages().active.as_ref() == Some(&target))
    });
    input(cx, "d", "Form!a!b!c!d");
}
