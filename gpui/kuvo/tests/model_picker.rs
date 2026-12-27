//! The model picker, as someone uses it from a conversation's composer against the stand-in box
//! (nothing real is reached): it opens on the current model's provider, a search finds by name,
//! ⌘1… and Return pick, a star is kept by the box (and shows in Starred), a box that keeps no stars
//! shows none, hundreds of models open and search, and the composer's picks sit on one line with
//! the paperclip and Send. Clicks and keys go through the window as AppKit hands them on.

use gpui::{Bounds, Entity, Focusable, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

/// 2026-11-14, 09:53 UTC.
const NOW: f64 = 1_794_650_000_000.0;

fn conversation(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1000.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now("ses_signup", window, cx));
    cx.run_until_parked();
    (workspace, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    bounds(cx, selector).is_some()
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

/// Waits for what the box says over its own connection, which comes on a thread of its own.
fn until(cx: &mut VisualTestContext, what: &str, mut so: impl FnMut(&mut VisualTestContext) -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        cx.run_until_parked();
        if so(cx) { return; }
        assert!(std::time::Instant::now() < deadline, "waited too long for {what}");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// The models the conversation was put on, in order.
fn picked(stand_in: &StandIn) -> Vec<Value> {
    stand_in.seen_at("POST", "api/session/ses_signup/model").into_iter().map(|seen| seen.body.unwrap_or(Value::Null)["model"].clone()).collect()
}

fn chip(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, cx| workspace.conversation().and_then(|view| view.read(cx).composer().read(cx).chip_label()))
}

#[gpui::test]
fn it_opens_on_the_models_provider_and_a_pick_puts_the_conversation_on_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = conversation(cx, stand_in.clone());
    assert_eq!(chip(&workspace, cx).as_deref(), Some("Claude Opus 5.5"));
    click(cx, "model-chip");
    assert!(shown(cx, "model-picker"));
    // Anthropic's models, the conversation's own among them; not OpenAI's until its mark is picked.
    assert!(shown(cx, "model-row-anthropic/claude-opus-5-5") && shown(cx, "model-row-anthropic/claude-sonnet-5-5"));
    assert!(!shown(cx, "model-row-openai/gpt-6"));
    click(cx, "model-rail-openai");
    click(cx, "model-row-openai/gpt-6");
    assert!(shown(cx, "model-picker"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    // At its own effort, until one's picked beside it.
    assert_eq!(picked(&stand_in), vec![json!({ "providerID": "openai", "id": "gpt-6" })]);
    assert_eq!(chip(&workspace, cx).as_deref(), Some("GPT-6"));
}

// Picked quickly one after another, its box hears of them in turn, and of the last one last.
#[gpui::test]
fn of_quick_picks_the_last_is_the_last_its_box_hears_of(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = conversation(cx, stand_in.clone());
    let composer = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).composer().clone());
    let model = |provider: &str, id: &str| kuvo_box::typed::ModelRef { provider_id: provider.into(), id: id.into(), variant: None };
    composer.update(cx, |composer, cx| {
        composer.pick(model("openai", "gpt-6"), cx);
        composer.pick(model("google", "gemini-3-pro"), cx);
        composer.pick(model("anthropic", "claude-opus-5-5"), cx);
    });
    cx.run_until_parked();
    assert_eq!(picked(&stand_in), vec![
        json!({ "providerID": "openai", "id": "gpt-6" }),
        json!({ "providerID": "anthropic", "id": "claude-opus-5-5" }),
    ]);
    assert_eq!(chip(&workspace, cx).as_deref(), Some("Claude Opus 5.5"));
}

#[gpui::test]
fn shift_command_m_opens_it_and_what_is_typed_is_found_and_picked_with_return(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, cx) = conversation(cx, stand_in.clone());
    cx.simulate_keystrokes("secondary-shift-m");
    cx.run_until_parked();
    assert!(shown(cx, "model-picker"));
    // Every provider's, searched as typed: "gem" is Gemini, wherever it is.
    cx.simulate_input("gem");
    cx.run_until_parked();
    assert!(shown(cx, "model-row-google/gemini-3-pro") && !shown(cx, "model-row-anthropic/claude-opus-5-5"));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    // Gemini offers no efforts: none is sent.
    assert_eq!(picked(&stand_in), vec![json!({ "providerID": "google", "id": "gemini-3-pro" })]);
}

#[gpui::test]
fn the_arrows_and_command_numbers_pick_from_the_list_shown_and_escape_closes(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, cx) = conversation(cx, stand_in.clone());
    click(cx, "model-chip");
    // ⌘2: the second of Anthropic's.
    cx.simulate_keystrokes("secondary-2");
    cx.run_until_parked();
    assert_eq!(picked(&stand_in), vec![json!({ "providerID": "anthropic", "id": "claude-sonnet-5-5" })]);
    click(cx, "model-chip");
    // Opened on the one now (the second): Up goes to the first, Return picks it.
    cx.simulate_keystrokes("up enter");
    cx.run_until_parked();
    assert_eq!(picked(&stand_in).last(), Some(&json!({ "providerID": "anthropic", "id": "claude-opus-5-5" })));
    click(cx, "model-chip");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!shown(cx, "model-picker"));
    assert_eq!(picked(&stand_in).len(), 2, "closing picks nothing");
}

/// By the keyboard alone: Tab reaches the star of the row highlighted, and Return stars it rather
/// than picking the row.
#[gpui::test]
fn return_on_a_star_stars_it_and_picks_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, cx) = conversation(cx, stand_in.clone());
    cx.update(|window, _| window.activate_window());
    cx.simulate_keystrokes("secondary-shift-m");
    cx.simulate_input("gpt-6");
    cx.run_until_parked();
    for _ in 0..30 {
        cx.simulate_keystrokes("tab enter");
        cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
        cx.run_until_parked();
        assert!(picked(&stand_in).is_empty());
        if !stand_in.starred().is_empty() {
            return;
        }
    }
    panic!("Tab never reached a star");
}

/// A star clicked leaves the keyboard in the search: the arrows and Return go on to pick a model.
#[gpui::test]
fn return_after_clicking_a_star_picks_the_row_highlighted(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, cx) = conversation(cx, stand_in.clone());
    cx.update(|window, _| window.activate_window());
    click(cx, "model-chip");
    click(cx, "model-star-anthropic/claude-opus-5-5");
    let starred = vec![("anthropic".to_owned(), "claude-opus-5-5".to_owned())];
    assert_eq!(stand_in.starred(), starred);
    cx.simulate_keystrokes("down enter");
    cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
    cx.run_until_parked();
    assert_eq!(picked(&stand_in), vec![json!({ "providerID": "anthropic", "id": "claude-sonnet-5-5" })]);
    assert_eq!(stand_in.starred(), starred, "Return isn't the star's");
}

#[gpui::test]
fn a_star_is_kept_by_the_box_and_starred_models_show_together(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, cx) = conversation(cx, stand_in.clone());
    click(cx, "model-chip");
    click(cx, "model-rail-openai");
    click(cx, "model-star-openai/gpt-6");
    assert!(shown(cx, "model-picker"), "starring isn't picking");
    assert_eq!(stand_in.starred(), vec![("openai".to_owned(), "gpt-6".to_owned())]);
    assert!(picked(&stand_in).is_empty());
    click(cx, "model-rail-starred");
    assert!(shown(cx, "model-row-openai/gpt-6") && !shown(cx, "model-row-anthropic/claude-opus-5-5"));
    // Taken away again from Starred: the list says how to star one.
    click(cx, "model-star-openai/gpt-6");
    assert!(stand_in.starred().is_empty());
    assert!(shown(cx, "model-picker-empty"));
}

#[gpui::test]
fn stars_set_on_another_computer_or_client_show_here(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_starred(vec![("google", "gemini-3-pro")]);
    let (_, cx) = conversation(cx, stand_in.clone());
    click(cx, "model-chip");
    click(cx, "model-rail-starred");
    assert!(shown(cx, "model-row-google/gemini-3-pro"));
}

#[gpui::test]
fn a_box_that_keeps_no_stars_shows_none_to_set(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.keeps_no_stars();
    let (_, cx) = conversation(cx, stand_in.clone());
    click(cx, "model-chip");
    assert!(shown(cx, "model-row-anthropic/claude-opus-5-5"));
    assert!(!shown(cx, "model-rail-starred") && !shown(cx, "model-star-anthropic/claude-opus-5-5"));
}

#[gpui::test]
fn hundreds_of_models_open_with_only_those_in_sight_drawn_and_any_is_found(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.more_models(600);
    let (_, cx) = conversation(cx, stand_in.clone());
    click(cx, "model-chip");
    click(cx, "model-rail-openrouter");
    // The first of OpenRouter's 150 drawn, the last not (it's far below, unscrolled).
    assert!(shown(cx, "model-row-openrouter/model-0"));
    assert!(!shown(cx, "model-row-openrouter/model-596"));
    cx.simulate_input("model 596");
    cx.run_until_parked();
    assert!(shown(cx, "model-row-openrouter/model-596"));
    // ⌘1 picks the best match, at the top.
    cx.simulate_keystrokes("secondary-1");
    cx.run_until_parked();
    assert_eq!(picked(&stand_in), vec![json!({ "providerID": "openrouter", "id": "model-596" })]);
}

/// The box holds only what's written and Send (#5269); +, the model and the status slot
/// share one centre line on the row under it, the status slot under Send.
#[gpui::test]
fn the_composers_row_is_under_its_box_on_one_line(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_full_access(true);
    // (The status slot shows where its box gives a context reading.)
    stand_in.set_context("ses_signup", json!({ "used": 76_000, "window": 200_000 }));
    let (_, cx) = conversation(cx, stand_in.clone());
    cx.simulate_input("hello");
    cx.run_until_parked();
    let at = |cx: &mut VisualTestContext, selector: &str| bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    let (card, send) = (at(cx, "composer-card"), at(cx, "send"));
    assert!(send.left() >= card.left() && send.right() <= card.right() && send.bottom() <= card.bottom(), "Send is in the box");
    let line = at(cx, "attach").center().y;
    assert!(line > card.bottom(), "the row is under the box");
    for each in ["model-chip", "composer-status"] {
        assert!((at(cx, each).center().y - line).abs() < px(0.5), "{each} is off the row's line");
        assert!(at(cx, each).top() >= card.bottom(), "{each} is out of the box");
    }
    let status = at(cx, "composer-status");
    assert!((status.center().x - send.center().x).abs() < px(8.), "the status slot is under Send: {status:?} / {send:?}");
}

/// How long it takes, with hundreds of models (not an assertion: a machine's speed varies, so it's
/// run on purpose, `--ignored --nocapture`, and its numbers reported): opening to its first frame
/// drawn, a keystroke's search, an arrow's step, and a frame while scrolling.
#[gpui::test]
#[ignore = "a measurement, run by hand with --ignored --nocapture"]
fn timings(cx: &mut TestAppContext) {
    use std::time::{Duration, Instant};
    for count in [600usize, 2000] {
        let stand_in = StandIn::at(Replies::Never, NOW);
        stand_in.more_models(count);
        let (workspace, cx) = conversation(cx, stand_in.clone());
        let composer = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).composer().clone());
        // The window's own frame, the picker closed: what every frame here costs anyway.
        let mut baseline = Vec::new();
        for _ in 0..20 {
            baseline.push(cx.update(|window, cx| {
                window.refresh();
                let start = Instant::now();
                window.draw(cx).clear(cx);
                start.elapsed()
            }));
        }
        let mut opens = Vec::new();
        let mut picker = None;
        for _ in 0..20 {
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
            let took = cx.update(|window, cx| {
                let start = Instant::now();
                picker = composer.update(cx, |composer, cx| composer.open_model_picker(window, cx));
                window.draw(cx).clear(cx);
                start.elapsed()
            });
            opens.push(took);
            cx.run_until_parked();
        }
        let picker = picker.unwrap();
        // A keystroke: the search, as the background runs it.
        let catalog = std::sync::Arc::new(kuvo::model_picker::Catalog::new(&kuvo_box::BoxClient::new(stand_in.clone()).offered_models(None, None).unwrap(), |_| true));
        let mut searches = Vec::new();
        for query in ["m", "mo", "mod", "mode", "model", "model 1", "model 15", "model 159", "gpt", "op"] {
            let start = Instant::now();
            let found = kuvo::model_picker::matching(&catalog, query, &std::sync::atomic::AtomicBool::new(false));
            searches.push(start.elapsed());
            assert!(found.is_some());
        }
        // An arrow: the step and the frame after it.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|window, cx| composer.update(cx, |composer, cx| composer.open_model_picker(window, cx)));
        cx.run_until_parked();
        picker.update(cx, |picker, cx| picker.show_rail("openrouter", cx));
        let mut steps = Vec::new();
        for _ in 0..30 {
            let took = cx.update(|window, cx| {
                let start = Instant::now();
                window.dispatch_action(Box::new(kuvo::model_picker::Next), cx);
                window.draw(cx).clear(cx);
                start.elapsed()
            });
            steps.push(took);
        }
        // Scrolling: a wheel event's frame.
        // (Found by its selector, which only a debug build has.)
        let list = bounds(cx, "model-picker");
        let mut scrolls = Vec::new();
        for _ in 0..if list.is_some() { 30 } else { 0 } {
            let list = list.unwrap();
            cx.simulate_event(gpui::ScrollEvent { position: list.center(), delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-40.))), modifiers: Modifiers::default(), touch_phase: gpui::TouchPhase::Moved, source: gpui::ScrollSource::Pointer });
            let took = cx.update(|window, cx| {
                let start = Instant::now();
                window.draw(cx).clear(cx);
                start.elapsed()
            });
            scrolls.push(took);
        }
        let say = |name: &str, mut all: Vec<Duration>| {
            all.sort();
            let median = all[all.len() / 2];
            let worst = *all.last().unwrap();
            println!("{count} models · {name}: median {:.2} ms, worst {:.2} ms", median.as_secs_f64() * 1000., worst.as_secs_f64() * 1000.);
        };
        say("window frame, picker closed", baseline);
        say("open to first frame", opens);
        say("search a keystroke (background)", searches);
        say("arrow and frame", steps);
        if !scrolls.is_empty() {
            say("scroll frame", scrolls);
        }
    }
}

/// Starred and unstarred quickly, before the box answers the first: the box ends as the picker
/// shows, unstarred (the changes go one at a time, in the order made).
#[gpui::test]
fn a_star_set_and_taken_away_at_once_ends_as_shown(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, cx) = conversation(cx, stand_in.clone());
    click(cx, "model-chip");
    click(cx, "model-rail-openai");
    let star = bounds(cx, "model-star-openai/gpt-6").expect("its star");
    cx.simulate_click(star.center(), Modifiers::default());
    cx.simulate_click(star.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(stand_in.starred().is_empty());
    click(cx, "model-rail-starred");
    assert!(shown(cx, "model-picker-empty"), "none starred, as the box has it");
}

// Your accounts with a coding agent (#833): a provider with two or more lists its models once,
// under a switch between the accounts (each by its name, whole, as the box names it); a model picked
// there runs on the account shown.

/// The app with no conversation open: a new one starts from its composer.
fn landing(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1000.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

#[gpui::test]
fn two_accounts_list_the_models_once_under_a_switch_and_a_new_session_runs_on_the_account_picked(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.claude_accounts(&[("sam@example.com", Some("Max")), ("Work", Some("Team"))]);
    let (workspace, cx) = landing(cx, stand_in.clone());
    click(cx, "model-chip");
    click(cx, "model-rail-claude");
    assert!(shown(cx, "model-account-switch"));
    // The first account's four, once: not the second's beside them.
    assert!(shown(cx, "model-row-claude-code/sonnet") && shown(cx, "model-row-claude-code/haiku"));
    assert!(!shown(cx, "model-row-claude-code@account1/sonnet"));
    click(cx, "model-account-switch");
    assert!(shown(cx, "model-account-list"));
    click(cx, "model-account-claude-code@account1");
    assert!(!shown(cx, "model-account-list"), "choosing an account closes the list");
    assert!(shown(cx, "model-picker"), "and isn't picking a model");
    assert!(shown(cx, "model-row-claude-code@account1/sonnet") && !shown(cx, "model-row-claude-code/sonnet"));
    // ⌘3 is the third model, as with one account: Opus, on Work.
    cx.simulate_keystrokes("secondary-3");
    cx.run_until_parked();
    assert!(!shown(cx, "model-picker"));
    let field = workspace.read_with(cx, |workspace, cx| workspace.landing().read(cx).field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_input("Add a health check route");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let started = stand_in.seen_at("POST", "kuvo/sessions");
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].body.as_ref().unwrap()["model"]["providerID"], json!("claude-code@account1"));
    assert_eq!(started[0].body.as_ref().unwrap()["model"]["id"], json!("opus"));
}

#[gpui::test]
fn one_account_shows_no_switch(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.claude_accounts(&[("sam@example.com", Some("Max"))]);
    let (_, cx) = landing(cx, stand_in.clone());
    click(cx, "model-chip");
    click(cx, "model-rail-claude");
    assert!(shown(cx, "model-row-claude-code/sonnet"));
    assert!(!shown(cx, "model-account-switch"));
}

#[gpui::test]
fn a_search_finds_each_accounts_model_and_hides_the_switch(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.claude_accounts(&[("sam@example.com", Some("Max")), ("Work", Some("Team"))]);
    let (_, cx) = landing(cx, stand_in.clone());
    click(cx, "model-chip");
    click(cx, "model-rail-claude");
    cx.simulate_input("opus 5.5");
    cx.run_until_parked();
    assert!(shown(cx, "model-row-claude-code/opus") && shown(cx, "model-row-claude-code@account1/opus"));
    assert!(!shown(cx, "model-account-switch"));
    // By its account's name too.
    cx.simulate_keystrokes("secondary-a backspace");
    cx.simulate_input("haiku work");
    cx.run_until_parked();
    assert!(shown(cx, "model-row-claude-code@account1/haiku") && !shown(cx, "model-row-claude-code/haiku"));
}

#[gpui::test]
fn ten_accounts_are_filtered_and_chosen_from_the_keyboard(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let names = ["sam@example.com", "Work", "Personal", "Client A", "Client B", "design@example.com", "ops@example.com", "Research", "Side project", "qa@example.com"];
    let accounts: Vec<(&str, Option<&str>)> = names.iter().map(|name| (*name, Some("Pro"))).collect();
    stand_in.claude_accounts(&accounts);
    let (_, cx) = landing(cx, stand_in.clone());
    click(cx, "model-chip");
    click(cx, "model-rail-claude");
    click(cx, "model-account-switch");
    // What's typed filters the accounts (not the models), and Return takes the one found.
    cx.simulate_input("client b");
    cx.run_until_parked();
    assert!(shown(cx, "model-account-claude-code@account4") && !shown(cx, "model-account-claude-code@account3"));
    assert!(shown(cx, "model-row-claude-code/sonnet"), "the models' search is untouched");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!shown(cx, "model-account-list") && shown(cx, "model-picker"));
    assert!(shown(cx, "model-row-claude-code@account4/sonnet"));
    // Escape closes the list first, then the picker.
    click(cx, "model-account-switch");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!shown(cx, "model-account-list") && shown(cx, "model-picker"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!shown(cx, "model-picker"));
}

/// Two accounts of one agent on the same plan, told apart only by their logins: the switch
/// under the agent's mark names each without the agent, and its login is drawn whole.
#[gpui::test]
fn two_same_plan_accounts_show_their_whole_logins_in_the_switch(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let logins = ["sam.reyes@studio-example.com", "sam.reyes@example-studio.com"];
    stand_in.claude_accounts(&[(logins[0], Some("Ultra")), (logins[1], Some("Ultra"))]);
    let (_, cx) = landing(cx, stand_in.clone());
    click(cx, "model-chip");
    click(cx, "model-rail-claude");
    for (at, login) in logins.iter().enumerate() {
        if at > 0 {
            click(cx, "model-account-switch");
            click(cx, "model-account-claude-code@account1");
        }
        let drawn = bounds(cx, "model-account-login").expect("the switch draws its login apart from its plan");
        let whole = cx.update(|window, _| {
            let font = gpui::Font { weight: gpui::FontWeight::MEDIUM, ..gpui::font(kuvo_ui::theme::UI_FONT) };
            let run = gpui::TextRun { len: login.len(), font, color: gpui::black(), background_color: None, underline: None, strikethrough: None };
            window.text_system().shape_line((*login).into(), kuvo_ui::theme::TypeSize::Caption.size(), &[run], None).width
        });
        assert!(drawn.size.width + px(0.5) >= whole, "{login} is cut: {drawn:?}, whole {whole:?}");
        assert!(drawn.right() <= bounds(cx, "model-account-switch").unwrap().right(), "{login} runs past the switch");
    }
}

/// The picker's three columns share one header line: under Favourites on the rail, under
/// the search and under Reasoning, at one height, whatever's shown or searched.
#[gpui::test]
fn the_columns_header_lines_are_one(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.claude_accounts(&[("sam@example.com", Some("Ultra")), ("sam@studio.example", Some("Max"))]);
    let (_, cx) = landing(cx, stand_in.clone());
    click(cx, "model-chip");
    let one = |cx: &mut VisualTestContext, state: &str| {
        let [rail, search, reasoning] = ["model-rail-divider", "model-picker-search-divider", "model-reasoning-divider"]
            .map(|selector| bounds(cx, selector).unwrap_or_else(|| panic!("{selector} is drawn")));
        assert!(rail.bottom() == search.bottom() && search.bottom() == reasoning.bottom(), "{state}: rail {rail:?}, search {search:?}, Reasoning {reasoning:?}");
        // Only the upright divider between neighbouring columns.
        assert_eq!(search.left() - rail.right(), px(1.), "{state}");
        assert_eq!(reasoning.left() - search.right(), px(1.), "{state}");
    };
    one(cx, "as opened");
    for size in kuvo_ui::TextSize::ALL {
        cx.update(|_, cx| kuvo_ui::TextSize::set(size, cx));
        cx.run_until_parked();
        one(cx, &format!("{size:?}"));
    }
    click(cx, "model-rail-claude");
    one(cx, "a provider with an account switch shown");
    click(cx, "model-rail-starred");
    one(cx, "Favourites shown");
    cx.simulate_input("opus");
    cx.run_until_parked();
    one(cx, "searching");
}

/// A search lists each account's model on two lines: its name, then where it's from, the
/// account's short name whole on a line of its own (its plan and its login); an API model's line
/// is its provider.
#[gpui::test]
fn a_search_row_says_its_account_whole_on_a_second_line(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    // Both parts must fit even with a wide fallback font. A longer login can hide the plan.
    let logins = ["sam@a.test", "sam@b.test"];
    stand_in.claude_accounts(&[(logins[0], Some("Ultra")), (logins[1], Some("Ultra"))]);
    let (_, cx) = landing(cx, stand_in.clone());
    click(cx, "model-chip");
    cx.simulate_input("opus 5.5");
    cx.run_until_parked();
    for (row, login) in [("claude-code/opus", logins[0]), ("claude-code@account1/opus", logins[1])] {
        let whole = bounds(cx, &format!("model-row-{row}")).unwrap();
        let plan = bounds(cx, &format!("model-from-{row}-first")).unwrap_or_else(|| panic!("{row} says where it's from on a second line"));
        let rest = bounds(cx, &format!("model-from-{row}-rest")).unwrap();
        let shaped = cx.update(|window, _| {
            let run = gpui::TextRun { len: login.len(), font: gpui::font(kuvo_ui::theme::UI_FONT), color: gpui::black(), background_color: None, underline: None, strikethrough: None };
            window.text_system().shape_line(login.into(), kuvo_ui::theme::TypeSize::Caption.size(), &[run], None).width
        });
        assert!(plan.top() == rest.top() && plan.right() <= rest.left() + px(0.5), "{row}: its plan is shown, before its login: {plan:?} {rest:?}");
        assert!(rest.size.width + px(0.5) >= shaped && rest.right() <= whole.right(), "{row}: {login} is whole in its row: {rest:?}, whole {shaped:?}, row {whole:?}");
        assert!(rest.top() > whole.top() + (whole.size.height / 2.) - px(2.), "{row}: on the row's second line: {rest:?} in {whole:?}");
    }
}

/// The switch lines up with the rows' highlight under it: the same left and right edges.
#[gpui::test]
fn the_switch_lines_up_with_the_rows(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.claude_accounts(&[("sam@example.com", Some("Max")), ("Work", Some("Team"))]);
    let (_, cx) = landing(cx, stand_in.clone());
    click(cx, "model-chip");
    click(cx, "model-rail-claude");
    let switch = bounds(cx, "model-account-switch").unwrap();
    let row = bounds(cx, "model-row-claude-code/sonnet").unwrap();
    assert!((switch.left() - row.left()).abs() < px(0.5) && (switch.right() - row.right()).abs() < px(0.5), "{switch:?} against {row:?}");
}

// MARK: Opened before it's known where the conversation runs (#5309)

/// A conversation opened, its models read but not yet where it runs (its follow's first answer,
/// several trips away for one on another computer, still to come), the picker opened meanwhile.
fn opened_before_its_found(cx: &mut TestAppContext) -> (Entity<kuvo::conversation::ConversationView>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(StandIn::at(Replies::Never, NOW));
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1000.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_session("ses_signup", window, cx);
    });
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    composer.update(cx, |composer, cx| composer.read_at_once(cx));
    cx.run_until_parked();
    assert!(!composer.read_with(cx, |composer, _| composer.can_pick()), "not yet known where it runs");
    click(cx, "model-chip");
    assert!(shown(cx, "model-picker"));
    (view, cx)
}

fn empty_words(cx: &mut VisualTestContext, view: &Entity<kuvo::conversation::ConversationView>) -> Option<String> {
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    composer.read_with(cx, |composer, cx| composer.open_picker_notice(cx))
}

#[gpui::test]
fn a_picker_opened_before_its_conversation_is_found_lists_the_models_once_it_is(cx: &mut TestAppContext) {
    let (view, cx) = opened_before_its_found(cx);
    assert_eq!(empty_words(cx, &view).as_deref(), Some("Finding where this conversation runs…"));
    assert!(!shown(cx, "model-row-anthropic/claude-opus-5-5"));
    // Return picks nothing it doesn't show.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(shown(cx, "model-picker"), "still open, nothing picked");
    // Its follow finds it: the picker, still open, lists the models, and its efforts beside them.
    let client = view.read_with(cx, |view, _| view.client().clone());
    let conversation = kuvo::conversation::read_now(&client, "ses_signup").unwrap();
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(conversation), cx));
    cx.run_until_parked();
    assert!(shown(cx, "model-picker"), "still open");
    assert_eq!(empty_words(cx, &view), None);
    assert!(shown(cx, "model-row-anthropic/claude-opus-5-5") && shown(cx, "model-effort-high"));
}

#[gpui::test]
fn a_picker_whose_conversation_cant_be_found_says_why_in_its_boxs_words(cx: &mut TestAppContext) {
    let (view, cx) = opened_before_its_found(cx);
    let words = "mini-local isn’t answering. Kuvo shows its conversations again when it’s back.";
    let refusal = kuvo_box::Refusal { status: 503, message: words.into(), title: None, reason: None, field: None, older_box: false, action: None, until: None, retry_after: None };
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Failed(kuvo_box::Error::Refused(refusal)), cx));
    cx.run_until_parked();
    assert_eq!(empty_words(cx, &view).as_deref(), Some(words), "its box's words, not that it's still being found");
    assert!(!shown(cx, "model-row-anthropic/claude-opus-5-5") && !shown(cx, "model-effort-high"));
}

#[gpui::test]
fn a_picker_open_as_its_conversations_computer_goes_away_says_so_and_lists_again_when_its_back(cx: &mut TestAppContext) {
    let (view, cx) = opened_before_its_found(cx);
    let client = view.read_with(cx, |view, _| view.client().clone());
    let found = kuvo::conversation::read_now(&client, "ses_signup").unwrap();
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(found.clone()), cx));
    cx.run_until_parked();
    assert!(shown(cx, "model-row-anthropic/claude-opus-5-5"));
    // Its computer stops answering (its last copy shown): the picker, open all along, says so.
    let mut away = found.clone();
    away.away = Some(kuvo_box::messages::Away {
        computer: kuvo_box::messages::AwayComputer { id: "key_minilocal".into(), name: "mini-local".into() },
        last_seen: None,
        updating: false,
        back_at: None,
        standby: false,
    });
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(away), cx));
    cx.run_until_parked();
    assert_eq!(empty_words(cx, &view).as_deref(), Some("mini-local isn’t answering"));
    assert!(!shown(cx, "model-row-anthropic/claude-opus-5-5") && !shown(cx, "model-effort-high"));
    // It's back: the models again.
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(found), cx));
    cx.run_until_parked();
    assert_eq!(empty_words(cx, &view), None);
    assert!(shown(cx, "model-row-anthropic/claude-opus-5-5"));
}

/// A box before conversation-scoped offerings lists both sides' models: a picker opened before its
/// conversation is found on the coding agents' side lists theirs once it is, not the engine's.
#[gpui::test]
fn a_picker_opened_before_its_conversation_is_found_on_the_agents_side_lists_that_sides_models(cx: &mut TestAppContext) {
    let (view, cx) = opened_before_its_found(cx);
    let client = view.read_with(cx, |view, _| view.client().clone());
    let mut found = kuvo::conversation::read_now(&client, "ses_signup").unwrap();
    found.place = kuvo_box::Where::Agents;
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(found), cx));
    cx.run_until_parked();
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    let listed = composer.read_with(cx, |composer, cx| composer.open_picker_models(cx));
    assert_eq!(listed, vec!["opus".to_owned()], "the coding agents' models only");
}

#[gpui::test]
fn an_open_picker_keeps_the_second_account_when_its_computer_finishes_listing_models(cx: &mut TestAppContext) {
    let laptop = StandIn::at(Replies::Never, NOW);
    laptop.share_setup_lists();
    let mini = laptop.peer_box("key_devbox").unwrap();
    let session = "ses_releases";
    mini.set_model_state(session, json!({"model":{"providerID":"claude-code","id":"opus"},"name":"Opus","runs":true}));
    let offered = |pending: bool| {
        let account = |id: &str, slot: &str| json!({"id":id,"name":slot,"account":{
            "agent":"claude","id":slot,"agentName":"Claude Code","name":slot,"shortName":slot
        }});
        let model = |provider: &str, id: &str, name: &str| json!({
            "providerID":provider,"id":id,"name":name,"side":"agents","aliases":[],"efforts":[]
        });
        let work = "claude-code@work";
        let mut answer = json!({
            "scoped":true,"known":{"engine":true,"agents":true},
            "providers":[account("claude-code","default"),account(work,"work")],
            "models":[model("claude-code","opus","Opus"), if pending {
                model(work,"opus","Opus")
            } else { model(work,"fable","Fable 5.2") }]
        });
        if pending {
            answer["listing"] = json!([work]);
            answer["unavailable"] = json!([{"id":work,"state":"reading"}]);
        }
        answer
    };
    mini.set_offered_answer(offered(true));
    let (workspace, cx) = landing(cx, laptop);
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now(session, window, cx));
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    let client = view.read_with(cx, |view, _| view.client().clone());
    let mut found = kuvo::conversation::read_now(&client, session).unwrap();
    click(cx, "model-chip");
    click(cx, "model-account-switch");
    click(cx, "model-account-claude-code@work");
    assert!(shown(cx, "model-row-claude-code@work/opus"));
    assert_eq!(composer.read_with(cx, |composer, cx| composer.open_picker_catalog_state(cx)).as_deref(), Some("reading"));
    assert!(shown(cx, "model-catalog-state"));
    let mut failed = offered(true);
    failed["unavailable"] = json!([{"id":"claude-code@work","state":"unreadable"}]);
    mini.set_offered_answer(failed);
    found.apply(&json!({"type":"model.updated","data":{"program":"claude"}}));
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(found.clone()), cx));
    cx.run_until_parked();
    assert_eq!(composer.read_with(cx, |composer, cx| composer.open_picker_catalog_state(cx)).as_deref(), Some("unreadable"));
    assert!(shown(cx, "model-catalog-state"));
    // Its own list replaces the usual aliases and drops the reason.
    mini.set_offered_answer(offered(false));
    found.apply(&json!({"type":"model.updated","data":{"program":"claude"}}));
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(found.clone()), cx));
    cx.run_until_parked();
    assert!(shown(cx, "model-row-claude-code@work/fable"));
    assert!(!shown(cx, "model-row-claude-code@work/opus") && !shown(cx, "model-row-claude-code/opus"));
    assert_eq!(composer.read_with(cx, |composer, cx| composer.open_picker_catalog_state(cx)), None);
    assert!(!shown(cx, "model-catalog-state"));

    // The laptop sleeps through another update. Reconnecting alone should fetch
    // the new list from the same computer and stay on Work.
    mini.set_down(true);
    let mut away = found.clone();
    away.away = Some(kuvo_box::messages::Away {
        computer: kuvo_box::messages::AwayComputer { id: "key_devbox".into(), name: "Mini".into() },
        last_seen: None, updating: false, back_at: None, standby: false,
    });
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(away), cx));
    cx.run_until_parked();
    assert!(!shown(cx, "model-row-claude-code@work/fable"));
    let mut newer = offered(false);
    newer["models"][1]["id"] = json!("sonnet");
    newer["models"][1]["name"] = json!("Sonnet 5.5");
    mini.set_offered_answer(newer);
    mini.set_down(false);
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(found), cx));
    cx.run_until_parked();
    assert!(shown(cx, "model-row-claude-code@work/sonnet"));
    assert!(!shown(cx, "model-row-claude-code@work/fable"));
}

#[gpui::test]
fn an_open_picker_refills_when_the_agents_confirm_their_models(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = conversation(cx, stand_in.clone());
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    let client = view.read_with(cx, |view, _| view.client().clone());
    stand_in.agents_known(false);
    stand_in.set_model_state("ses_signup", json!({"model": {"providerID": "claude-code", "id": "opus"}, "name": "Opus", "runs": true}));
    let mut found = kuvo::conversation::read_now(&client, "ses_signup").unwrap();
    found.place = kuvo_box::Where::Agents;
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(found.clone()), cx));
    cx.run_until_parked();
    click(cx, "model-chip");
    assert!(composer.read_with(cx, |composer, cx| composer.open_picker_models(cx)).is_empty());
    stand_in.agents_known(true);
    found.apply(&json!({"type": "model.updated", "data": {}}));
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(found), cx));
    cx.run_until_parked();
    assert!(shown(cx, "model-picker"));
    assert_eq!(composer.read_with(cx, |composer, cx| composer.open_picker_models(cx)), ["opus"]);
}

#[gpui::test]
fn the_composer_names_its_agents_implicit_thinking_level(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let state = |effort: Option<&str>| {
        let mut state = json!({
            "model": {"providerID": "anthropic", "id": "claude-opus-5-5"},
            "name": "Claude Opus 5.5", "runs": true
        });
        if let Some(effort) = effort {
            state["effectiveEffort"] = json!(effort);
        }
        state
    };
    stand_in.set_model_state("ses_signup", state(Some("medium")));
    let (workspace, cx) = conversation(cx, stand_in.clone());
    let composer = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).composer().clone());
    let words = |cx: &mut VisualTestContext| composer.read_with(cx, |composer, _| composer.chip_words("Claude Opus 5.5".into()).effort);
    assert_eq!(words(cx).as_deref(), Some("Medium"));
    assert_eq!(composer.read_with(cx, |composer, _| composer.model().unwrap().variant), None, "the selection stays implicit");
    stand_in.set_model_state("ses_signup", state(None));
    composer.update(cx, |composer, cx| composer.read_at_once(cx));
    assert_eq!(words(cx), None, "left to the model, its name says it all");
    cx.run_until_parked();
    assert!(!shown(cx, "model-chip-effort-Default"));
}

// Both ordinary sessions and bots use the same composer, but open through different workspace
// paths. Drive each against the older wire shape and across a computer going away and returning.
fn open_for_model_continuity(cx: &mut TestAppContext, stand_in: StandIn, bot: bool) -> (Entity<kuvo::conversation::ConversationView>, &mut VisualTestContext) {
    let (workspace, cx) = conversation(cx, stand_in);
    if bot {
        workspace.update_in(cx, |workspace, window, cx| workspace.open_bot_chat("bot_mira", "ses_mira", None, window, cx));
        cx.run_until_parked();
    }
    let view = workspace.read_with(cx, |workspace, _| {
        if bot { workspace.bot_chat().unwrap().1.clone() } else { workspace.conversation().unwrap().clone() }
    });
    (view, cx)
}

fn assert_controls(view: &Entity<kuvo::conversation::ConversationView>, cx: &mut VisualTestContext, name: &str, effort: &str, percent: u32) {
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    composer.read_with(cx, |composer, _| {
        assert_eq!(composer.chip_label().as_deref(), Some(name));
        assert_eq!(composer.chip_words(name.into()).effort.as_deref(), Some(effort));
        assert!(composer.approval().is_some());
    });
    for selector in ["attach", "model-chip", &format!("model-chip-name-{name}"), &format!("model-chip-effort-{effort}"), &format!("composer-context-{percent}")] {
        assert!(bounds(cx, selector).is_some_and(|bounds| bounds.size.width > px(0.)), "{selector} isn't visible");
    }
}

fn controls_with_legacy_catalog(cx: &mut TestAppContext, bot: bool) {
    // beta.56 can leave out the model's readiness row while the header still carries its
    // selection, including an explicit variant. Neither side's catalog is known yet.
    let stand_in = StandIn::at(Replies::Never, NOW);
    let session = if bot { "ses_mira" } else { "ses_signup" };
    if bot {
        stand_in.add_agent_session(session);
    }
    stand_in.set_full_access(true);
    let empty = json!({"models": [], "known":{"engine":false,"agents":false}, "scoped":true});
    stand_in.set_offered_answer(empty.clone());
    stand_in.set_model_state(session, Value::Null);
    stand_in.set_context(session, json!({"used":76000,"window":200000}));
    let (view, cx) = open_for_model_continuity(cx, stand_in.clone(), bot);
    // No name has been reported yet: the ID is the box's selected model, not a guessed default.
    assert_controls(&view, cx, "claude-opus-5-5", "High", 38);
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    // Eventually the engine can say, but the agents' side still can't; the name comes from
    // the reported catalog, then remains when that list can't be read again.
    stand_in.set_offered_answer(json!({
        "models": [{"providerID":"anthropic", "id":"claude-opus-5-5", "name":"Claude Opus 5.5", "side":"engine", "efforts":["low","high"], "aliases":[]}],
        "known":{"engine":true,"agents":false}, "scoped":true
    }));
    composer.update(cx, |composer, cx| composer.read_models(cx));
    cx.run_until_parked();
    assert_controls(&view, cx, "Claude Opus 5.5", "High", 38);
    stand_in.set_offered_answer(empty);
    composer.update(cx, |composer, cx| composer.read_models(cx));
    cx.run_until_parked();
    assert_controls(&view, cx, "Claude Opus 5.5", "High", 38);
    assert!(composer.read_with(cx, |composer, _| composer.menu_models().is_empty()), "unconfirmed catalog choices aren't kept");
}

#[gpui::test]
fn an_older_computers_unconfirmed_catalog_still_names_a_sessions_model(cx: &mut TestAppContext) {
    controls_with_legacy_catalog(cx, false);
}

#[gpui::test]
fn an_older_computers_bot_keeps_its_reported_model_without_a_complete_catalog(cx: &mut TestAppContext) {
    controls_with_legacy_catalog(cx, true);
}

fn controls_survive_restart(cx: &mut TestAppContext, bot: bool) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let session = if bot { "ses_mira" } else { "ses_signup" };
    if bot {
        stand_in.add_agent_session(session);
    }
    stand_in.set_full_access(true);
    let model = json!({"providerID":"anthropic","id":"claude-opus-5-5"});
    let state = |effort| json!({"model":model,"name":"Claude Opus 5.5","runs":true,"effectiveEffort":effort});
    stand_in.set_header_model(session, model.clone());
    stand_in.set_model_state(session, state("medium"));
    stand_in.set_context(session, json!({"used":76000,"window":200000}));
    let (view, cx) = open_for_model_continuity(cx, stand_in.clone(), bot);
    assert_controls(&view, cx, "Claude Opus 5.5", "Medium", 38);
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    let client = view.read_with(cx, |view, _| view.client().clone());
    let mut found = kuvo::conversation::read_now(&client, session).unwrap();
    stand_in.set_down(true);
    found.apply(&json!({"type":"model.updated","data":{}}));
    let mut away = found.clone();
    away.away = Some(kuvo_box::messages::Away {
        computer: kuvo_box::messages::AwayComputer { id: "key_mini".into(), name: "Mini".into() },
        last_seen: None,
        updating: true,
        back_at: None,
        standby: false,
    });
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(away.clone()), cx));
    cx.run_until_parked();
    composer.update(cx, |composer, cx| {
        composer.read_approval(cx);
        composer.read_context(cx);
    });
    cx.run_until_parked();
    assert_controls(&view, cx, "Claude Opus 5.5", "Medium", 38);
    assert!(composer.read_with(cx, |composer, _| composer.menu_models().is_empty()), "a failed catalog isn't offered");
    // Its box answers again, but before its model readiness and context window are available.
    stand_in.set_down(false);
    stand_in.set_model_state(session, Value::Null);
    stand_in.set_context(session, json!({"used":76000}));
    away.apply(&json!({"type":"model.updated","data":{}}));
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(away), cx));
    composer.update(cx, |composer, cx| composer.read_context(cx));
    cx.run_until_parked();
    assert_controls(&view, cx, "Claude Opus 5.5", "Medium", 38);
    // The conversation follows the box again: all reads happen through the production return path.
    stand_in.set_model_state(session, state("high"));
    stand_in.set_context(session, json!({"used":100000,"window":200000}));
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(found), cx));
    cx.run_until_parked();
    assert_controls(&view, cx, "Claude Opus 5.5", "High", 50);
    // Once the computer can say, a genuine missing context measurement no longer shows a ring.
    stand_in.set_context(session, Value::Null);
    composer.update(cx, |composer, cx| composer.read_context(cx));
    cx.run_until_parked();
    assert!(!shown(cx, "composer-status"));
    assert!(shown(cx, "model-chip") && shown(cx, "model-chip-effort-High") && !shown(cx, "mode-chip"));
}

#[gpui::test]
fn a_sessions_controls_stay_while_its_computer_restarts(cx: &mut TestAppContext) {
    controls_survive_restart(cx, false);
}

#[gpui::test]
fn a_bots_controls_stay_while_its_computer_restarts(cx: &mut TestAppContext) {
    controls_survive_restart(cx, true);
}

#[gpui::test]
fn a_session_opened_while_its_computer_is_away_still_has_its_model_control(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = conversation(cx, stand_in.clone());
    stand_in.set_down(true);
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now("ses_limits", window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "model-chip") && shown(cx, "model-chip-name-Model") && shown(cx, "attach"));
    assert!(!shown(cx, "composer-status"), "no context reading has ever been received");
}

/// Where Settings is, its tab read.
fn accounts_place(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    let settings = workspace.read_with(cx, |workspace, cx| {
        workspace.area_view(kuvo::area::Area::Settings)?.read(cx).settings().cloned()
    })?;
    cx.run_until_parked();
    Some(settings.read_with(cx, |view, _| view.place()))
}

/// A bot's model on a computer where its agent isn't signed in (#5533): the chip names it and says
/// so where its effort was, never as if it runs; the picker says why over the models that do run,
/// with Sign In, which opens your accounts; and a message on it stays, saying why,
/// never sent nor put on another model.
#[gpui::test]
fn a_model_that_cant_run_here_says_so_on_its_chip_and_in_the_picker(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let refusal = "opus needs a sign-in to Claude Code: sign in, or choose another model.";
    stand_in.set_model_state("ses_mira", json!({
        "model": { "providerID": "claude-code", "id": "opus", "variant": "high" }, "runs": false, "missing": "signIn",
        "account": { "id": "claude-code", "name": "Claude Code" }, "refusal": refusal,
        "action": { "do": "signIn", "label": "Sign In", "help": "Sign in to Claude Code" },
    }));
    let (workspace, cx) = conversation(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.open_bot_chat("bot_mira", "ses_mira", None, window, cx));
    cx.run_until_parked();
    let composer = workspace.read_with(cx, |workspace, cx| workspace.bot_chat().unwrap().1.read(cx).composer().clone());
    composer.update(cx, |composer, cx| composer.read_at_once(cx));
    cx.run_until_parked();
    let words = composer.read_with(cx, |composer, _| composer.chip_words(composer.chip_label().unwrap()));
    assert_eq!(words.unavailable, Some(("not signed in here".to_owned(), refusal.into())));
    assert!(shown(cx, "model-chip-effort-not signed in here"), "said where its effort was");
    assert!(!shown(cx, "model-chip-effort-High"));
    click(cx, "model-chip");
    assert!(shown(cx, "model-picker"));
    // (#5579) Where its models would be: one line naming the agent and the computer, with Sign
    // In; none of its models, nor a "Pick a model" beside it.
    assert_eq!(composer.read_with(cx, |composer, cx| composer.open_picker_signed_out(cx)).as_deref(), Some("Claude Code isn’t signed in on this computer."));
    assert!(composer.read_with(cx, |composer, cx| composer.open_picker_models(cx)).is_empty(), "none of its models listed");
    assert!(shown(cx, "model-signed-out") && shown(cx, "model-signed-out-action"), "its line, with Sign In");
    assert!(!shown(cx, "model-unavailable") && !shown(cx, "model-reasoning"));
    cx.simulate_input("opus");
    cx.run_until_parked();
    assert!(composer.read_with(cx, |composer, cx| composer.open_picker_models(cx)).iter().all(|id| !["opus", "sonnet", "haiku"].contains(&id.as_str())), "nor found by a search");
    assert!(!shown(cx, "model-signed-out"), "a search lists every provider's");
    cx.simulate_keystrokes("backspace backspace backspace backspace");
    cx.run_until_parked();
    // Opening Accounts reads it on a worker thread.
    cx.executor().allow_parking();
    click(cx, "model-signed-out-action");
    assert!(!shown(cx, "model-picker"), "Sign In closes it");
    let place = accounts_place(&workspace, cx);
    assert_eq!(place.as_deref(), Some(kuvo::settings::ACCOUNTS));
    // Sent on it: kept, saying why; nothing sent, no other model put on it.
    workspace.update_in(cx, |workspace, window, cx| workspace.open_bot_chat("bot_mira", "ses_mira", None, window, cx));
    cx.run_until_parked();
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_input("Check the build");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_mira/send").is_empty());
    assert!(stand_in.seen_at("POST", "api/session/ses_mira/model").is_empty());
    assert!(composer.read_with(cx, |composer, _| composer.outgoing().iter().any(|message|
        message.words == "Check the build" && message.failed.as_deref() == Some(refusal))));
}

/// A conversation on a coding agent removed from its computer (#993): still there to read, its
/// chip says the agent was removed, the picker offers the box's Add Back, which opens that
/// computer's Accounts (where it's added back), and a message on it stays, saying why.
#[gpui::test]
fn a_model_whose_agent_was_removed_offers_adding_it_back(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let refusal = "Claude Code was removed from this computer: add it back to use opus, or choose another model.";
    stand_in.set_model_state("ses_mira", json!({
        "model": { "providerID": "claude-code", "id": "opus", "variant": "high" }, "runs": false, "missing": "removed",
        "account": { "id": "claude-code", "name": "Claude Code" }, "refusal": refusal,
        "action": { "do": "add", "label": "Add Back", "help": "Add Claude Code back" },
    }));
    let (workspace, cx) = conversation(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.open_bot_chat("bot_mira", "ses_mira", None, window, cx));
    cx.run_until_parked();
    let composer = workspace.read_with(cx, |workspace, cx| workspace.bot_chat().unwrap().1.read(cx).composer().clone());
    composer.update(cx, |composer, cx| composer.read_at_once(cx));
    cx.run_until_parked();
    let words = composer.read_with(cx, |composer, _| composer.chip_words(composer.chip_label().unwrap()));
    assert_eq!(words.unavailable, Some(("removed here".to_owned(), refusal.into())));
    assert!(shown(cx, "model-chip-effort-removed here"));
    // The box's offer, over the models that run: Add Back, to your Accounts.
    click(cx, "model-chip");
    assert_eq!(composer.read_with(cx, |composer, cx| composer.open_picker_unavailable(cx)).as_deref(), Some(refusal));
    assert!(shown(cx, "model-unavailable-action"));
    let action = composer.read_with(cx, |composer, _| composer.unavailable().and_then(|unavailable| unavailable.action));
    assert_eq!(action.map(|action| action.label).as_deref(), Some("Add Back"));
    // Opening Accounts reads it on a worker thread.
    cx.executor().allow_parking();
    click(cx, "model-unavailable-action");
    let place = accounts_place(&workspace, cx);
    assert_eq!(place.as_deref(), Some(kuvo::settings::ACCOUNTS));
    // A message on it is kept, saying why: nothing sent.
    workspace.update_in(cx, |workspace, window, cx| workspace.open_bot_chat("bot_mira", "ses_mira", None, window, cx));
    cx.run_until_parked();
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_input("Carry on");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_mira/send").is_empty());
    assert!(composer.read_with(cx, |composer, _| composer.outgoing().iter().any(|message|
        message.words == "Carry on" && message.failed.as_deref() == Some(refusal))));
}

/// Sign In for a bot on another of your computers, before the session list says where its
/// conversation is (#5545): it opens your accounts, which say which computer each is on; and the
/// chip names that computer instead of saying "here".
#[gpui::test]
fn sign_in_for_a_bot_on_another_computer_names_it_and_opens_your_accounts(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let refusal = "opus needs a sign-in to Claude Code: sign in, or choose another model.";
    let state = json!({
        "model": { "providerID": "claude-code", "id": "opus", "variant": "high" }, "runs": false, "missing": "signIn",
        "account": { "id": "claude-code", "name": "Claude Code" }, "refusal": refusal,
        "action": { "do": "signIn", "label": "Sign In", "help": "Sign in to Claude Code" },
    });
    let devbox = stand_in.peer_box("key_devbox").expect("devbox");
    devbox.set_model_state("ses_mira", state.clone());
    stand_in.set_model_state("ses_mira", state);
    stand_in.move_bot("bot_mira", "devbox");
    let (workspace, cx) = conversation(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(kuvo::area::Area::Bots, window, cx));
    cx.run_until_parked();
    assert!(workspace.read_with(cx, |workspace, _| workspace.listing().computer_of("ses_mira").is_none()), "the session list doesn't say it's on devbox");
    workspace.update_in(cx, |workspace, window, cx| workspace.open_bot_chat("bot_mira", "ses_mira", None, window, cx));
    cx.run_until_parked();
    let composer = workspace.read_with(cx, |workspace, cx| workspace.bot_chat().unwrap().1.read(cx).composer().clone());
    composer.update(cx, |composer, cx| composer.read_at_once(cx));
    cx.run_until_parked();
    let words = composer.read_with(cx, |composer, _| composer.chip_words(composer.chip_label().unwrap()));
    assert_eq!(words.unavailable.map(|(said, _)| said).as_deref(), Some("not signed in on devbox"), "names its computer");
    // Sign In, as the picker's offers it (the stand-in draws no chips in another computer's chat).
    cx.executor().allow_parking();
    composer.update(cx, |composer, cx| composer.take_model_action(cx));
    cx.run_until_parked();
    let place = accounts_place(&workspace, cx);
    assert_eq!(place.as_deref(), Some(kuvo::settings::ACCOUNTS));
}

fn choose_gpt(cx: &mut VisualTestContext) {
    click(cx, "model-chip");
    click(cx, "model-rail-openai");
    click(cx, "model-row-openai/gpt-6");
    assert!(shown(cx, "model-effort-high"), "continue in GPT's reasoning column");
}

#[gpui::test]
fn flow_click_then_thinking(cx: &mut TestAppContext) {
    let stand = StandIn::at(Replies::Never, NOW);
    let (_, cx) = conversation(cx, stand.clone());
    choose_gpt(cx);
    click(cx, "model-effort-xhigh");
    assert!(!shown(cx, "model-picker"));
    assert_eq!(picked(&stand).last().unwrap(), &json!({"providerID":"openai","id":"gpt-6","variant":"xhigh"}));
}

#[gpui::test]
fn flow_right_then_down_and_enter(cx: &mut TestAppContext) {
    let stand = StandIn::at(Replies::Never, NOW);
    let (_, cx) = conversation(cx, stand.clone());
    click(cx, "model-chip");
    cx.simulate_input("gpt 6");
    cx.run_until_parked();
    cx.simulate_keystrokes("right");
    cx.run_until_parked();
    assert!(shown(cx, "model-effort-xhigh"));
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert!(!shown(cx, "model-picker"));
    assert_eq!(picked(&stand).last().unwrap()["variant"], "medium");
}

#[gpui::test]
fn flow_escape_keeps_the_model(cx: &mut TestAppContext) {
    let stand = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = conversation(cx, stand);
    choose_gpt(cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!shown(cx, "model-picker"));
    assert_eq!(chip(&workspace, cx).as_deref(), Some("GPT-6"));
}

#[gpui::test]
fn flow_outside_keeps_the_model(cx: &mut TestAppContext) {
    let stand = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = conversation(cx, stand);
    choose_gpt(cx);
    cx.simulate_click(gpui::point(px(1200.), px(200.)), Modifiers::default());
    cx.run_until_parked();
    assert!(!shown(cx, "model-picker"));
    assert_eq!(chip(&workspace, cx).as_deref(), Some("GPT-6"));
}

#[gpui::test]
fn flow_enter_keeps_current_thinking(cx: &mut TestAppContext) {
    let stand = StandIn::at(Replies::Never, NOW);
    let (_, cx) = conversation(cx, stand);
    click(cx, "model-chip");
    click(cx, "model-effort-high");
    click(cx, "model-chip");
    cx.simulate_input("opus");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!shown(cx, "model-picker"));
    assert!(shown(cx, "model-chip-effort-High"));
}

#[gpui::test]
fn flow_double_click_keeps_current_thinking(cx: &mut TestAppContext) {
    let stand = StandIn::at(Replies::Never, NOW);
    let (_, cx) = conversation(cx, stand);
    click(cx, "model-chip");
    click(cx, "model-effort-high");
    click(cx, "model-chip");
    let row = "model-row-anthropic/claude-opus-5-5";
    let position = bounds(cx, row).unwrap().center();
    click(cx, row);
    assert!(shown(cx, "model-picker"));
    let button = gpui::MouseButton::Left;
    let modifiers = Modifiers::default();
    cx.simulate_event(gpui::MouseDownEvent { button, position, modifiers, click_count: 2, first_mouse: false });
    cx.simulate_event(gpui::MouseUpEvent { button, position, modifiers, click_count: 2 });
    cx.run_until_parked();
    assert!(!shown(cx, "model-picker"));
    assert!(shown(cx, "model-chip-effort-High"));
}

#[test]
fn full_access_has_its_own_icon_beside_fast_and_auto() {
    use kuvo::model_picker::approval_icon;
    use kuvo_box::approval::Approval;
    use kuvo_ui::icon::IconName;

    let full = approval_icon(&Approval::FullAccess);
    assert_ne!(full, IconName::Bolt);
    assert_ne!(full, approval_icon(&Approval::Auto));
    assert_eq!(full, IconName::Key);
}

#[gpui::test]
fn a_new_session_follows_the_computers_starting_model_through_sign_in_and_send(cx: &mut TestAppContext) {
    let stand = StandIn::at(Replies::Never, NOW);
    let earlier = json!({"providerID":"opencode","id":"flash-free"});
    let signed_in = json!({"providerID":"claude-code","id":"opus"});
    let offer = |starting: &Value| stand.set_offered_answer(json!({
        "models":[
            {"providerID":"opencode","id":"flash-free","name":"Flash","side":"engine","efforts":[],"aliases":[]},
            {"providerID":"claude-code","id":"opus","name":"Opus","side":"agents","efforts":[],"aliases":[]}
        ],
        "known":{"engine":true,"agents":true}, "starting":starting
    }));
    offer(&earlier);
    let (workspace, cx) = landing(cx, stand.clone());
    let composer = workspace.read_with(cx, |workspace, _| workspace.landing().clone());
    let current = |cx: &mut VisualTestContext| composer.read_with(cx, |composer, _| json!(composer.model()));
    assert_eq!(current(cx), earlier);
    offer(&signed_in);
    composer.update(cx, |composer, cx| composer.read_models(cx));
    cx.run_until_parked();
    assert_eq!(current(cx), signed_in);
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_input("Check the build");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let started = stand.seen_at("POST", "kuvo/sessions");
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].body.as_ref().unwrap()["model"], signed_in);
}

/// Its lines as a box says them: Claude Code's list from two hours ago, with `news` over it.
fn look(news: Option<Value>, news_at: Option<f64>, new: Value) -> Value {
    let rest = json!({ "tone": "quiet", "title": "Checked {ago}", "since": NOW - 2. * 3_600_000. });
    let mut lines = json!({ "rest": rest });
    if let Some(news) = news { lines["news"] = news; }
    if let Some(at) = news_at { lines["newsAt"] = json!(at); }
    json!({ "at": NOW, "agents": { "claude-code": lines }, "others": { "rest": rest }, "all": lines, "new": new })
}

/// A conversation on Claude Code's Opus, its picker open.
fn on_claude(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    // (What a box says over its own connection wakes the app from a thread of its own.)
    cx.executor().allow_parking();
    stand_in.set_model_state("ses_signup", json!({"model": {"providerID": "claude-code", "id": "opus"}, "name": "Opus", "runs": true}));
    let (workspace, cx) = conversation(cx, stand_in);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let client = view.read_with(cx, |view, _| view.client().clone());
    let mut found = kuvo::conversation::read_now(&client, "ses_signup").unwrap();
    found.place = kuvo_box::Where::Agents;
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(found), cx));
    cx.run_until_parked();
    click(cx, "model-chip");
    assert!(shown(cx, "model-picker"));
    (workspace, cx)
}

/// At rest there's a button and nothing else; "Nothing new" is said beside it and goes away.
#[gpui::test]
fn asking_for_the_models_again_takes_no_room_and_nothing_new_goes_away_by_itself(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_look(look(None, None, json!([])));
    let (_, cx) = on_claude(cx, stand_in.clone());
    // (Once it has come up into its place.)
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let (list, picker) = (bounds(cx, "model-list").unwrap(), bounds(cx, "model-picker").unwrap());
    assert!(shown(cx, "model-look-refresh") && !shown(cx, "model-look") && !shown(cx, "model-look-refresh-note"));
    assert!(stand_in.seen_at("POST", "kuvo/models/look").is_empty(), "opening it asks no agent");

    // By its key, from the search: under way, and not to press twice.
    stand_in.set_look_pressed(look(Some(json!({ "tone": "busy", "title": "Asking" })), None, json!([])));
    cx.simulate_keystrokes("secondary-r");
    cx.run_until_parked();
    let asked = stand_in.seen_at("POST", "kuvo/models/look");
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].body, Some(json!({ "provider": "claude-code" })));
    assert!(shown(cx, "model-look-refresh-turning") && shown(cx, "model-look-refresh-note") && !shown(cx, "model-look"));
    click(cx, "model-look-refresh");
    cx.simulate_keystrokes("secondary-r");
    cx.run_until_parked();
    assert_eq!(stand_in.seen_at("POST", "kuvo/models/look").len(), 1);

    stand_in.set_look(look(Some(json!({ "tone": "quiet", "title": "Nothing. Checked {ago}.", "short": "Nothing", "since": NOW + 1. })), Some(NOW + 1.), json!([])));
    until(cx, "how it ended", |cx| shown(cx, "model-look-refresh-note") && !shown(cx, "model-look-refresh-turning"));
    assert!(!shown(cx, "model-look"));
    cx.executor().advance_clock(std::time::Duration::from_secs(6));
    cx.run_until_parked();
    assert!(!shown(cx, "model-look-refresh-note"));
    assert_eq!((bounds(cx, "model-list"), bounds(cx, "model-picker")), (Some(list), Some(picker)));
}

/// What the person can act on gets a line, its room taken from the list.
#[gpui::test]
fn a_line_at_the_foot_says_what_a_look_brought_without_moving_the_picker(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_look(look(None, None, json!([])));
    let (_, cx) = on_claude(cx, stand_in.clone());
    let (list, picker) = (bounds(cx, "model-list").unwrap(), bounds(cx, "model-picker").unwrap());
    let found = json!({ "tone": "plain", "title": "Found", "detail": "Out too", "action": { "id": "update", "label": "Update", "providers": ["claude-code"] } });
    stand_in.set_look(look(Some(found), Some(NOW + 1.), json!([{ "providerID": "claude-code", "id": "opus", "at": NOW + 1. }])));
    until(cx, "what it brought", |cx| shown(cx, "model-look-detail"));
    assert!(shown(cx, "model-new-claude-code/opus") && !shown(cx, "model-new-claude-code/sonnet"));
    let line = bounds(cx, "model-look").unwrap();
    assert_eq!(bounds(cx, "model-picker"), Some(picker), "the picker stays where it is");
    assert_eq!(bounds(cx, "model-list").unwrap().origin, list.origin);
    assert!(line.top() >= bounds(cx, "model-list").unwrap().bottom());
    click(cx, "model-look-action");
    assert_eq!(stand_in.seen_at("POST", "kuvo/agents/api/kuvo/updates/claude-code").len(), 1);

    let failed = json!({ "tone": "warning", "title": "Failed", "detail": "A long reason ".repeat(20), "action": { "id": "update", "label": "Try Again", "providers": ["claude-code"] } });
    stand_in.set_look(look(Some(failed), None, json!([])));
    until(cx, "the failure", |cx| !shown(cx, "model-new-claude-code/opus"));
    assert_eq!((bounds(cx, "model-look"), bounds(cx, "model-picker")), (Some(line), Some(picker)), "nothing moves as it changes");

    // An agent that couldn't be asked is asked again from its line.
    let silent = json!({ "tone": "warning", "title": "Silent", "action": { "id": "look", "label": "Try Again", "providers": ["claude-code"] } });
    stand_in.set_look(look(Some(silent), Some(NOW + 2.), json!([])));
    until(cx, "no answer", |cx| !shown(cx, "model-look-detail"));
    click(cx, "model-look-action");
    assert_eq!(stand_in.seen_at("POST", "kuvo/models/look").len(), 1);
}

/// Get It takes the early version alone; Update takes the newest.
#[gpui::test]
fn an_early_version_is_taken_from_the_line_as_itself(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_agent_metadata("claude-code", json!({ "earlyVersions": false }));
    let early = json!({ "tone": "plain", "title": "Early", "detail": "Can have bugs", "action": { "id": "getEarly", "label": "Get It", "providers": ["claude-code"] } });
    stand_in.set_look(look(Some(early), None, json!([])));
    let (_, cx) = on_claude(cx, stand_in.clone());
    click(cx, "model-look-action");
    let asked = stand_in.seen_at("POST", "kuvo/agents/early-versions");
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].body, Some(json!({ "provider": "claude-code", "do": "get" })));
    assert!(stand_in.seen_at("POST", "kuvo/agents/api/kuvo/updates/claude-code").is_empty());
}

#[gpui::test]
fn news_from_before_the_picker_opened_is_no_news_and_a_new_model_is_marked_until_then(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let news = json!({ "tone": "plain", "title": "Found", "detail": "More" });
    let new = json!([{ "providerID": "claude-code", "id": "opus", "at": NOW - 1. }]);
    stand_in.set_look(look(Some(news.clone()), Some(NOW - 1.), new.clone()));
    let (_, cx) = on_claude(cx, stand_in.clone());
    assert!(shown(cx, "model-look-refresh") && !shown(cx, "model-look"));
    assert!(!shown(cx, "model-new-claude-code/opus"));
    // What still needs the person stays, whenever the picker opens.
    stand_in.set_look(look(Some(news), None, new));
    until(cx, "what still needs the person", |cx| shown(cx, "model-look-detail"));
}

#[gpui::test]
fn a_computer_that_cant_look_for_models_has_no_refresh_and_one_thats_offline_says_so(cx: &mut TestAppContext) {
    let older = StandIn::at(Replies::Never, NOW);
    let (_, older_cx) = on_claude(cx, older.clone());
    assert!(!shown(older_cx, "model-look-refresh"));
    assert!(older.seen_at("GET", "kuvo/models/look").is_empty());

    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_look(look(None, None, json!([])));
    let (_, cx) = on_claude(cx, stand_in.clone());
    let picker = bounds(cx, "model-picker");
    stand_in.set_down(true);
    click(cx, "model-look-refresh");
    // Not reached: said with how old the list is, and it can be pressed again.
    assert!(shown(cx, "model-look-detail") && !shown(cx, "model-look-refresh-turning"));
    assert_eq!(bounds(cx, "model-picker"), picker);
    stand_in.set_down(false);
    click(cx, "model-look-action");
    assert!(!shown(cx, "model-look"));
}

#[gpui::test]
fn a_session_on_another_computer_asks_the_agents_there(cx: &mut TestAppContext) {
    let laptop = StandIn::at(Replies::Never, NOW);
    laptop.share_setup_lists();
    let mini = laptop.peer_box("key_devbox").unwrap();
    let session = "ses_releases";
    mini.set_model_state(session, json!({"model":{"providerID":"claude-code","id":"opus"},"name":"Opus","runs":true}));
    laptop.set_look(look(None, None, json!([])));
    mini.set_look(look(None, None, json!([])));
    let (workspace, cx) = landing(cx, laptop.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session_now(session, window, cx));
    cx.run_until_parked();
    click(cx, "model-chip");
    click(cx, "model-look-refresh");
    assert_eq!(mini.seen_at("POST", "kuvo/models/look").len(), 1);
    assert!(laptop.seen_at("POST", "kuvo/models/look").is_empty());
}
