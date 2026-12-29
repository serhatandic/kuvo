//! Runs on (docs/architecture/message-delivery.md, "Removing the computer picker"): a new session's
//! composer says which of your computers it runs on, as the nearest box lists them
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
    assert!(shown(cx, &format!("menu-item-{}", kuvo::launch::HERE)) && shown(cx, "menu-item-devbox"));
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
fn a_computer_asleep_on_standby_is_picked_without_waking_it_and_wakes_for_what_starts_there(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    stand_in.set_startable("key_devbox", json!([]));
    // A rented computer asleep on standby: listed, not away, and nothing on it answers.
    stand_in.peer_asleep("key_devbox");
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "runs-on-chip");
    click(cx, "menu-item-devbox");
    assert_eq!(runs_on(&workspace, cx).as_deref(), Some("key_devbox"), "it's picked though it sleeps");
    assert!(!stand_in.seen_at("GET", "kuvo/projects/startable").is_empty(), "this computer's box says its projects");
    assert_eq!(stand_in.wakes_asked("key_devbox"), 0, "picking it is looking");
    assert!(shown(cx, "model-chip"));

    let here_before = stand_in.seen_at("POST", "kuvo/sessions").len();
    write(&workspace, cx, "Look at the deploy logs");
    assert_eq!(stand_in.wakes_asked("key_devbox"), 1);
    assert_eq!(devbox.seen_at("POST", "kuvo/sessions").len(), 1, "started on devbox's box");
    assert_eq!(stand_in.seen_at("POST", "kuvo/sessions").len(), here_before, "nothing started on this computer");
}

/// Its models were never read here: opening the list asks it for them, on one wake.
#[gpui::test]
fn opening_the_models_of_a_sleeping_computer_wakes_it_for_them(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    stand_in.set_startable("key_devbox", json!([]));
    stand_in.peer_asleep("key_devbox");
    stand_in.hold_wakes();
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "runs-on-chip");
    click(cx, "menu-item-devbox");
    assert_eq!(stand_in.wakes_asked("key_devbox"), 0);
    let says = |cx: &mut VisualTestContext| workspace.read_with(cx, |workspace, cx| {
        let composer = workspace.landing().read(cx);
        (composer.open_picker_notice(cx), composer.open_picker_models(cx).len())
    });
    click(cx, "model-chip");
    assert_eq!(says(cx), (Some("Waking devbox…".to_owned()), 0));
    stand_in.fail_wake("key_devbox", "Couldn’t wake devbox.");
    cx.run_until_parked();
    assert_eq!(says(cx), (Some("Couldn’t wake devbox.".to_owned()), 0));
    assert_eq!(stand_in.wakes_asked("key_devbox"), 1);

    click(cx, "model-picker-again");
    assert_eq!(stand_in.wakes_asked("key_devbox"), 2);
    assert_eq!(says(cx), (Some("Waking devbox…".to_owned()), 0));
    assert!(!shown(cx, "model-picker-again"));
    stand_in.finish_wake("key_devbox");
    cx.run_until_parked();
    let (notice, models) = says(cx);
    assert!(notice.is_none() && models > 0, "{notice:?} {models}");
}

#[gpui::test]
fn with_one_computer_there_is_no_runs_on(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_, cx) = open(cx, stand_in);
    assert!(shown(cx, "model-chip"));
    assert!(!shown(cx, "runs-on-chip"));
}

// Two computers each with a project called "Kuvo", in a folder of its own on each: this
// computer's, and devbox's (listed as `key_devbox:<folder>`).
const HERE_KUVO: &str = "/Users/sam/Desktop/main/kuvo-ai";
const DEVBOX_KUVO: &str = "/Users/sam/Projects/kuvo-ai";

fn two_kuvo_codes() -> (StandIn, StandIn) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    BoxClient::new(stand_in.clone()).make_project(HERE_KUVO, Some("Kuvo"), &[]).unwrap();
    BoxClient::new(devbox.clone()).make_project(DEVBOX_KUVO, Some("Kuvo"), &[]).unwrap();
    (stand_in, devbox)
}

/// The conversation can arrive before its model does. Hold the model read back for
/// half a second and watch every frame from Send through its arrival, here and away.
#[gpui::test]
fn a_new_session_never_borrows_a_bots_face(cx: &mut TestAppContext) {
    for (provider, service) in [
        ("claude-code", "claude"),
        ("codex-cli@work", "codex"),
        ("cursor", "cursor"),
        ("antigravity", "antigravity"),
        ("opencode-go", "opencode"),
        ("opencode-agent", "opencode"),
    ] {
        let mark: &'static str = Box::leak(format!("working-mark-{service}").into_boxed_str());
        for remote in [false, true] {
            for project in [false, true] {
                let (here, peer) = two_kuvo_codes();
                let owner = if remote { &peer } else { &here };
                let model = json!({"providerID":provider, "id":"chosen"});
                owner.set_offered_answer(json!({
                    "models":[{"providerID":provider, "id":"chosen", "name":"Chosen", "side":if provider == "opencode-go" { "engine" } else { "agents" }, "efforts":[], "aliases":[]}],
                    "known":{"engine":true, "agents":true}, "starting":model
                }));
                let (workspace, cx) = open(cx, here.clone());
                // The sidebar's avatars have animations of their own.
                workspace.update_in(cx, |workspace, window, cx| workspace.toggle_sidebar(window, cx));
                cx.run_until_parked();
                if remote {
                    click(cx, "runs-on-chip");
                    click(cx, "menu-item-devbox");
                }
                let place = if project { StartIn::Project(if remote { devbox_kuvo() } else { HERE_KUVO.into() }) } else { StartIn::Chat };
                workspace.update(cx, |workspace, cx| workspace.pick_place(place, cx));
                cx.run_until_parked();
                write(&workspace, cx, "Check the build");
                let started = owner.seen_at("POST", "kuvo/sessions");
                let body = started.last().unwrap().body.as_ref().unwrap();
                assert_eq!(body["model"], model);
                assert_eq!(body["project"].is_string(), project);
                let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
                let (session, composer) = view.read_with(cx, |view, _| (view.session().to_owned(), view.composer().clone()));
                let nearest = BoxClient::new(here.clone());
                for frame in 0..=60 {
                    if frame == 1 {
                        owner.set_running(&session, true);
                        view.update(cx, |view, cx| view.read_again_now(&nearest, cx));
                    }
                    if frame == 30 {
                        composer.update(cx, |composer, cx| composer.read_at_once(cx));
                        assert_eq!(composer.read_with(cx, |c, _| c.model().unwrap().provider_id), provider);
                    }
                    if frame > 0 {
                        cx.executor().advance_clock(std::time::Duration::from_micros(16_667));
                        cx.update(|window, cx| window.simulate_next_frame(cx));
                        cx.run_until_parked();
                    }
                    assert!(cx.debug_bounds("working-face").is_none(), "{provider} {project} {remote} frame {frame}: a bot face");
                    if frame > 0 || cx.debug_bounds("working-row").is_some() {
                        assert!(cx.debug_bounds(mark).is_some(), "{provider} {project} {remote} frame {frame}: missing mark");
                    }
                }
                cx.update(|window, _| window.remove_window());
            }
        }
    }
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
    assert_eq!(place(&workspace, cx), StartIn::Project(devbox_kuvo()), "in devbox's Kuvo");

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
    // This computer's Kuvo, from the project chip.
    click(cx, "project-chip");
    click(cx, &format!("start-in-{HERE_KUVO}"));
    assert_eq!(place(&workspace, cx), StartIn::Project(HERE_KUVO.to_owned()));
    // Then devbox under Runs on: its own Kuvo, never this computer's folder.
    click(cx, "runs-on-chip");
    click(cx, "menu-item-devbox");
    assert_eq!(place(&workspace, cx), StartIn::Project(devbox_kuvo()), "devbox's Kuvo");
    // And so it stays as New Session opens again.
    workspace.update_in(cx, |workspace, window, cx| workspace.new_session(None, window, cx));
    cx.run_until_parked();
    assert_eq!(runs_on(&workspace, cx).as_deref(), Some("key_devbox"));
    assert_eq!(place(&workspace, cx), StartIn::Project(devbox_kuvo()), "still devbox's Kuvo");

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

