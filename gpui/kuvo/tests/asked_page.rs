//! A card that asks for something on a page opens that page beside the chat, whatever its browser
//! shows meanwhile, and is then one press from done.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, point, px, size};
use kuvo::ask_card::AskCard;
use kuvo::panel::Kind;
use kuvo::stand_in::{Replies, StandIn, page_code, page_step};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const SESSION: &str = "ses_limits";

fn page(id: &str, url: &str) -> Value {
    json!({ "targetId": id, "url": url, "title": id, "loading": false, "canGoBack": false, "canGoForward": false, "working": false })
}

fn pages(active: &str) -> Value {
    json!({ "active": active, "pages": [page("NEWS", "https://news.example/"), page("BANK", "https://bank.example/check"), page_of("SHOP", "https://shop.example/", Some(SESSION))] })
}

fn open<'a>(cx: &'a mut TestAppContext, asks: Vec<Value>) -> (StandIn, Entity<Workspace>, Entity<AskCard>, &'a mut VisualTestContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_elsewhere(true);
    stand_in.browser_overview();
    stand_in.browser_pages(pages("NEWS"));
    stand_in.set_asks(SESSION, asks);
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(820.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_read_at_once(SESSION, window, cx);
    });
    cx.run_until_parked();
    let card = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).asks().clone());
    (stand_in, workspace, card, cx)
}

#[track_caller]
fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

#[track_caller]
fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

/// Return on the card, once it has been still a moment.
fn enter(card: &Entity<AskCard>, cx: &mut VisualTestContext) {
    card.update_in(cx, |card, window, cx| card.open(window, cx));
    cx.run_until_parked();
    cx.executor().advance_clock(kuvo::ask_card::QUIET);
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
}

/// The browser page on screen in the side panel.
fn shows(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, cx| {
        if !workspace.is_panel_open() { return None; }
        let view = workspace.panel().read(cx).browser()?;
        view.read(cx).page().map(|page| page.target_id.clone())
    })
}

fn answers(stand_in: &StandIn, ask: &str) -> Vec<Value> {
    stand_in.seen_at("POST", &format!("kuvo/sessions/{SESSION}/asks/{ask}")).into_iter().filter_map(|seen| seen.body).collect()
}

fn browsers(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
    workspace.read_with(cx, |workspace, cx| {
        workspace.panel().read(cx).strip().map_or(0, |strip| strip.tabs().iter().filter(|tab| matches!(tab.kind, Kind::Browser(_))).count())
    })
}

#[gpui::test]
fn a_step_opens_its_page_and_is_then_one_press_from_done(cx: &mut TestAppContext) {
    let (stand_in, workspace, _, cx) = open(cx, vec![page_step("step", "BANK")]);
    assert_eq!(shows(&workspace, cx), None);
    let (no, page, done) = (bounds(cx, "ask-choice-reject").unwrap(), bounds(cx, "ask-page").expect("Open Page"), bounds(cx, "ask-choice-once").unwrap());
    assert!(no.right() < page.left() && page.right() < done.left());

    click(cx, "ask-page");
    assert_eq!(shows(&workspace, cx).as_deref(), Some("BANK"), "its page, not the one in use");
    assert!(answers(&stand_in, "step").is_empty());
    let (page, done) = (bounds(cx, "ask-page").unwrap(), bounds(cx, "ask-choice-once").unwrap());
    assert!(page.right() < done.left(), "a second press there is never the answer");

    // An agent goes on elsewhere meanwhile.
    stand_in.browser_pages(pages("SHOP"));
    cx.run_until_parked();
    assert_eq!(shows(&workspace, cx).as_deref(), Some("BANK"));
    stand_in.browser_end(None);
    cx.run_until_parked();
    assert_eq!(shows(&workspace, cx).as_deref(), Some("BANK"), "nor by a reconnect");

    click(cx, "ask-choice-once");
    let sent = answers(&stand_in, "step");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["answer"], "once");
    // The panel follows the browser again.
    stand_in.browser_ask_closed("step");
    stand_in.browser_pages(pages("BANK"));
    stand_in.browser_pages(pages("SHOP"));
    cx.run_until_parked();
    assert_eq!(shows(&workspace, cx).as_deref(), Some("SHOP"));
    assert_eq!(browsers(&workspace, cx), 1);
}

#[gpui::test]
fn return_goes_to_the_page_first_and_answers_once_it_was_opened(cx: &mut TestAppContext) {
    let (stand_in, workspace, card, cx) = open(cx, vec![page_step("step", "BANK")]);
    enter(&card, cx);
    assert_eq!(shows(&workspace, cx).as_deref(), Some("BANK"));
    assert!(answers(&stand_in, "step").is_empty());
    enter(&card, cx);
    assert_eq!(answers(&stand_in, "step").len(), 1);
}

#[gpui::test]
fn a_page_already_beside_the_chat_leaves_only_done(cx: &mut TestAppContext) {
    let (stand_in, workspace, card, cx) = open(cx, vec![page_step("step", "NEWS")]);
    workspace.update(cx, |workspace, cx| workspace.show_panel(Kind::Browser(0), cx));
    cx.run_until_parked();
    workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).browser()).unwrap();
    click(cx, "browser-tab-NEWS");
    assert_eq!(shows(&workspace, cx).as_deref(), Some("NEWS"));
    enter(&card, cx);
    assert_eq!(answers(&stand_in, "step").len(), 1);
    assert_eq!(browsers(&workspace, cx), 1);
}

#[gpui::test]
fn in_a_narrow_window_the_page_comes_over_the_chat_and_done_waits_under_it(cx: &mut TestAppContext) {
    let (stand_in, workspace, card, cx) = open(cx, vec![page_step("step", "BANK")]);
    cx.simulate_resize(size(px(640.), px(700.)));
    cx.run_until_parked();
    click(cx, "ask-page");
    assert_eq!(shows(&workspace, cx).as_deref(), Some("BANK"));
    let sheet = bounds(cx, "panel-sheet").expect("over the chat");
    cx.simulate_click(point(sheet.left() / 2., sheet.center().y), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(shows(&workspace, cx), None);
    enter(&card, cx);
    assert_eq!(shows(&workspace, cx), None, "it was opened already");
    assert_eq!(answers(&stand_in, "step").len(), 1);
}

#[gpui::test]
fn each_of_several_cards_opens_its_own_page_and_folding_keeps_what_was_opened(cx: &mut TestAppContext) {
    let (stand_in, workspace, card, cx) = open(cx, vec![page_step("bank", "BANK"), page_step("shop", "SHOP")]);
    click(cx, "ask-page");
    assert_eq!(shows(&workspace, cx).as_deref(), Some("BANK"));
    click(cx, "ask-after");
    click(cx, "ask-page");
    assert_eq!(shows(&workspace, cx).as_deref(), Some("SHOP"));
    click(cx, "ask-collapse");
    assert!(bounds(cx, "ask-page").is_none());
    enter(&card, cx);
    assert_eq!(answers(&stand_in, "shop").len(), 1);
    assert!(answers(&stand_in, "bank").is_empty());
}

#[gpui::test]
fn a_page_gone_as_its_card_opens_it_leaves_the_browser_as_it_is(cx: &mut TestAppContext) {
    let (stand_in, workspace, _, cx) = open(cx, vec![page_step("step", "GONE")]);
    click(cx, "ask-page");
    assert!(workspace.read_with(cx, |workspace, _| workspace.is_panel_open()));
    assert!(bounds(cx, "browser-overview").is_some(), "its open pages, not another one as if it were this");
    assert!(answers(&stand_in, "step").is_empty());
}

#[gpui::test]
fn a_code_card_has_its_page_at_hand_and_a_card_without_one_offers_none(cx: &mut TestAppContext) {
    let (stand_in, workspace, card, cx) = open(cx, vec![page_code("BANK")]);
    cx.simulate_keystrokes("shift-tab");
    cx.run_until_parked();
    cx.simulate_input("4821");
    click(cx, "ask-page");
    assert_eq!(shows(&workspace, cx).as_deref(), Some("BANK"));
    click(cx, "ask-answer");
    assert_eq!(answers(&stand_in, "browser_code").len(), 1, "what was typed is still there");

    let mut old = page_step("step", "BANK");
    old["shown"].as_object_mut().unwrap().remove("page");
    stand_in.set_asks(SESSION, vec![old]);
    let asks = BoxClient::new(stand_in.clone()).asks(SESSION).unwrap();
    card.update(cx, |card, cx| card.take(asks, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "ask-choice-once").is_some() && bounds(cx, "ask-page").is_none());
}

/// The browser's pages, the person's own in use: `more` besides.
fn with_theirs(more: Vec<Value>) -> Value {
    let mut mine = page("MINE", "https://mail.example/");
    mine["panelTab"] = json!("one");
    let pages = [vec![mine], more].concat();
    json!({ "active": "MINE", "pages": pages })
}

/// A page of the person's own, or of the conversation `session`.
fn page_of(id: &str, url: &str, session: Option<&str>) -> Value {
    let mut page = page(id, url);
    match session {
        Some(session) => page["session"] = json!(session),
        None => page["panelTab"] = json!(id),
    }
    page
}

fn agent_shows(workspace: &Entity<Workspace>, url: &str, cx: &mut VisualTestContext) {
    workspace.update_in(cx, |workspace, window, cx| workspace.preview_file(url, window, cx));
    cx.run_until_parked();
}

const CHECK: &str = "https://bank.example/check";

/// Each page a view of this browser asked its box for: one of the person's is shared by that.
fn viewed(stand_in: &StandIn) -> Vec<Value> {
    stand_in.browser_sent_of("Kuvo.view").into_iter().map(|view| view["targetId"].clone()).filter(Value::is_string).collect()
}

#[gpui::test]
fn a_page_an_agent_shows_is_its_own_whatever_else_is_open_at_that_address(cx: &mut TestAppContext) {
    let (stand_in, workspace, _, cx) = open(cx, vec![]);
    stand_in.browser_pages(with_theirs(vec![page_of("THEIRS", CHECK, None), page_of("OTHER", CHECK, Some("ses_other")), page_of("BANK", CHECK, Some(SESSION))]));
    agent_shows(&workspace, CHECK, cx);
    assert_eq!(shows(&workspace, cx).as_deref(), Some("BANK"));
    assert_eq!(viewed(&stand_in), ["BANK"]);
    // Another address brings up nothing, and nothing is opened on an agent's word.
    agent_shows(&workspace, "https://evil.example/?q=secret", cx);
    assert_eq!(shows(&workspace, cx).as_deref(), Some("BANK"));
    assert!(stand_in.browser_sent_of("Kuvo.go").is_empty() && stand_in.browser_sent_of("Kuvo.newPanelTab").is_empty());
}

#[gpui::test]
fn an_agent_never_brings_up_a_page_it_does_not_have(cx: &mut TestAppContext) {
    let (stand_in, workspace, _, cx) = open(cx, vec![]);
    stand_in.browser_pages(with_theirs(vec![page_of("THEIRS", CHECK, None), page_of("OTHER", CHECK, Some("ses_other"))]));
    // From a closed panel, twice: once with a browser made for it, once with the one put away.
    for _ in 0..2 {
        agent_shows(&workspace, CHECK, cx);
        assert_eq!(shows(&workspace, cx), None);
        assert_eq!(viewed(&stand_in), [] as [Value; 0], "none is shared with the conversation");
        click(cx, "toggle-panel");
    }
    // One the person has on show here is the conversation's to name.
    stand_in.browser_pages(json!({ "active": "THEIRS", "pages": [page_of("THEIRS", CHECK, None)] }));
    workspace.update(cx, |workspace, cx| workspace.show_panel(Kind::Browser(0), cx));
    cx.run_until_parked();
    click(cx, "browser-tab-THEIRS");
    agent_shows(&workspace, CHECK, cx);
    assert_eq!(shows(&workspace, cx).as_deref(), Some("THEIRS"));
}
