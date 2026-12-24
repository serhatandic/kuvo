//! Runs on (docs/architecture/message-delivery.md, "Removing the computer picker"): a new session's
//! composer, and New Bot, say which of your computers it runs on, as the nearest box lists them
//! (`kuvo/setup/runs-on/events`). This computer first; one that's away says when it was last seen
//! and can't be picked; a start goes to the box of the computer picked, saying so, in that
//! computer's own folder (a project's + in the sidebar picks its computer too). The boxes are the
//! stand-in and its peer (`devbox`); clicks and typing go through the window.

use gpui::{Bounds, Entity, Focusable as _, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::models::StartIn;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const MINUTE: f64 = 60_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1100.), px(1600.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| workspace.new_session(None, window, cx));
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

fn runs_on(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, cx| workspace.landing().read(cx).runs_on().map(str::to_owned))
}

fn write(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, words: &str) {
    let field = workspace.read_with(cx, |workspace, cx| workspace.landing().read(cx).field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_input(words);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
}

#[gpui::test]
fn a_new_session_runs_on_the_computer_picked_and_starts_on_its_box(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    let (workspace, cx) = open(cx, stand_in.clone());
    // One choice of computer, beside the model: this one first.
    assert!(shown(cx, "runs-on-chip") && shown(cx, "model-chip"));
    assert_eq!(runs_on(&workspace, cx), None);
    click(cx, "runs-on-chip");
    assert!(shown(cx, "menu-item-This Mac") && shown(cx, "menu-item-devbox"));
    click(cx, "menu-item-devbox");
    assert_eq!(runs_on(&workspace, cx).as_deref(), Some("key_devbox"));
    // What it can start on is devbox's to say: read there.
    assert!(!devbox.seen_at("GET", "kuvo/models/offered").is_empty(), "its models are read on devbox");

    let here_before = stand_in.seen_at("POST", "kuvo/sessions").len();
    write(&workspace, cx, "Look at the deploy logs");
    let started = devbox.seen_at("POST", "kuvo/sessions");
    assert_eq!(started.len(), 1, "started on devbox's box");
    assert_eq!(started[0].body.as_ref().unwrap()["computer"], json!("key_devbox"), "the start says where it's for");
    assert_eq!(stand_in.seen_at("POST", "kuvo/sessions").len(), here_before, "nothing started on this computer");
    // It opens, read where it runs.
    let opened = workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)).expect("the new session opens");
    let client = workspace.read_with(cx, |workspace, _| workspace.client_for(&opened)).expect("its computer's box");
    assert!(!client.here(), "its conversation is devbox's");
}

#[gpui::test]
fn an_away_computer_says_when_it_was_seen_and_cant_be_picked(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    stand_in.setup_away("key_devbox", NOW - 3.0 * 60.0 * MINUTE, false);
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "runs-on-chip");
    assert!(shown(cx, "menu-item-devbox"), "still listed");
    let rows = workspace.read_with(cx, |workspace, _| workspace.runs_on().to_vec());
    assert!(rows.iter().any(|row| row.computer.id == "key_devbox" && row.away && row.last_seen == Some(NOW - 3.0 * 60.0 * MINUTE)));
    let seen = devbox.seen().len();
    click(cx, "menu-item-devbox");
    assert_eq!(runs_on(&workspace, cx), None, "this computer stays picked");
    assert_eq!(devbox.seen().len(), seen, "an away computer isn't asked");
}

#[gpui::test]
fn a_computer_asleep_on_standby_is_picked_and_what_it_offers_is_read_once_its_box_wakes_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    stand_in.set_startable("key_devbox", json!([]));
    // A rented computer asleep on standby: listed, not away, and not reached by this window yet.
    stand_in.peer_asleep("key_devbox");
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "runs-on-chip");
    click(cx, "menu-item-devbox");
    assert_eq!(runs_on(&workspace, cx).as_deref(), Some("key_devbox"), "it's picked though this window doesn't reach it yet");
    // Its box woke it for the projects it was asked for there: what it offers is read there now.
    assert!(!stand_in.seen_at("GET", "kuvo/projects/startable").is_empty(), "this computer's box was asked, and woke it");
    assert!(!devbox.seen_at("GET", "kuvo/models/offered").is_empty(), "its models are read on devbox once it's awake");
    assert!(shown(cx, "model-chip"));

    let here_before = stand_in.seen_at("POST", "kuvo/sessions").len();
    write(&workspace, cx, "Look at the deploy logs");
    assert_eq!(devbox.seen_at("POST", "kuvo/sessions").len(), 1, "started on devbox's box");
    assert_eq!(stand_in.seen_at("POST", "kuvo/sessions").len(), here_before, "nothing started on this computer");
}

#[gpui::test]
fn with_one_computer_there_is_no_runs_on(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, cx) = open(cx, stand_in);
    assert!(shown(cx, "model-chip"));
    assert!(!shown(cx, "runs-on-chip"));
}

// Two computers each with a project called "Kuvo Code", in a folder of its own on each: this
// computer's, and devbox's (listed as `key_devbox:<folder>`).
const HERE_KUVO: &str = "/Users/sam/Desktop/main/kuvo-ai";
const DEVBOX_KUVO: &str = "/Users/sam/Projects/kuvo-ai";

fn two_kuvo_codes() -> (StandIn, StandIn) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    BoxClient::new(stand_in.clone()).make_project(HERE_KUVO, Some("Kuvo Code"), &[]).unwrap();
    BoxClient::new(devbox.clone()).make_project(DEVBOX_KUVO, Some("Kuvo Code"), &[]).unwrap();
    (stand_in, devbox)
}

fn devbox_kuvo() -> String {
    format!("key_devbox:{DEVBOX_KUVO}")
}

fn place(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> StartIn {
    workspace.read_with(cx, |workspace, _| workspace.landing_place())
}

/// The folder each start asked of a box, in order.
fn started_in(stand_in: &StandIn) -> Vec<Value> {
    stand_in.seen_at("POST", "kuvo/sessions").iter().map(|seen| seen.body.as_ref().unwrap()["project"].clone()).collect()
}

#[gpui::test]
fn the_plus_on_another_computers_project_starts_a_session_there_in_its_folder(cx: &mut TestAppContext) {
    let (stand_in, devbox) = two_kuvo_codes();
    let (workspace, cx) = open(cx, stand_in.clone());
    // Every project row has its +, this computer's and devbox's.
    assert!(shown(cx, &format!("new-in-{HERE_KUVO}")));
    click(cx, &format!("new-in-{}", devbox_kuvo()));
    assert_eq!(runs_on(&workspace, cx).as_deref(), Some("key_devbox"), "it runs on devbox");
    assert_eq!(place(&workspace, cx), StartIn::Project(devbox_kuvo()), "in devbox's Kuvo Code");

    write(&workspace, cx, "Look at the deploy logs");
    let started = devbox.seen_at("POST", "kuvo/sessions");
    assert_eq!(started.len(), 1, "started on devbox's box");
    assert_eq!(started[0].body.as_ref().unwrap()["project"], json!(DEVBOX_KUVO), "in its folder there");
    assert_eq!(started[0].body.as_ref().unwrap()["computer"], json!("key_devbox"));
    assert!(started_in(&stand_in).is_empty(), "nothing started on this computer");
}

#[gpui::test]
fn the_plus_on_this_computers_project_starts_here_though_another_was_picked(cx: &mut TestAppContext) {
    let (stand_in, devbox) = two_kuvo_codes();
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "runs-on-chip");
    click(cx, "menu-item-devbox");
    assert_eq!(runs_on(&workspace, cx).as_deref(), Some("key_devbox"));
    click(cx, &format!("new-in-{HERE_KUVO}"));
    assert_eq!(runs_on(&workspace, cx), None, "this computer's project runs on this computer");
    assert_eq!(place(&workspace, cx), StartIn::Project(HERE_KUVO.to_owned()));
    write(&workspace, cx, "Look at the deploy logs");
    assert_eq!(started_in(&stand_in), vec![json!(HERE_KUVO)], "started here, in its folder");
    assert!(devbox.seen_at("POST", "kuvo/sessions").is_empty(), "nothing started on devbox");
}

#[gpui::test]
fn an_away_computers_project_has_its_plus_off_saying_why(cx: &mut TestAppContext) {
    let (stand_in, devbox) = two_kuvo_codes();
    stand_in.setup_away("key_devbox", NOW - 3.0 * 60.0 * MINUTE, false);
    let (workspace, cx) = open(cx, stand_in.clone());
    let seen = devbox.seen().len();
    let before = place(&workspace, cx);
    click(cx, &format!("new-in-{}", devbox_kuvo()));
    assert_eq!(runs_on(&workspace, cx), None, "nothing picked");
    assert_eq!(place(&workspace, cx), before, "not set to start there");
    assert_eq!(devbox.seen().len(), seen, "an away computer isn't asked");
    // Why, as the pointer rests on it.
    let plus = bounds(cx, &format!("new-in-{}", devbox_kuvo())).unwrap();
    cx.simulate_mouse_move(plus.center(), None, Modifiers::default());
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(shown(cx, "tooltip-devbox isn’t answering · seen 3h"), "it says why");
}

#[gpui::test]
fn choosing_another_computer_with_kuvo_code_picked_starts_in_that_computers_kuvo_code(cx: &mut TestAppContext) {
    let (stand_in, devbox) = two_kuvo_codes();
    let (workspace, cx) = open(cx, stand_in.clone());
    // This computer's Kuvo Code, from the project chip.
    click(cx, "project-chip");
    click(cx, &format!("start-in-{HERE_KUVO}"));
    assert_eq!(place(&workspace, cx), StartIn::Project(HERE_KUVO.to_owned()));
    // Then devbox under Runs on: its own Kuvo Code, never this computer's folder.
    click(cx, "runs-on-chip");
    click(cx, "menu-item-devbox");
    assert_eq!(place(&workspace, cx), StartIn::Project(devbox_kuvo()), "devbox's Kuvo Code");
    // And so it stays as New Session opens again.
    workspace.update_in(cx, |workspace, window, cx| workspace.new_session(None, window, cx));
    cx.run_until_parked();
    assert_eq!(runs_on(&workspace, cx).as_deref(), Some("key_devbox"));
    assert_eq!(place(&workspace, cx), StartIn::Project(devbox_kuvo()), "still devbox's Kuvo Code");

    write(&workspace, cx, "Look at the deploy logs");
    assert_eq!(started_in(&devbox), vec![json!(DEVBOX_KUVO)], "started on devbox, in its folder");
    assert!(started_in(&stand_in).is_empty(), "nothing started here");
}

// This computer's Website, which devbox has none of: devbox's list (as this computer's box says it)
// offers it, put there as a session starts.
const HERE_SITE: &str = "/Users/sam/Projects/website";
const DEVBOX_NOTES: &str = "/home/sam/notes";

fn website_put() -> Value {
    json!({ "from": "key_stand_in", "source": HERE_SITE, "remote": "git@github.com:sam/website.git" })
}

fn website_here(listed_on: &str) -> (StandIn, StandIn) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    BoxClient::new(devbox.clone()).make_project(DEVBOX_NOTES, Some("Notes"), &[]).unwrap();
    BoxClient::new(stand_in.clone()).make_project(HERE_SITE, Some("Website"), &[]).unwrap();
    stand_in.set_startable(
        listed_on,
        json!([
            { "name": "Notes", "computer": listed_on, "directory": DEVBOX_NOTES, "start": DEVBOX_NOTES, "placed": false },
            { "name": "Website", "computer": "key_stand_in", "directory": HERE_SITE, "start": website_put(), "placed": false },
        ]),
    );
    (stand_in, devbox)
}

#[gpui::test]
fn a_project_picked_here_goes_with_a_new_session_to_a_computer_that_has_none_of_it(cx: &mut TestAppContext) {
    let (stand_in, devbox) = website_here("key_devbox");
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "project-chip");
    click(cx, &format!("start-in-{HERE_SITE}"));
    assert_eq!(place(&workspace, cx), StartIn::Project(HERE_SITE.to_owned()));
    click(cx, "runs-on-chip");
    click(cx, "menu-item-devbox");
    assert_eq!(stand_in.seen_at("GET", "kuvo/projects/startable").len(), 1, "what devbox can start in is asked of this computer's box");
    assert_eq!(place(&workspace, cx), StartIn::Placed(serde_json::from_value(website_put()).unwrap()), "Website, put on devbox as it starts");
    // And so it stays as New Session opens again.
    workspace.update_in(cx, |workspace, window, cx| workspace.new_session(None, window, cx));
    cx.run_until_parked();
    assert_eq!(place(&workspace, cx), StartIn::Placed(serde_json::from_value(website_put()).unwrap()), "still Website");
    // In the menu it's checked where it is, and choosing it again changes nothing.
    click(cx, "project-chip");
    assert!(shown(cx, &format!("start-in-{HERE_SITE}-on")));
    click(cx, &format!("start-in-{HERE_SITE}"));
    assert_eq!(place(&workspace, cx), StartIn::Placed(serde_json::from_value(website_put()).unwrap()));

    write(&workspace, cx, "Fix the footer");
    let asked = stand_in.seen_at("POST", "kuvo/sessions");
    assert_eq!(asked.len(), 1, "asked of this computer's box");
    assert_eq!(asked[0].body.as_ref().unwrap()["project"], website_put(), "the project, from where it is");
    assert_eq!(asked[0].body.as_ref().unwrap()["computer"], json!("key_devbox"), "for devbox");
    assert_eq!(devbox.seen_at("POST", "kuvo/sessions").len(), 1, "which starts it there");
    let opened = workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)).expect("the new session opens");
    let client = workspace.read_with(cx, |workspace, _| workspace.client_for(&opened)).expect("its computer's box");
    assert!(!client.here(), "its conversation is devbox's");
}

#[gpui::test]
fn another_computers_own_project_from_the_list_starts_in_its_folder_there(cx: &mut TestAppContext) {
    let (stand_in, devbox) = website_here("key_devbox");
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "runs-on-chip");
    click(cx, "menu-item-devbox");
    click(cx, "project-chip");
    click(cx, &format!("start-in-key_devbox:{DEVBOX_NOTES}"));
    assert_eq!(place(&workspace, cx), StartIn::Project(format!("key_devbox:{DEVBOX_NOTES}")));
    write(&workspace, cx, "Tidy the notes");
    assert_eq!(started_in(&devbox), vec![json!(DEVBOX_NOTES)], "started on devbox, in its folder");
    assert!(started_in(&stand_in).is_empty(), "nothing asked of this computer's box");
}

#[gpui::test]
fn a_computer_whose_list_cant_be_said_starts_in_one_of_its_own_projects(cx: &mut TestAppContext) {
    // (This box lists another computer's, not devbox's: devbox's is 503, as one away.)
    let (stand_in, _devbox) = website_here("key_other");
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "project-chip");
    click(cx, &format!("start-in-{HERE_SITE}"));
    click(cx, "runs-on-chip");
    click(cx, "menu-item-devbox");
    assert_eq!(stand_in.seen_at("GET", "kuvo/projects/startable").len(), 1);
    assert!(matches!(place(&workspace, cx), StartIn::Project(key) if key.starts_with("key_devbox:")), "devbox's own, as its lists have it");
}

#[gpui::test]
fn a_new_bot_is_made_on_the_computer_picked_in_runs_on(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    click(cx, "new-runs-on-menu");
    click(cx, "menu-item-devbox");
    assert!(!devbox.seen_at("GET", "kuvo/bots/templates").is_empty(), "what a bot can be there is devbox's to say");
    click(cx, "new-name-field");
    cx.simulate_input("Watcher");
    click(cx, "new-job-field");
    cx.simulate_input("Check the build logs.");
    let here_before = stand_in.seen_at("POST", "kuvo/bots").len();
    devbox.bots_changeable(false);
    click(cx, "new-create");
    assert!(shown(cx, "new-error"));
    // A late list between attempts must not switch the retry to this computer.
    let page = workspace.read_with(cx, |workspace, cx| workspace.area_view(kuvo::area::Area::Bots).unwrap().read(cx).page().unwrap().clone());
    page.update(cx, |page, cx| page.set_runs_on(Vec::new(), NOW, cx));
    cx.run_until_parked();
    assert!(shown(cx, "new-runs-on-value-devbox"));
    devbox.bots_changeable(true);
    click(cx, "new-create");
    assert_eq!(devbox.seen_at("POST", "kuvo/bots").len(), 2, "both attempts on devbox");
    let bots = BoxClient::new(devbox.clone()).bots_said().unwrap();
    let watcher = bots.bots.iter().find(|bot| bot.name == "Watcher").unwrap();
    assert_eq!(devbox.messages_of(&watcher.session)[0]["text"], "Check the build logs.");
    assert_eq!(stand_in.seen_at("POST", "kuvo/bots").len(), here_before, "not on this computer");
}

/// New Bot's effort is the computer's it was picked on: another computer starts again at its own
/// model, and the bot is made there, at the effort picked there.
#[gpui::test]
fn a_new_bots_effort_goes_to_the_computer_its_made_on(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    devbox.catalog_bots(vec![StandIn::catalog_bot()]);
    let (_workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    assert!(!shown(cx, "new-suggestions"));
    let pick = |cx: &mut VisualTestContext, provider: &str, model: &str, effort: &str| {
        click(cx, "new-model-menu");
        click(cx, &format!("model-rail-{provider}"));
        click(cx, &format!("model-row-{provider}/{model}"));
        click(cx, &format!("model-effort-{effort}"));
    };
    pick(cx, "openai", "gpt-6", "xhigh");
    assert!(shown(cx, "new-model-value-GPT-6 · Extra"));
    click(cx, "new-runs-on-menu");
    click(cx, "menu-item-devbox");
    assert!(!shown(cx, "new-model-value-GPT-6 · Extra"), "nothing picked here carries over");
    click(cx, "new-suggestion-garden-log");
    click(cx, "new-job-field");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("Check the seedlings.");
    pick(cx, "anthropic", "claude-sonnet-5-5", "low");
    click(cx, "new-create");
    let sent = devbox.seen_at("POST", "kuvo/bots").pop().and_then(|seen| seen.body).expect("made on devbox");
    assert_eq!(sent["model"], json!({ "providerID": "anthropic", "id": "claude-sonnet-5-5", "variant": "low" }));
    let bots = BoxClient::new(devbox.clone()).bots_said().unwrap();
    let watcher = bots.bots.iter().find(|bot| bot.name == "Garden Log").expect("made on devbox");
    assert_eq!(sent["template"], "garden-log");
    let messages = devbox.messages_of(&watcher.session);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["text"], "Check the seedlings.");
    assert_eq!(watcher.model.as_ref().and_then(|model| model.variant.as_deref()), Some("low"));
    assert!(stand_in.seen_at("POST", "kuvo/bots").is_empty(), "not on this computer");
}

#[gpui::test]
fn switching_computers_keeps_new_bot_in_place_while_models_arrive(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    devbox.set_offered_answer(json!({
        "models": [{"providerID":"anthropic", "id":"claude-opus-5-5", "name":"Dev Opus", "side":"engine", "efforts":["high"], "aliases":[]}],
        "known":{"engine":true,"agents":true}, "scoped":true
    }));
    let (workspace, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    let page = workspace.read_with(cx, |workspace, cx| workspace.area_view(kuvo::area::Area::Bots).unwrap().read(cx).page().unwrap().clone());
    click(cx, "new-name-field");
    cx.simulate_input("Watcher");
    click(cx, "new-job-field");
    cx.simulate_input("Check builds");
    cx.run_until_parked();
    let layout = |cx: &mut VisualTestContext| {
        ["new-face", "new-name-field", "new-job-field", "new-model-menu", "new-personality-menu", "new-runs-on-menu", "new-create"].map(|key| bounds(cx, key).unwrap_or_else(|| panic!("missing {key}")))
    };
    let before = layout(cx);
    let switch = |cx: &mut VisualTestContext, computer: &str| {
        let held = page.update(cx, |page, _| page.hold_offers());
        click(cx, "new-runs-on-menu");
        click(cx, &format!("menu-item-{computer}"));
        assert!(!shown(cx, "page-loading"), "the form disappeared during the switch");
        assert_eq!(layout(cx), before);
        cx.update(|window, cx| assert!(page.read(cx).new_fields().1.focus_handle(cx).is_focused(window), "job lost focus on {computer}"));
        assert!(shown(cx, &format!("new-runs-on-value-{computer}")));
        assert!(shown(cx, "new-model-value-Reading…"));
        assert!(shown(cx, "new-catalog-loading") && !shown(cx, "new-suggestions"));
        held
    };
    let [early, old] = switch(cx, "devbox");
    drop(early);
    cx.run_until_parked();
    assert!(shown(cx, "new-model-value-Reading…"));
    assert_eq!(layout(cx), before);
    let local = switch(cx, "This Mac");
    let [starting, catalog] = switch(cx, "devbox");
    drop(old);
    cx.run_until_parked();
    assert!(shown(cx, "new-model-value-Reading…"));
    drop(catalog);
    cx.run_until_parked();
    assert!(shown(cx, "new-model-value-Reading…"));
    cx.simulate_input(" daily");
    drop(starting);
    cx.run_until_parked();
    assert!(shown(cx, "new-model-value-Dev Opus"));
    drop(local);
    cx.run_until_parked();
    assert!(shown(cx, "new-model-value-Dev Opus"));
    assert_eq!(layout(cx), before);
    cx.simulate_input(".");
    page.read_with(cx, |page, cx| {
        let (name, job) = page.new_fields();
        assert_eq!(name.read(cx).text(), "Watcher");
        assert_eq!(job.read(cx).text(), "Check builds daily.");
    });
}
