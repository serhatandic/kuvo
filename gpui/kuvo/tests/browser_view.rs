//! A computer's browser in the side panel as someone uses it, against the stand-in box (nothing real
//! is reached, nothing waits on a clock): its pages' facts drawn as the address and the tab's name,
//! a picture drawn as it comes and the box told only once it's drawn, clicks and the wheel sent at
//! the page's own coordinates through a letterboxed picture, an address typed and sent, and what
//! can't be shown said plainly. Events go through the window, as the platform sends them.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{Entity, Focusable as _, Modifiers, ScrollDelta, ScrollEvent, ScrollSource, TestAppContext, TouchPhase, VisualTestContext, point, px, size};
use kuvo::browser_view::{BrowserEvent, BrowserState, BrowserView};
use kuvo::stand_in::{Replies, StandIn};
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;

fn page(id: &str, url: &str, title: &str) -> Value {
    json!({ "targetId": id, "url": url, "title": title, "opener": null, "session": null, "loading": false, "canGoBack": true, "canGoForward": false, "working": false, "held": false })
}

/// A machine's box, its browser running with one page open.
fn machine() -> StandIn {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    stand_in.browser_pages(json!({ "active": "P", "pages": [page("P", "https://example.com/agent", "Example Domain")] }));
    stand_in
}

/// The browser on its own in a window 600 wide, its page drawn under its 40-point bar, as the panel
/// shows it.
fn open<'a>(cx: &'a mut TestAppContext, stand_in: &StandIn) -> (Entity<BrowserView>, &'a mut VisualTestContext) {
    open_with(cx, stand_in, false)
}

fn open_with<'a>(cx: &'a mut TestAppContext, stand_in: &StandIn, live: bool) -> (Entity<BrowserView>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in.clone());
    // Read optional features before constructing the view, even when testing an offline computer.
    let _ = client.connect();
    let window = cx.add_window(move |_, cx| BrowserView::new(client, live, cx));
    let view = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(600.), px(440.)));
    view.update_in(cx, |view, window, cx| window.focus(&view.focus_handle(cx), cx));
    cx.run_until_parked();
    (view, cx)
}

/// A JPEG `width` by `height`, of one colour.
fn jpeg(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    let picture = image::RgbImage::from_pixel(width, height, image::Rgb([40, 120, 220]));
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 80).encode_image(&picture).unwrap();
    bytes
}

/// The box sends picture `frame_id` of page P, `width` by `height`.
fn frame(stand_in: &StandIn, frame_id: u64, width: u32, height: u32) {
    stand_in.browser_frame(json!({ "targetId": "P", "frameId": frame_id, "width": width, "height": height, "scrollX": 0, "scrollY": 0 }), &jpeg(width, height));
}

fn state(view: &Entity<BrowserView>, cx: &mut VisualTestContext) -> BrowserState {
    view.read_with(cx, |view, _| view.state())
}

fn address(view: &Entity<BrowserView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |view, cx| view.address().read(cx).text().to_owned())
}

fn events(view: &Entity<BrowserView>, cx: &mut VisualTestContext) -> Rc<RefCell<Vec<BrowserEvent>>> {
    let heard = Rc::new(RefCell::new(Vec::new()));
    let kept = heard.clone();
    cx.update(|_, cx| cx.subscribe(view, move |_, event: &BrowserEvent, _| kept.borrow_mut().push(event.clone())).detach());
    heard
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

/// The mouse events the page was sent, as `(type, x, y)`.
fn mouse(stand_in: &StandIn) -> Vec<(String, f64, f64)> {
    stand_in
        .browser_sent_of("Kuvo.input")
        .into_iter()
        .filter(|input| input["kind"] == "mouse")
        .map(|input| (input["type"].as_str().unwrap().to_owned(), input["x"].as_f64().unwrap(), input["y"].as_f64().unwrap()))
        .collect()
}

#[gpui::test]
fn pages_arrive_and_the_page_shows_its_address_and_names_its_tab(cx: &mut TestAppContext) {
    let stand_in = machine();
    let (view, cx) = open(cx, &stand_in);
    assert_eq!(state(&view, cx), BrowserState::Open);
    assert_eq!(address(&view, cx), "example.com/agent");
    assert_eq!(view.read_with(cx, |view, _| view.title()), "Example Domain");

    // Pictures are asked for at the size the page is drawn, under the bar.
    let area = cx.debug_bounds("browser-page").unwrap();
    let bar = cx.debug_bounds("browser-bar").unwrap();
    assert_eq!((bar.size.height, area.size), (px(40.), size(px(600.), px(400.))));
    let asked = stand_in.browser_sent_of("Kuvo.view");
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!((&asked[0]["targetId"], &asked[0]["width"], &asked[0]["height"]), (&json!("P"), &json!(600), &json!(400)));

    // A page without a title is named for its host, and its tab hears so.
    let heard = events(&view, cx);
    stand_in.browser_pages(json!({ "active": "P", "pages": [page("P", "https://www.kuvo.run/code/docs/", "")] }));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.title()), "kuvo.run");
    assert_eq!(address(&view, cx), "www.kuvo.run/code/docs/");
    assert!(heard.borrow().contains(&BrowserEvent::Changed));
    assert_eq!(stand_in.browser_sent_of("Kuvo.view").len(), 1, "the same page, the same size: not asked again");
}

#[gpui::test]
fn chrome_separate_scans_draw_blue_above_white_without_stripes(cx: &mut TestAppContext) {
    let stand_in = machine();
    let (view, cx) = open(cx, &stand_in);
    // Chrome Page.captureScreenshot, JPEG quality 75, 32×32 white page with a 16px #2040c0
    // band at the top. Chrome sends Y, Cb and Cr in separate baseline scans.
    let jpeg = include_bytes!("fixtures/browser-bands.jpg");
    stand_in.browser_frame(json!({ "targetId": "P", "frameId": 1, "width": 32, "height": 32, "scrollX": 0, "scrollY": 0 }), jpeg);
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.drawn_frame(), Some(1));
        let pixels = view.page_pixels().unwrap();
        assert_eq!(pixels.len(), 32 * 32 * 4);
        // BGRA at the centre of every eight-row block, away from JPEG colour bleed.
        for y in [4, 12, 20, 28] {
            let start = (32 * y + 16) * 4;
            let pixel = &pixels[start..start + 4];
            let expected = if y < 16 { [192, 64, 32, 255] } else { [255; 4] };
            assert!(pixel.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 3), "row {y} drew {pixel:?}, expected {expected:?}");
        }
    });
}

#[gpui::test]
fn a_picture_is_drawn_as_it_comes_and_the_box_hears_only_once_its_drawn(cx: &mut TestAppContext) {
    let stand_in = machine();
    let (view, cx) = open(cx, &stand_in);
    assert!(stand_in.browser_sent_of("Kuvo.frameAck").is_empty());
    frame(&stand_in, 12, 600, 400);
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.drawn_frame()), Some(12));
    assert_eq!(stand_in.browser_sent_of("Kuvo.frameAck"), [json!({ "frameId": 12 })]);

    // Two at once: only the newer is drawn; the older, never drawn, is said dropped, not drawn.
    frame(&stand_in, 13, 600, 400);
    frame(&stand_in, 14, 600, 400);
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.drawn_frame()), Some(14));
    assert_eq!(stand_in.browser_sent_of("Kuvo.frameAck"), [json!({ "frameId": 12 }), json!({ "frameId": 14 })]);
    assert_eq!(stand_in.browser_sent_of("Kuvo.frameDropped"), [json!({ "frameId": 13, "reason": "backpressure" })]);
}

#[gpui::test]
fn the_panel_keeps_its_tab_when_another_view_selects_a_page_and_a_late_picture_arrives(cx: &mut TestAppContext) {
    let stand_in = machine();
    stand_in.browser_overview();
    let pages = |active: &str, id: &str| json!({"active":active,"pages":[
        {"targetId":id,"panelTab":"mine","url":"http://localhost/form"},
        {"targetId":"B","session":"ses_other","url":"http://localhost/jobs"},
        {"targetId":"Q","panelTab":"other","opener":"P","url":"http://localhost/other"}
    ]});
    stand_in.browser_pages(pages("B", "P"));
    let (view, cx) = open(cx, &stand_in);
    click(cx, "browser-tab-P");
    assert_eq!(stand_in.browser_sent_of("Kuvo.view")[0]["follow"], false);
    stand_in.browser_pages(pages("P", "P"));
    frame(&stand_in, 1, 600, 400);
    cx.run_until_parked();
    for active in ["Q", "B"] {
        stand_in.browser_pages(pages(active, "P"));
        cx.run_until_parked();
        assert_eq!(address(&view, cx), "localhost/form");
    }
    stand_in.browser_frame(json!({"targetId":"B","frameId":2,"width":600,"height":400}), &jpeg(600, 400));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.drawn_frame()), Some(1));
    assert_eq!(stand_in.browser_sent_of("Kuvo.frameDropped"), [json!({"frameId":2,"reason":"unsent"})]);
    assert_eq!(stand_in.browser_sent_of("Kuvo.view").len(), 1);
    // A reconnect to a restarted browser gives the same personal tab a new Chrome target.
    view.update(cx, |v, cx| v.set_shown(false, cx));
    stand_in.browser_pages(pages("B", "P2"));
    view.update(cx, |v, cx| v.set_shown(true, cx));
    cx.run_until_parked();
    let sent = stand_in.browser_sent_of("Kuvo.view");
    assert_eq!(sent.last().unwrap()["targetId"], "P2");
    assert_eq!(sent.last().unwrap()["follow"], true);
}

#[gpui::test]
fn the_panel_follows_a_new_popup_and_returns_to_the_opener_when_it_closes(cx: &mut TestAppContext) {
    let stand_in = machine();
    stand_in.browser_overview();
    let page = json!({"targetId":"P","panelTab":"mine","url":"http://localhost/form"});
    stand_in.browser_pages(json!({"active":"P","pages":[page]}));
    let (view, cx) = open(cx, &stand_in);
    click(cx, "browser-tab-P");
    for url in ["about:blank", "http://localhost/help"] {
        stand_in.browser_pages(json!({"active":"H","pages":[page,{"targetId":"H","panelTab":"child","opener":"P","url":url}]}));
        cx.run_until_parked();
        assert_eq!(address(&view, cx), if url == "about:blank" { "localhost/form" } else { "localhost/help" });
    }
    stand_in.browser_pages(json!({"active":"P","pages":[page]}));
    cx.run_until_parked();
    assert_eq!(address(&view, cx), "localhost/form");
}

#[gpui::test]
fn losing_the_page_offers_a_reload_without_replaying_it_or_showing_the_other_page(cx: &mut TestAppContext) {
    let stand_in = machine();
    stand_in.browser_overview();
    let url = "http://localhost/form";
    let other = json!({"targetId":"B","session":"other","url":"http://localhost/work"});
    stand_in.browser_pages(json!({"active":"P","pages":[{"targetId":"P","panelTab":"mine","url":url},other]}));
    let (view, cx) = open(cx, &stand_in);
    click(cx, "browser-tab-P");
    frame(&stand_in, 1, 600, 400);
    cx.run_until_parked();
    stand_in.browser_pages(json!({"active":"B","pages":[other]}));
    cx.run_until_parked();
    assert!(cx.debug_bounds("browser-lost-page").is_some());
    assert_eq!(address(&view, cx), "localhost/form");
    assert!(view.read_with(cx, |v, _| v.page_pixels().is_none()));
    cx.simulate_input("a");
    assert!(stand_in.browser_sent_of("Kuvo.input").is_empty());
    assert!(stand_in.browser_sent_of("Kuvo.newPanelTab").is_empty());
    assert!(stand_in.browser_sent_of("Kuvo.go").is_empty());
    click(cx, "browser-lost-page-retry");
    let created = stand_in.browser_sent_of("Kuvo.newPanelTab");
    assert_eq!(created.len(), 1);
    stand_in.browser_pages(json!({"active":"R","pages":[other,{"targetId":"R","panelTab":created[0]["tab"],"url":"about:blank"}]}));
    cx.run_until_parked();
    assert_eq!(stand_in.browser_sent_of("Kuvo.go"), [json!({"targetId":"R","input":url})]);
    assert!(cx.debug_bounds("browser-lost-page").is_none());
}

#[gpui::test]
fn a_personal_page_restored_empty_offers_to_load_its_address_only_on_request(cx: &mut TestAppContext) {
    let stand_in = machine();
    stand_in.browser_overview();
    let url = "http://localhost/receipt";
    stand_in.browser_pages(json!({"active":"P","pages":[{"targetId":"P","panelTab":"mine","url":url}]}));
    let (view, cx) = open(cx, &stand_in);
    click(cx, "browser-tab-P");
    view.update(cx, |v, cx| v.set_shown(false, cx));
    let restored = |loading: bool| json!({"active":"R","pages":[
        {"targetId":"R","panelTab":"mine","url":"about:blank","loading":loading}
    ]});
    stand_in.browser_pages(restored(true));
    view.update(cx, |v, cx| v.set_shown(true, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("browser-lost-page").is_none());
    stand_in.browser_pages(restored(false));
    cx.run_until_parked();
    assert!(cx.debug_bounds("browser-lost-page").is_some());
    assert!(stand_in.browser_sent_of("Kuvo.go").is_empty());
    click(cx, "browser-lost-page-retry");
    assert!(stand_in.browser_sent_of("Kuvo.newPanelTab").is_empty());
    assert_eq!(stand_in.browser_sent_of("Kuvo.go"), [json!({"targetId":"R","input":url})]);
}

#[gpui::test]
fn hidden_it_asks_for_no_pictures_and_shown_again_asks_once_more(cx: &mut TestAppContext) {
    let stand_in = machine();
    let (view, cx) = open(cx, &stand_in);
    view.update(cx, |view, cx| view.set_shown(false, cx));
    cx.run_until_parked();
    assert_eq!(stand_in.browser_sent_of("Kuvo.view").last(), Some(&json!({ "targetId": null })));
    assert!(cx.debug_bounds("browser-page").is_none(), "not drawn");

    // One already on its way isn't drawn, and is said so.
    frame(&stand_in, 7, 600, 400);
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.drawn_frame()), None);
    assert_eq!(stand_in.browser_sent_of("Kuvo.frameDropped"), [json!({ "frameId": 7, "reason": "unsent" })]);

    view.update(cx, |view, cx| view.set_shown(true, cx));
    cx.run_until_parked();
    let asked = stand_in.browser_sent_of("Kuvo.view");
    assert_eq!((asked.len(), &asked[2]["targetId"]), (3, &json!("P")));
    assert_eq!(stand_in.browser_opened(), (1, false), "its socket stayed open");
}

#[gpui::test]
fn a_click_lands_in_the_page_where_it_lands_on_a_letterboxed_picture(cx: &mut TestAppContext) {
    let stand_in = machine();
    // An agent works in the page at its own size, wider than the panel's.
    stand_in.browser_viewport(json!({ "targetId": "P", "width": 1280, "height": 800, "scale": 2, "by": "agent" }));
    let (_view, cx) = open(cx, &stand_in);
    frame(&stand_in, 1, 640, 400);
    cx.run_until_parked();

    // Drawn as wide as the panel, 600 by 375, in a band 12.5 high above and below.
    let area = cx.debug_bounds("browser-page").unwrap();
    assert_eq!(area.size, size(px(600.), px(400.)));
    let (left, top) = (area.left(), area.top() + px(12.5));
    cx.simulate_click(point(left + px(300.), top + px(187.5)), Modifiers::default());
    assert_eq!(mouse(&stand_in), [("mousePressed".into(), 640., 400.), ("mouseReleased".into(), 640., 400.)], "the page's middle");
    let pressed = &stand_in.browser_sent_of("Kuvo.input")[0];
    assert_eq!((&pressed["targetId"], &pressed["button"], &pressed["clickCount"]), (&json!("P"), &json!("left"), &json!(1)));

    cx.simulate_click(point(left + px(150.), top + px(93.75)), Modifiers::default());
    assert_eq!(mouse(&stand_in)[2], ("mousePressed".into(), 320., 200.), "a quarter of the way in");

    // A click in the band above the picture is no click in the page.
    cx.simulate_click(point(left + px(300.), area.top() + px(5.)), Modifiers::default());
    assert_eq!(mouse(&stand_in).len(), 4);

    // The wheel scrolls the page as far as it moved on screen, in the page's pixels.
    cx.simulate_event(ScrollEvent { position: point(left + px(300.), top + px(187.5)), delta: ScrollDelta::Pixels(point(px(0.), px(-75.))), modifiers: Modifiers::default(), touch_phase: TouchPhase::Moved, source: ScrollSource::Pointer });
    let wheel = stand_in.browser_sent_of("Kuvo.input").into_iter().find(|input| input["kind"] == "wheel").expect("a turn of the wheel");
    assert_eq!((&wheel["x"], &wheel["y"], &wheel["deltaY"]), (&json!(640.0), &json!(400.0), &json!(160.0)));
}

#[gpui::test]
fn a_burst_sends_the_latest_pointer_and_the_whole_scroll(cx: &mut TestAppContext) {
    use gpui::{InputEvent, MouseMoveEvent};
    let stand_in = machine();
    let (_view, cx) = open(cx, &stand_in);
    frame(&stand_in, 1, 600, 400);
    cx.run_until_parked();
    let origin = cx.debug_bounds("browser-page").unwrap().origin;
    // Dispatch the burst in one turn, before the socket reader can process replies.
    cx.update(|window, cx| {
        for step in [1., 2., 3.] {
            let position = origin + point(px(step * 100.), px(200.));
            let modifiers = Modifiers::default();
            window.dispatch_event(MouseMoveEvent { position, modifiers, pressed_button: None }.to_platform_input(), cx);
            window.dispatch_event(ScrollEvent {
                position, modifiers, delta: ScrollDelta::Pixels(point(px(step), px(-10. * step))),
                touch_phase: TouchPhase::Moved, source: ScrollSource::Pointer,
            }.to_platform_input(), cx);
        }
    });
    cx.run_until_parked();
    assert_eq!(mouse(&stand_in), [("mouseMoved".into(), 100., 200.), ("mouseMoved".into(), 300., 200.)]);
    let wheels: Vec<_> = stand_in.browser_sent_of("Kuvo.input").into_iter()
        .filter(|input| input["kind"] == "wheel")
        .map(|input| json!([input["x"], input["deltaX"], input["deltaY"]])).collect();
    assert_eq!(wheels, [json!([100.0, -1.0, 10.0]), json!([300.0, -5.0, 50.0])]);
}

#[gpui::test]
fn typing_an_address_and_pressing_return_sends_the_page_there(cx: &mut TestAppContext) {
    let stand_in = machine();
    let (view, cx) = open(cx, &stand_in);
    // The first click takes the whole address, so what's typed replaces it.
    click(cx, "browser-address");
    cx.simulate_input("kuvo.run");
    assert_eq!(address(&view, cx), "kuvo.run");
    // What you're typing stays as the page changes meanwhile.
    stand_in.browser_pages(json!({ "active": "P", "pages": [page("P", "https://example.com/elsewhere", "Example Domain")] }));
    cx.run_until_parked();
    assert_eq!(address(&view, cx), "kuvo.run");
    cx.simulate_keystrokes("enter");
    assert_eq!(stand_in.browser_sent_of("Kuvo.go"), [json!({ "targetId": "P", "input": "kuvo.run" })]);

    // Keys go back to the page: a character is typed in it as its text.
    cx.simulate_input("a");
    let keys: Vec<Value> = stand_in.browser_sent_of("Kuvo.input").into_iter().filter(|input| input["kind"] == "key").collect();
    assert_eq!(keys.len(), 2, "down and up: {keys:?}");
    assert_eq!((&keys[0]["type"], &keys[0]["key"], &keys[0]["text"], &keys[1]["type"]), (&json!("keyDown"), &json!("a"), &json!("a"), &json!("keyUp")));

    // Back and Reload, from the bar.
    click(cx, "browser-back");
    click(cx, "browser-reload");
    assert_eq!(stand_in.browser_sent_of("Kuvo.go")[1..], [json!({ "targetId": "P", "back": true }), json!({ "targetId": "P", "reload": true })]);
}

#[gpui::test]
fn a_computer_whose_way_cant_carry_the_live_view_says_so(cx: &mut TestAppContext) {
    let stand_in = machine();
    stand_in.sockets_not_here(Some("Terminals on devbox aren’t available over SSH yet."));
    let (view, cx) = open(cx, &stand_in);
    assert_eq!(state(&view, cx), BrowserState::Unavailable);
    assert!(cx.debug_bounds("browser-unavailable").is_some(), "this computer's browser can't be shown here yet");
    assert!(cx.debug_bounds("browser-bar").is_none());
    assert_eq!(view.read_with(cx, |view, _| view.title()), "Browser");
}

#[gpui::test]
fn a_macs_box_says_its_browser_cant_be_shown_here_without_being_asked_for_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (view, cx) = open(cx, &stand_in);
    assert_eq!(state(&view, cx), BrowserState::Unavailable);
    assert!(cx.debug_bounds("browser-unavailable").is_some());
    assert!(stand_in.seen().iter().all(|seen| seen.path != "kuvo/browser/view"), "a box that doesn't list it isn't asked");
}

#[gpui::test]
fn a_browser_that_isnt_running_says_so_and_is_tried_again(cx: &mut TestAppContext) {
    let stand_in = machine();
    stand_in.browser_running(false);
    let (view, cx) = open(cx, &stand_in);
    assert_eq!(state(&view, cx), BrowserState::NotRunning);
    assert!(cx.debug_bounds("browser-not-running").is_some());

    stand_in.browser_running(true);
    click(cx, "browser-not-running-retry");
    assert_eq!(state(&view, cx), BrowserState::Open);
    assert_eq!(address(&view, cx), "example.com/agent");
}

/// Its box says why its browser couldn't start (Kuvo.error): the panel shows that failure, as it
/// shows any it couldn't reach, and the closed socket doesn't turn it into a plain disconnect.
#[gpui::test]
fn a_browser_that_fails_to_start_shows_the_boxes_error_and_can_be_tried_again(cx: &mut TestAppContext) {
    let stand_in = machine();
    let (view, cx) = open(cx, &stand_in);
    let said = "Chrome couldn’t start.";
    stand_in.browser_says("Kuvo.error", json!({ "kind": "failed", "message": said }));
    stand_in.browser_end(None);
    cx.run_until_parked();
    assert_eq!(state(&view, cx), BrowserState::Failed(said.into()));
    assert!(cx.debug_bounds("browser-failed").is_some());
    assert!(cx.debug_bounds("browser-bar").is_none());
    assert!(cx.debug_bounds("browser-disconnected").is_none());
    assert_eq!(stand_in.browser_opened().0, 1, "a failed start isn't reopened on its own");
}

/// A box that answered the live view's request plainly (a way that didn't carry its socket, as
/// another computer's did, #5240): its computer's browser can't be shown, said plainly with its name,
/// never in the route's own words; Try Again opens it once its box takes the socket.
#[gpui::test]
fn a_box_that_answers_the_view_plainly_is_said_in_plain_words_and_tried_again(cx: &mut TestAppContext) {
    let stand_in = machine();
    stand_in.browser_refuses(Some((426, "Open this route as a WebSocket.")));
    let (view, cx) = open(cx, &stand_in);
    let plainly = format!("{}’s browser can’t be shown here right now.", BoxClient::new(stand_in.clone()).describe());
    assert_eq!(state(&view, cx), BrowserState::Failed(plainly));
    assert!(cx.debug_bounds("browser-failed").is_some());
    assert!(cx.debug_bounds("browser-bar").is_none());

    stand_in.browser_refuses(None);
    click(cx, "browser-failed-retry");
    assert_eq!(state(&view, cx), BrowserState::Open);
    assert_eq!(address(&view, cx), "example.com/agent");
}

/// A computer that isn't answering is said in this app's own words, which say what to do; only a
/// box's own refusal is replaced by plain words.
#[gpui::test]
fn a_computer_that_isnt_answering_keeps_the_apps_own_words(cx: &mut TestAppContext) {
    let stand_in = machine();
    stand_in.set_down(true);
    let (view, cx) = open(cx, &stand_in);
    let BrowserState::Failed(said) = state(&view, cx) else { panic!("it couldn't be reached: {:?}", state(&view, cx)) };
    // (The stand-in is reached as a machine over SSH: what its way of reaching it said.)
    assert_eq!(said, "ssh: connect to host 192.168.1.101 port 22: No route to host");
    assert!(cx.debug_bounds("browser-failed").is_some());
}

#[gpui::test]
fn a_connection_that_ends_while_the_browser_runs_is_reopened_without_a_click(cx: &mut TestAppContext) {
    let stand_in = machine();
    let (view, cx) = open_with(cx, &stand_in, true);
    frame(&stand_in, 1, 600, 400);
    cx.run_until_parked();
    assert_eq!(stand_in.browser_sent_of("Kuvo.frameAck"), [json!({"frameId": 1})]);
    click(cx, "browser-reload");
    let sent_before = stand_in.browser_sent_of("Kuvo.go");
    assert_eq!(sent_before.len(), 1);

    let heard = Rc::new(RefCell::new(Vec::new()));
    let kept = heard.clone();
    cx.update(|_, cx| cx.subscribe(&view, move |browser, _: &BrowserEvent, cx| kept.borrow_mut().push(browser.read(cx).state())).detach());
    stand_in.browser_end(Some("The connection closed."));
    stand_in.browser_pages(json!({ "active": "P", "pages": [page("P", "https://example.com/result", "Result")] }));
    cx.run_until_parked();
    assert_eq!(state(&view, cx), BrowserState::Open);
    assert!(cx.debug_bounds("browser-disconnected").is_none());
    assert!(heard.borrow().iter().all(|state| !matches!(state, BrowserState::Disconnected(_))), "no disconnected state during recovery");
    assert_eq!(address(&view, cx), "example.com/result");
    assert_eq!(stand_in.browser_opened(), (2, false));
    assert_eq!(stand_in.browser_sent_of("Kuvo.view").len(), 2, "pictures are requested on the new socket");
    assert_eq!(stand_in.browser_sent_of("Kuvo.go"), sent_before, "navigation is not replayed");

    // The browser's frames count from one again on each socket. The new frame must be acknowledged.
    frame(&stand_in, 1, 600, 400);
    cx.run_until_parked();
    assert_eq!(stand_in.browser_sent_of("Kuvo.frameAck"), [json!({"frameId": 1}), json!({"frameId": 1})]);
}

#[gpui::test]
fn a_lost_connection_recovers_when_the_computer_answers_again(cx: &mut TestAppContext) {
    let stand_in = machine();
    let (view, cx) = open_with(cx, &stand_in, true);
    stand_in.set_down(true);
    stand_in.browser_end(Some("The connection closed."));
    cx.run_until_parked();
    assert_eq!(state(&view, cx), BrowserState::Connecting);
    assert!(cx.debug_bounds("browser-disconnected").is_none());

    stand_in.set_down(false);
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(state(&view, cx), BrowserState::Open);
    assert_eq!(stand_in.browser_opened().0, 2);
    assert_eq!(address(&view, cx), "example.com/agent");
}

#[gpui::test]
fn a_computer_that_stays_away_after_the_stream_ends_is_not_retried_forever(cx: &mut TestAppContext) {
    let stand_in = machine();
    let (view, cx) = open_with(cx, &stand_in, true);
    stand_in.set_down(true);
    stand_in.browser_end(Some("The connection closed."));
    cx.run_until_parked();
    assert_eq!(state(&view, cx), BrowserState::Connecting);

    for _ in 0..4 {
        cx.executor().advance_clock(std::time::Duration::from_secs(2));
        cx.run_until_parked();
    }
    assert_eq!(state(&view, cx), BrowserState::Disconnected(Some("The connection closed.".into())));
    assert!(cx.debug_bounds("browser-disconnected").is_some());
    assert_eq!(stand_in.browser_opened().0, 1);
    stand_in.set_down(false);
    click(cx, "browser-disconnected-retry");
    assert_eq!(state(&view, cx), BrowserState::Open);
}

#[gpui::test]
fn a_connection_that_ends_and_cant_reopen_says_so_and_can_be_retried(cx: &mut TestAppContext) {
    let stand_in = machine();
    let (view, cx) = open_with(cx, &stand_in, true);
    let heard = events(&view, cx);
    stand_in.browser_running(false);
    stand_in.browser_end(None);
    cx.run_until_parked();
    assert_eq!(state(&view, cx), BrowserState::Disconnected(None));
    assert!(cx.debug_bounds("browser-disconnected").is_some());
    assert!(heard.borrow().contains(&BrowserEvent::Changed));

    stand_in.browser_running(true);
    click(cx, "browser-disconnected-retry");
    assert_eq!(state(&view, cx), BrowserState::Open);
    assert_eq!(stand_in.browser_opened().0, 2);
}

#[gpui::test]
fn a_stream_that_drops_again_before_settling_does_not_keep_reopening(cx: &mut TestAppContext) {
    let stand_in = machine();
    let (view, cx) = open(cx, &stand_in);
    stand_in.browser_end(None);
    cx.run_until_parked();
    assert_eq!(state(&view, cx), BrowserState::Open);
    assert_eq!(stand_in.browser_opened().0, 2);

    // It is not enough to open a socket and get pages if that socket cannot stay open.
    stand_in.browser_end(None);
    cx.run_until_parked();
    assert_eq!(state(&view, cx), BrowserState::Disconnected(None));
    assert!(cx.debug_bounds("browser-disconnected").is_some());
    assert_eq!(stand_in.browser_opened().0, 2, "no endless automatic reopenings");
}

#[gpui::test]
fn a_recovered_stream_that_stays_open_can_recover_again(cx: &mut TestAppContext) {
    let stand_in = machine();
    let (view, cx) = open(cx, &stand_in);
    stand_in.browser_end(None);
    cx.run_until_parked();
    assert_eq!(state(&view, cx), BrowserState::Open);
    cx.executor().advance_clock(std::time::Duration::from_secs(6));
    stand_in.browser_end(None);
    cx.run_until_parked();
    assert_eq!(state(&view, cx), BrowserState::Open);
    assert_eq!(stand_in.browser_opened().0, 3);
}

#[gpui::test]
fn closing_it_closes_its_socket(cx: &mut TestAppContext) {
    let stand_in = machine();
    let (view, cx) = open(cx, &stand_in);
    drop(view);
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
    assert_eq!(stand_in.browser_opened(), (1, true));
}

#[gpui::test]
fn closing_the_panel_while_waiting_to_reopen_does_not_open_another_socket(cx: &mut TestAppContext) {
    let stand_in = machine();
    let (view, cx) = open_with(cx, &stand_in, true);
    stand_in.set_down(true);
    stand_in.browser_end(None);
    cx.run_until_parked();
    assert_eq!(state(&view, cx), BrowserState::Connecting);

    drop(view);
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
    stand_in.set_down(false);
    cx.executor().advance_clock(std::time::Duration::from_secs(4));
    cx.run_until_parked();
    assert_eq!(stand_in.browser_opened().0, 1);
}

fn shown(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    cx.debug_bounds(selector).is_some()
}

/// "Save this password?" shows under the bar for the page you signed in on, naming the computer the
/// browser runs on; Save sends your consent (with Only on that computer, as ticked) and nothing
/// secret, and it goes once the box has saved it.
#[gpui::test]
fn save_this_password_asks_under_the_bar_and_save_sends_only_your_consent(cx: &mut TestAppContext) {
    let stand_in = machine();
    let (view, cx) = open(cx, &stand_in);
    assert!(!shown(cx, "browser-password-prompt"));
    stand_in.browser_says("Kuvo.passwordSaveOffer", json!({ "targetId": "P", "id": "s1", "site": "linear.app", "username": "sam@example.com", "computer": "devbox" }));
    cx.run_until_parked();
    assert!(shown(cx, "browser-password-prompt") && shown(cx, "browser-password-save"));
    // (Another page's prompt isn't this one's.)
    assert_eq!(view.read_with(cx, |view, _| view.shown_prompt().map(|prompt| prompt.site.clone())).as_deref(), Some("linear.app"));
    click(cx, "browser-password-only-here");
    click(cx, "browser-password-save");
    assert_eq!(stand_in.browser_sent_of("Kuvo.passwordSave"), [json!({ "targetId": "P", "promptId": "s1", "onlyHere": true })]);
    assert!(!shown(cx, "browser-password-prompt"), "saved: it goes");
}

/// "Use a saved password?" lists the site's saved sign-ins; Fill sends the one picked with its
/// change stamp. A refusal is said in the bubble (the box closed the prompt first: it's spent,
/// so only Close is left); Not Now closes one, filling nothing.
#[gpui::test]
fn use_a_saved_password_fills_the_one_picked_and_says_a_refusal(cx: &mut TestAppContext) {
    let stand_in = machine();
    let (view, cx) = open(cx, &stand_in);
    stand_in.browser_says("Kuvo.passwordOffer", json!({ "targetId": "P", "id": "o1", "site": "github.com", "items": [
        { "id": "v_1", "name": "GitHub", "username": "octo@example.com", "changed": 7 },
        { "id": "v_2", "name": "GitHub (work)", "username": "sam@acme.dev", "changed": 9 }
    ] }));
    cx.run_until_parked();
    stand_in.browser_refuses_prompts(Some("The sign-in form changed. Try again on the page."));
    click(cx, "browser-password-fill-1");
    assert_eq!(stand_in.browser_sent_of("Kuvo.passwordUse"), [json!({ "targetId": "P", "promptId": "o1", "itemId": "v_2", "changed": 9 })]);
    assert!(shown(cx, "browser-password-refused") && shown(cx, "browser-password-prompt"));
    assert!(!shown(cx, "browser-password-fill-0"), "spent: nothing to fill");
    click(cx, "browser-password-close");
    assert!(!shown(cx, "browser-password-prompt"));
    stand_in.browser_refuses_prompts(None);
    stand_in.browser_says("Kuvo.passwordOffer", json!({ "targetId": "P", "id": "o3", "site": "github.com", "items": [{ "id": "v_1", "name": "GitHub", "changed": 7 }] }));
    cx.run_until_parked();
    click(cx, "browser-password-not-now");
    assert_eq!(stand_in.browser_sent_of("Kuvo.passwordDismiss"), [json!({ "targetId": "P", "promptId": "o3" })]);
    assert!(!shown(cx, "browser-password-prompt"));
    // One the box closes goes too.
    stand_in.browser_says("Kuvo.passwordOffer", json!({ "targetId": "P", "id": "o2", "site": "github.com", "items": [{ "id": "v_1", "name": "GitHub", "changed": 7 }] }));
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.shown_prompt().is_some()));
    stand_in.browser_says("Kuvo.passwordPromptClosed", json!({ "targetId": "P", "id": "o2" }));
    cx.run_until_parked();
    assert!(!shown(cx, "browser-password-prompt"));
}

#[gpui::test]
fn passkey_notice_follows_only_the_requesting_page_and_site(cx: &mut TestAppContext) {
    let stand_in = machine();
    let (_view, cx) = open(cx, &stand_in);
    let visible = |cx: &mut VisualTestContext| cx.debug_bounds("browser-passkey").is_some();
    stand_in.browser_says("Kuvo.passkeyAsked", json!({"targetId":"Q","host":"example.com"}));
    cx.run_until_parked();
    assert!(!visible(cx));
    stand_in.browser_says("Kuvo.passkeyAsked", json!({"targetId":"P","host":"example.com"}));
    cx.run_until_parked();
    assert!(visible(cx));
    stand_in.browser_says("Kuvo.passkeyCleared", json!({"targetId":"P"}));
    cx.run_until_parked();
    assert!(!visible(cx));

    // A late viewer gets the current requests in the greeting.
    stand_in.browser_says("Kuvo.hello", json!({"passkeys":{"P":"example.com"}}));
    cx.run_until_parked();
    assert!(visible(cx));
    stand_in.browser_pages(json!({"active":"P","pages":[page("P", "https://elsewhere.example/", "Elsewhere")]}));
    cx.run_until_parked();
    assert!(!visible(cx));
}

/// `machine`, its browser one whose pages zoom, the page shown at `percent`.
fn zooming(percent: u32, chosen: bool) -> StandIn {
    let stand_in = machine();
    stand_in.browser_zooms();
    zoomed(&stand_in, percent, chosen);
    stand_in
}

/// The page is at `percent` now, as its box says of one shown 600 by 400.
fn zoomed(stand_in: &StandIn, percent: u32, chosen: bool) {
    let css = |points: f64| (points * 100. / f64::from(percent)).round();
    stand_in.browser_viewport(json!({ "targetId": "P", "width": css(600.), "height": css(400.), "scale": 2, "by": "viewer", "percent": percent, "chosen": chosen }));
}

fn zooms(stand_in: &StandIn) -> Vec<String> {
    stand_in.browser_sent_of("Kuvo.zoom").iter().map(|asked| asked["to"].as_str().unwrap().to_owned()).collect()
}

#[gpui::test]
fn a_pages_zoom_is_in_its_bar_and_its_menu_and_keys_change_it(cx: &mut TestAppContext) {
    let stand_in = zooming(60, false);
    let (view, cx) = open(cx, &stand_in);
    assert_eq!(view.read_with(cx, |view, _| view.zoom()), Some((60, false)));
    assert!(shown(cx, "browser-zoom"), "in the bar, whatever the zoom is");

    // The steps leave the menu open, and what it says follows the page.
    click(cx, "browser-zoom");
    assert!(shown(cx, "menu-item-Fit to Panel-check"), "it's as it fits, chosen by no one");
    assert!(view.read_with(cx, |view, cx| view.address().read(cx).selection().is_empty()), "the address it stands in isn't taken");
    click(cx, "menu-item-Zoom In");
    zoomed(&stand_in, 67, true);
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.zoom()), Some((67, true)));
    assert!(!shown(cx, "menu-item-Fit to Panel-check"));
    click(cx, "menu-item-Zoom Out");
    click(cx, "menu-item-Fit to Panel");
    assert!(!shown(cx, "menu-item-Zoom In"), "done, it closes");
    click(cx, "browser-zoom");
    click(cx, "menu-item-Actual Size");
    assert!(!shown(cx, "menu-item-Zoom In"));
    assert_eq!(zooms(&stand_in), ["in", "out", "fit", "actual"]);

    // The keys, while the page has the keyboard (the menu left it there), and in its address too.
    // The page hears none.
    assert!(view.update_in(cx, |view, window, cx| view.focus_handle(cx).is_focused(window)));
    cx.simulate_keystrokes("secondary-= secondary-- secondary-0");
    view.update_in(cx, |view, window, cx| window.focus(&view.address().focus_handle(cx), cx));
    cx.simulate_keystrokes("secondary-0");
    cx.run_until_parked();
    assert_eq!(zooms(&stand_in)[4..], ["in", "out", "actual", "actual"]);
    assert!(stand_in.browser_sent_of("Kuvo.input").iter().all(|input| input["kind"] != "key" || !["=", "-", "0"].contains(&input["key"].as_str().unwrap_or(""))));
    assert_eq!(address(&view, cx), "example.com/agent");
}

#[gpui::test]
fn a_computer_that_cant_zoom_shows_no_zoom(cx: &mut TestAppContext) {
    let stand_in = machine();
    let (view, cx) = open(cx, &stand_in);
    frame(&stand_in, 1, 1200, 800);
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.zoom()), None);
    assert!(!shown(cx, "browser-zoom"));
    cx.simulate_keystrokes("secondary-0 secondary-=");
    cx.run_until_parked();
    assert!(zooms(&stand_in).is_empty());
}

#[gpui::test]
fn a_click_lands_where_it_points_at_any_zoom(cx: &mut TestAppContext) {
    let stand_in = zooming(60, false);
    let (_view, cx) = open(cx, &stand_in);
    frame(&stand_in, 1, 1200, 800);
    cx.run_until_parked();
    let area = cx.debug_bounds("browser-page").unwrap();
    let mut said = 0;
    let mut drawn = (500., 333.5);
    for (percent, middle) in [(100, (300., 200.)), (150, (200., 133.5)), (60, (500., 333.5))] {
        // A last frame of the previous zoom can arrive in the same batch as the change.
        if percent == 150 {
            frame(&stand_in, 101, 1200, 800);
        }
        zoomed(&stand_in, percent, true);
        cx.run_until_parked();
        // The percentage arrived ahead of its JPEG. The old picture is still on screen.
        cx.simulate_click(area.center(), Modifiers::default());
        let (_, x, y) = mouse(&stand_in)[said].clone();
        assert_eq!((x, y), drawn, "while waiting for the picture at {percent}%");
        said = mouse(&stand_in).len();
        // Above 100% the relay can send fewer pixels than the panel displays.
        let (width, height) = if percent > 100 { (450, 300) } else { (1200, 800) };
        frame(&stand_in, percent.into(), width, height);
        cx.run_until_parked();
        cx.simulate_click(area.center(), Modifiers::default());
        let (_, x, y) = mouse(&stand_in)[said].clone();
        assert_eq!((x, y), middle, "the page's middle at {percent}%");
        drawn = middle;
        said = mouse(&stand_in).len();
        // The wheel moves the page as far as it moved on screen.
        cx.simulate_event(ScrollEvent { position: area.center(), delta: ScrollDelta::Pixels(point(px(0.), px(-60.))), modifiers: Modifiers::default(), touch_phase: TouchPhase::Moved, source: ScrollSource::Pointer });
        let wheel = stand_in.browser_sent_of("Kuvo.input").into_iter().filter(|input| input["kind"] == "wheel").last().unwrap();
        assert!((wheel["deltaY"].as_f64().unwrap() - 6000. / f64::from(percent)).abs() < 0.2, "{percent}%: {wheel}");
    }
}
