//! Accounts on all your computers, against the stand-in box: each account once, what's wrong with
//! it named with its computer and put right there, and signing in somewhere without leaving.

use gpui::{AppContext as _, Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::settings::SettingsView;
use kuvo::settings::sign_in::SignIn;
use kuvo::stand_in::settings::every_account::{How, Own};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::accounts::{Method, Side};
use kuvo_ui::{Appearance, Theme};

const NOW: f64 = 1_794_650_000_000.0;
const SAM: Own = Own { agent: "claude-code", label: None, who: "sam@example.com", plan: Some("Max"), ended: false };
const WORK: Own = Own { agent: "claude-code", label: Some("Work"), who: "sam@studio.example", plan: Some("Team"), ended: false };
const CODEX: Own = Own { agent: "codex-cli", label: None, who: "sam@example.com", plan: Some("Plus"), ended: false };
/// Sam's Claude Code account: its row, whichever computers have it.
const SAMS: &str = "row-account-claude-sam@example.com-plan";
const WORKS: &str = "row-account-claude-sam@studio.example-plan";

/// This Mac with Sam's accounts and one for work, and devbox, where Sam's is signed out.
fn two() -> (StandIn, StandIn) {
    let mac = StandIn::at(Replies::Never, NOW);
    mac.tell_accounts(&[("key_devbox", "devbox")]);
    let devbox = mac.peer_box("key_devbox").expect("devbox");
    mac.settings(|settings| settings.accounts_are(&[SAM, WORK, CODEX], &["antigravity"]));
    devbox.settings(|settings| settings.accounts_are(&[Own { ended: true, ..SAM }, CODEX], &[]));
    (mac, devbox)
}

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1280.), px(1600.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    click(cx, "column-settings");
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

fn settings(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<SettingsView> {
    workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Settings).and_then(|view| view.read(cx).settings().cloned())).expect("Settings")
}

fn words(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    settings(workspace, cx).read_with(cx, |view, _| view.page_words())
}

/// Each account is one row that says only what differs; the sidebar says one needs you whichever
/// page is open, and its button signs in on the computer where it's signed out, not on this one.
#[gpui::test]
fn an_account_signed_out_elsewhere_is_signed_in_there_from_its_row(cx: &mut TestAppContext) {
    let (mac, devbox) = two();
    let (workspace, cx) = open(cx, mac.clone());
    click(cx, "setting-general");
    assert!(shown(cx, "setting-accounts-standing") && shown(cx, "setting-accounts-dot"), "said beside its name");
    click(cx, "setting-accounts");
    let said = words(&workspace, cx);
    assert!(said.contains("Signed out on devbox. Agents there can’t use it."), "{said}");
    assert!(said.contains("\nThis Mac\n"), "the work account: {said}");
    assert_eq!(said.matches("sam@example.com").count(), 2, "Claude Code's and Codex's, once each: {said}");
    click(cx, &format!("{SAMS}-trouble-0-button"));
    // Where its button was, and what it asks for in the small card there: nothing opens over the page.
    assert!(shown(cx, "account-row") && shown(cx, "opening-card") && shown(cx, "sign-in-code"), "{}", words(&workspace, cx));
    assert!(!shown(cx, &format!("{SAMS}-trouble-0-button")));
    assert!(devbox.seen_at("GET", "kuvo/sign-in/methods").len() + devbox.seen_at("POST", "kuvo/sign-in/start").len() > 0, "asked of devbox");
    assert!(mac.seen_at("POST", "kuvo/sign-in/start").is_empty(), "nothing starts on this Mac");
    // Signed in there: nothing is left to say, here or in the sidebar.
    devbox.settings(|settings| settings.accounts_are(&[SAM, CODEX], &[]));
    click(cx, "account-row-cancel");
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(!shown(cx, "account-row"));
    assert!(!shown(cx, &format!("{SAMS}-trouble-0-button")), "{}", words(&workspace, cx));
    assert!(!shown(cx, "setting-accounts-dot"));
}

/// Signing out says on which computers, and is done on each of them.
#[gpui::test]
fn signing_out_is_done_on_every_computer_that_has_the_account(cx: &mut TestAppContext) {
    let (mac, devbox) = two();
    devbox.settings(|settings| settings.accounts_are(&[SAM, CODEX], &[]));
    let (workspace, cx) = open(cx, mac.clone());
    click(cx, "setting-accounts");
    click(cx, "row-account-codex-sam@example.com-plan-menu");
    click(cx, "menu-item-Sign Out…");
    assert!(shown(cx, "settings-confirm"), "it asks first");
    assert_eq!(devbox.agent_stands("codex-cli"), "signedIn", "nothing before the answer");
    click(cx, "confirm-go");
    for (name, computer) in [("This Mac", &mac), ("devbox", &devbox)] {
        assert_eq!(computer.agent_stands("codex-cli"), "signedOut", "{name}");
    }
    assert!(!shown(cx, "row-account-codex-sam@example.com-plan"), "{}", words(&workspace, cx));
}

/// Adding an account asks which computer, and nothing else; its plans open over the app. An agent
/// that isn't there yet is installed by the same press, and its sign-in opens by itself.
#[gpui::test]
fn adding_an_account_opens_the_plans_of_the_computer_picked(cx: &mut TestAppContext) {
    let (mac, devbox) = two();
    let (workspace, cx) = open(cx, mac.clone());
    click(cx, "setting-accounts");
    click(cx, "row-add-account-add-account");
    assert!(shown(cx, "menu-item-On This Mac") && shown(cx, "menu-item-On devbox") && !shown(cx, "menu-item-Antigravity"));
    click(cx, "menu-item-On devbox");
    let opening = workspace.read_with(cx, |workspace, _| workspace.opening().cloned()).expect("the plans, over the app");
    assert_eq!(opening.read_with(cx, |opening, _| (opening.title().to_string(), opening.computer().map(str::to_owned))), ("Add an account on devbox.".into(), Some("key_devbox".into())));
    assert_eq!(devbox.agent_stands("antigravity"), "notInstalled");
    click(cx, "opening-plan-agent-antigravity");
    assert_eq!((devbox.agent_stands("antigravity"), mac.agent_stands("antigravity")), ("signedOut".to_owned(), "signedOut".to_owned()));
    assert!(!devbox.seen_at("GET", "kuvo/sign-in/methods").is_empty(), "its sign-in follows");
    assert!(mac.seen_at("GET", "kuvo/sign-in/methods").is_empty(), "nothing is asked of this Mac");
}

/// A plan that computer has already takes a second account beside the first.
#[gpui::test]
fn a_plan_signed_in_to_takes_another_account(cx: &mut TestAppContext) {
    let (mac, devbox) = two();
    let (_, cx) = open(cx, mac.clone());
    click(cx, "setting-accounts");
    click(cx, "row-add-account-add-account");
    click(cx, "menu-item-On devbox");
    click(cx, "opening-plan-agent-codex-cli");
    assert_eq!(devbox.seen_at("POST", "kuvo/agents/api/kuvo/accounts").len(), 1, "an account beside devbox's own");
    assert!(mac.seen_at("POST", "kuvo/agents/api/kuvo/accounts").is_empty());
}

/// A computer that isn't reached can't have one added now, and the menu says why.
#[gpui::test]
fn no_account_is_added_on_a_computer_thats_away(cx: &mut TestAppContext) {
    let (mac, _) = two();
    mac.set_away("key_devbox", true);
    let (workspace, cx) = open(cx, mac);
    click(cx, "setting-accounts");
    click(cx, "row-add-account-add-account");
    click(cx, "menu-item-On devbox");
    assert!(workspace.read_with(cx, |workspace, _| workspace.opening().is_none()));
}

/// What a computer that doesn't answer had is said as it was, when, and why nothing can be done.
#[gpui::test]
fn a_computer_away_shows_how_it_was_and_offers_nothing_there(cx: &mut TestAppContext) {
    let (mac, _) = two();
    mac.accounts_stand("key_devbox", How::Away(Some("at 14:05".into())));
    let (workspace, cx) = open(cx, mac.clone());
    click(cx, "setting-accounts");
    let said = words(&workspace, cx);
    assert!(said.contains("devbox isn’t answering. This is how it was at 14:05."), "{said}");
    assert!(said.contains("Not answering"), "{said}");
    assert!(shown(cx, &format!("{SAMS}-trouble-0")) && !shown(cx, &format!("{SAMS}-trouble-0-button")));
    // Never heard: nothing is made up about it.
    mac.accounts_never_told("key_devbox");
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    click(cx, "setting-general");
    click(cx, "setting-accounts");
    let said = words(&workspace, cx);
    assert!(said.contains("Its accounts aren’t known yet.") && !said.contains("Signed out") && !said.contains("\nThis Mac\n"), "{said}");
}

/// An agent's mark stands once at its name; its accounts have none, and OpenCode's have their
/// provider's. A row is one line that says where the account is, whole under the pointer where it's
/// counted, and nothing pushes its menu out of a narrow window.
#[gpui::test]
fn an_agents_mark_is_at_its_name_and_a_row_says_where_the_account_is(cx: &mut TestAppContext) {
    let mac = StandIn::at(Replies::Never, NOW);
    mac.tell_accounts(&[("key_devbox", "devbox"), ("key_studio", "Samanthas-MacBook-Pro.local"), ("key_lab", "lab")]);
    let named = "Shared with the whole team until March";
    for (key, labels) in [("", ["OAuth"]), ("key_devbox", ["OAuth"]), ("key_studio", ["OAuth"]), ("key_lab", [named])] {
        let computer = if key.is_empty() { mac.clone() } else { mac.peer_box(key).unwrap() };
        computer.settings(|settings| {
            settings.accounts_are(&[SAM, CODEX], &["opencode-agent"]);
            settings.providers_are(&[("google", "Google", "oauth", &labels)]);
        });
    }
    let (workspace, cx) = open(cx, mac);
    click(cx, "setting-accounts");
    let said = words(&workspace, cx);
    assert!(said.contains("3 computers") && said.contains("\nlab\n") && !said.contains("OAuth") && !said.contains("Not on"), "{said}");
    let (own, team) = ("row-account-opencode-google-plan".to_owned(), format!("row-account-opencode-google {}-plan", named.to_lowercase()));
    assert!(!shown(cx, &format!("{SAMS}-mark")), "its agent's is at its name");
    assert!(shown(cx, &format!("{own}-mark")) && shown(cx, &format!("{team}-mark")), "each provider's own");
    assert_eq!((0..12).filter(|at| shown(cx, &format!("settings-group-{at}-mark"))).count(), 3, "Claude Code's, Codex's and OpenCode's");
    cx.simulate_resize(size(px(760.), px(1600.)));
    cx.run_until_parked();
    let row = bounds(cx, &team).expect("its row");
    for part in ["mark", "chip", "aside", "menu"] {
        let part_is = bounds(cx, &format!("{team}-{part}")).unwrap_or_else(|| panic!("no {part}"));
        assert!(part_is.left() >= row.left() && part_is.right() <= row.right() && part_is.size.width > px(8.), "{part}: {part_is:?} in {row:?}");
    }
}

/// Every coding agent's account is told, whichever agent it is: signed in, signed out, with a way
/// to put it right.
#[gpui::test]
fn every_coding_agent_is_told_alike(cx: &mut TestAppContext) {
    let (mac, devbox) = two();
    let all = ["claude-code", "codex-cli", "antigravity", "cursor"];
    let list: Vec<Own> = all.iter().map(|agent| Own { agent, plan: None, ..SAM }).collect();
    mac.settings(|settings| settings.accounts_are(&list, &[]));
    let ended: Vec<Own> = list.iter().map(|own| Own { ended: true, ..*own }).collect();
    devbox.settings(|settings| settings.accounts_are(&ended, &[]));
    let (workspace, cx) = open(cx, mac);
    click(cx, "setting-accounts");
    for service in ["claude", "codex", "antigravity", "cursor"] {
        assert!(shown(cx, &format!("row-account-{service}-sam@example.com-plan-trouble-0-button")), "{service}: {}", words(&workspace, cx));
    }
}

/// A key takes a while where its agent's program is loaded first: Cancel gives it up on its computer
/// too, by the name it was sent with.
#[gpui::test]
fn cancel_gives_up_a_key_being_added(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let mac = StandIn::at(Replies::Never, NOW);
    let asked = |action: &str| -> Vec<String> {
        let actions = mac.seen_at("POST", "kuvo/sign-in/action").into_iter().filter_map(|seen| seen.body);
        actions.filter(|body| body["action"] == action).map(|body| body["attempt"].as_str().expect("its name").to_owned()).collect()
    };
    let client = BoxClient::new(mac.clone());
    let sheet = cx.new(|cx| {
        let beside = cx.focus_handle();
        SignIn::new(client, true, Side::Agents, "cursor", "Grok Build", beside, cx)
    });
    let key: Method = serde_json::from_value(serde_json::json!({ "id": "key", "type": "key", "label": "Use an API key" })).unwrap();
    let paste = |cx: &mut TestAppContext| sheet.update(cx, |sheet, cx| {
        sheet.pick(key.clone(), cx);
        sheet.key_field().clone().update(cx, |field, cx| field.set_text("made-up", cx));
        sheet.submit_key(cx);
    });
    // (Under way: nothing has answered yet, as nothing ran.)
    paste(cx);
    sheet.update(cx, |sheet, cx| sheet.close(cx));
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while asked("cancel").is_empty() && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(asked("cancel").len(), 1, "Cancel never reached its computer");
    assert!(asked("cancel")[0].starts_with("key_"));

    // The next one goes by another name, and once it's added there's nothing to cancel.
    paste(cx);
    cx.run_until_parked();
    let added = asked("addKey");
    assert!(added.len() == 1 && added[0] != asked("cancel")[0], "{added:?}");
    sheet.update(cx, |sheet, cx| sheet.close(cx));
    cx.run_until_parked();
    assert_eq!(asked("cancel").len(), 1);
}

/// Pressed again while its first is on the way, however it's pressed: a key is added once, so that
/// Cancel leaves none that can still be saved.
#[gpui::test]
fn cancel_leaves_no_key_of_one_pressed_twice(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    #[derive(Clone, Copy, Debug)]
    enum Press { Button, Return, ReturnInItsForm }
    let mut left = Vec::new();
    for press in [Press::Button, Press::Return, Press::ReturnInItsForm] {
        let mac = StandIn::at(Replies::Never, NOW);
        let asked = |action: &str| -> Vec<String> {
            let actions = mac.seen_at("POST", "kuvo/sign-in/action").into_iter().filter_map(|seen| seen.body);
            actions.filter(|body| body["action"] == action).map(|body| body["attempt"].as_str().expect("its name").to_owned()).collect()
        };
        let client = BoxClient::new(mac.clone());
        let window = cx.add_window(|_, cx| {
            let beside = cx.focus_handle();
            SignIn::new(client, true, Side::Engine, "openai", "OpenAI", beside, cx)
        });
        let sheet = window.root(cx).unwrap();
        let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(size(px(600.), px(500.)));
        let form = serde_json::json!([{ "key": "region", "type": "string", "title": "Region", "default": "eu" }]);
        let key: Method = serde_json::from_value(serde_json::json!({ "id": "key", "type": "key", "label": "Use an API key", "form": form })).unwrap();
        sheet.update(cx, |sheet, cx| {
            sheet.pick(key, cx);
            sheet.key_field().clone().update(cx, |field, cx| field.set_text("made-up", cx));
            cx.notify();
        });
        cx.run_until_parked();
        if let Press::ReturnInItsForm = press {
            cx.simulate_keystrokes("tab");
        }
        // (Nothing else runs meanwhile, as `simulate_click` would have it.)
        let at = bounds(cx, "sign-in-connect").expect("Connect").center();
        let again = |cx: &mut VisualTestContext| cx.update(|window, cx| match press {
            Press::Button => {
                let button = gpui::MouseButton::Left;
                window.dispatch_event(gpui::PlatformInput::MouseDown(gpui::MouseDownEvent { button, position: at, click_count: 1, ..Default::default() }), cx);
                window.dispatch_event(gpui::PlatformInput::MouseUp(gpui::MouseUpEvent { button, position: at, click_count: 1, ..Default::default() }), cx);
            }
            Press::Return | Press::ReturnInItsForm => {
                window.dispatch_keystroke(gpui::Keystroke::parse("enter").unwrap(), cx);
            }
        });
        again(cx);
        // Sent, and its answer not heard yet.
        for _ in 0..200 {
            if !asked("addKey").is_empty() { break; }
            cx.executor().tick();
        }
        assert_eq!(asked("addKey").len(), 1, "{press:?}: it was never sent");
        again(cx);
        sheet.update(cx, |sheet, cx| sheet.close(cx));
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while asked("cancel").is_empty() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        cx.run_until_parked();
        if asked("cancel") != asked("addKey") { left.push(press); }
    }
    assert!(left.is_empty(), "one of its keys can still be saved: {left:?}");
}

/// One computer: nothing names it, no agent nobody signed in to has a row, and Add Account opens
/// the plans at once.
#[gpui::test]
fn with_one_computer_adding_an_account_opens_the_plans(cx: &mut TestAppContext) {
    let mac = StandIn::at(Replies::Never, NOW);
    mac.tell_accounts(&[]);
    mac.computers_alone();
    mac.settings(|settings| settings.accounts_are(&[CODEX], &["claude-code"]));
    let (workspace, cx) = open(cx, mac);
    click(cx, "setting-accounts");
    let said = words(&workspace, cx);
    assert!(said.contains("sam@example.com") && !said.contains("Claude Code"), "{said}");
    assert_eq!(settings(&workspace, cx).read_with(cx, |view, _| view.needs("accounts").map(str::to_owned)), None);
    click(cx, "row-add-account-add-account");
    let opening = workspace.read_with(cx, |workspace, _| workspace.opening().cloned()).expect("there's nothing to choose first");
    assert_eq!(opening.read_with(cx, |opening, _| opening.title().to_string()), format!("Add an account on {}.", kuvo::launch::HERE));
}

/// What was refused of an account is said of it only while it's the one it was refused of.
#[gpui::test]
fn a_refusal_goes_once_its_account_changed(cx: &mut TestAppContext) {
    let (mac, devbox) = two();
    let (workspace, cx) = open(cx, mac.clone());
    click(cx, "setting-accounts");
    let view = settings(&workspace, cx);
    let refuse = |cx: &mut VisualTestContext| view.update(cx, |view, cx| view.draw_refused("account-claude-sam@example.com-plan", "It couldn’t be signed out.", cx));
    let read = |cx: &mut VisualTestContext| {
        view.update(cx, |view, cx| view.shown(cx));
        cx.run_until_parked();
    };
    let said = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.problem().map(str::to_owned));
    refuse(cx);
    read(cx);
    assert!(said(cx).is_some(), "nothing changed");
    // Signed in to again on devbox meanwhile: it isn't the row that was refused any more.
    devbox.settings(|settings| settings.accounts_are(&[SAM, CODEX], &[]));
    read(cx);
    assert_eq!(said(cx), None);
    // Gone from every computer: nothing over the page either.
    refuse(cx);
    mac.settings(|settings| settings.accounts_are(&[WORK, CODEX], &[]));
    devbox.settings(|settings| settings.accounts_are(&[CODEX], &[]));
    read(cx);
    assert_eq!(said(cx), None);
}
