//! The first run as someone meets it, against the stand-in box (nothing real is reached, no key is
//! real): a new computer with nothing on it; one with several agents, some signed in, one ended,
//! one not installed; one where a model runs already; a machine picked; a box that turns out
//! older mid-way. Clicks and keys go through the window; a sign-in is followed on the test's own
//! clock.

use gpui::{Bounds, Entity, Focusable as _, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::first_run::{ComputerRow, FirstRun, Step};
use kuvo::workspace::BoxState;
use kuvo::settings::sign_in::POLL;
use kuvo::stand_in::first_run::Scenario;
use kuvo::stand_in::settings::Ending;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::setup::AgentState;
use kuvo_box::models::StartIn;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1400.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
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

fn run(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<FirstRun> {
    workspace.read_with(cx, |workspace, _| workspace.first_run().cloned()).expect("the first run")
}

fn step(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Step {
    run(workspace, cx).read_with(cx, |run, _| run.step())
}

/// The sign-in's clock moves on: the box is asked how it goes.
fn tick(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(POLL);
    cx.run_until_parked();
}

/// The welcome's agent rows as the box worded them: each agent's id, state and words, in order.
fn states(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<(String, AgentState, String)> {
    let welcome = run(workspace, cx).read_with(cx, |run, _| run.welcome_agents().cloned()).expect("the box's rows");
    welcome.agents.into_iter().map(|row| (row.id, row.state, row.words)).collect()
}

/// The names of the accounts a step lists, in order.
fn names(accounts: Vec<&kuvo_box::accounts::AccountEntry>) -> Vec<String> {
    accounts.into_iter().map(|entry| entry.integration.name.clone()).collect()
}

#[gpui::test]
fn a_box_youve_had_the_first_run_with_opens_the_app(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    assert!(workspace.read_with(cx, |workspace, _| workspace.first_run().is_none()));
    assert!(shown(cx, "rail-settings") && !shown(cx, "first-run"));
    assert!(stand_in.seen_at("POST", "kuvo/setup/welcomed").is_empty());
}

#[gpui::test]
fn on_a_new_computer_you_install_an_agent_sign_in_choose_a_folder_and_land_on_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    let (workspace, cx) = open(cx, stand_in.clone());
    // The first run has the window to itself: no rail, no sidebar, none of the app's keys.
    assert!(shown(cx, "first-run-card") && !shown(cx, "rail-settings") && !shown(cx, "area-sidebar"));
    cx.simulate_keystrokes("ctrl-5");
    cx.simulate_keystrokes("cmd-n");
    cx.run_until_parked();
    assert_eq!(step(&workspace, cx), Step::Welcome);
    assert!(!shown(cx, "rail-settings"));

    // Only the free models run: the agents and plans come next, not skipped; the welcome's way on
    // is a quiet Skip for now.
    assert!(shown(cx, "first-run-next-quiet"));
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Agents);
    for agent in ["claude-code", "codex-cli", "antigravity", "cursor", "grok-cli"] {
        assert!(shown(cx, &format!("first-run-agent-{agent}-act")), "{agent} offers Install");
    }
    assert!(shown(cx, "first-run-free"), "the free models are there, with no account");

    // Install, then its sign-in opens in place, under its row.
    click(cx, "first-run-agent-claude-code-act");
    assert_eq!(stand_in.seen_at("POST", "kuvo/agents/api/integration/claude-code/install").len(), 1);
    assert!(shown(cx, "sign-in"), "its sign-in, in place");
    assert_eq!(step(&workspace, cx), Step::Agents);
    assert_eq!(stand_in.seen_at("POST", "kuvo/sign-in/start").len(), 1);
    stand_in.end_sign_ins(Ending::Complete, None);
    tick(cx);
    assert!(!shown(cx, "sign-in"));
    assert!(shown(cx, "first-run-agent-claude-code-signed-in"));

    // Where to work: nothing's suggested here, so nothing's picked and Continue waits.
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Where);
    assert!(shown(cx, "first-run-no-folders"));
    assert!(!shown(cx, "first-run-computer-this"), "one computer: nothing to pick between");
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Where);
    assert!(!stand_in.welcomed());

    // A folder chosen by looking through the computer's own, as its box lists them.
    click(cx, "first-run-choose");
    assert_eq!(step(&workspace, cx), Step::Browse);
    click(cx, "first-run-browse-Desktop");
    assert!(shown(cx, "first-run-browse-unreadable"), "a folder the computer won't show says why");
    let before = stand_in.seen_at("GET", "kuvo/folders");
    click(cx, "first-run-browse-unreadable-retry");
    let after = stand_in.seen_at("GET", "kuvo/folders");
    assert_eq!(after.len(), before.len() + 1);
    assert_eq!(after.last().unwrap().path, before.last().unwrap().path);
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Browse, "one that can't be read can't be chosen");
    click(cx, "first-run-up");
    click(cx, "first-run-browse-Projects");
    // (A chooser's folders: no files asked for, and none of the hidden ones.)
    let asked = stand_in.seen_at("GET", "kuvo/folders");
    assert!(asked.len() >= 3 && asked.iter().all(|seen| !seen.path.contains("hidden") && !seen.path.contains("files")), "{asked:?}");
    click(cx, "first-run-browse-website");
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Where);
    assert!(shown(cx, "first-run-folder-chosen"));
    assert_eq!(run(&workspace, cx).read_with(cx, |run, _| run.place().cloned()), Some(StartIn::Project("/Users/sam/Projects/website".into())));

    // Done: the box is told, and the window is the app, on its landing view, set to start there.
    click(cx, "first-run-next");
    assert!(workspace.read_with(cx, |workspace, _| workspace.first_run().is_none()));
    assert!(stand_in.welcomed());
    assert_eq!(stand_in.seen_at("POST", "kuvo/setup/welcomed").into_iter().filter_map(|seen| seen.body).collect::<Vec<_>>(), [json!({ "welcomed": true })]);
    assert!(shown(cx, "rail-settings"));
    assert!(workspace.read_with(cx, |workspace, _| workspace.is_landing() && workspace.area() == Area::Sessions));
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.landing_place()), StartIn::Project("/Users/sam/Projects/website".into()));
    // The keyboard is in the composer: what's typed and sent starts the first session there.
    cx.simulate_input("Fix the sign-up form");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let started: Vec<_> = stand_in.seen_at("POST", "kuvo/sessions").into_iter().filter_map(|seen| seen.body).collect();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0]["project"], json!("/Users/sam/Projects/website"));
}

/// New Folder… in the first run's chooser: the name typed in place, made by the computer in the
/// folder shown. Refused, it says why right there; made, it's open and Return uses it.
#[gpui::test]
fn choosing_where_to_work_you_can_make_a_new_folder_and_start_in_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "first-run-next");
    click(cx, "first-run-next");
    click(cx, "first-run-choose");
    // (None in a folder the computer won't show.)
    click(cx, "first-run-browse-Desktop");
    assert!(shown(cx, "first-run-browse-unreadable") && !shown(cx, "first-run-folder-new"));
    click(cx, "first-run-up");
    click(cx, "first-run-browse-Projects");

    // Given up (Escape, or its Cancel), the folders stay; opening another folder gives it up too.
    click(cx, "first-run-folder-new");
    assert!(shown(cx, "first-run-new-folder-name"));
    cx.simulate_input("never");
    cx.simulate_keystrokes("escape");
    assert!(!shown(cx, "first-run-new-folder") && shown(cx, "first-run-browse-api"));
    click(cx, "first-run-folder-new");
    click(cx, "first-run-new-folder-cancel");
    assert!(!shown(cx, "first-run-new-folder") && shown(cx, "first-run-browse-api"));
    click(cx, "first-run-folder-new");
    click(cx, "first-run-browse-api");
    assert!(!shown(cx, "first-run-new-folder"));
    click(cx, "first-run-up");
    assert!(stand_in.seen_at("POST", "kuvo/folders").is_empty(), "nothing made");

    click(cx, "first-run-folder-new");
    cx.simulate_input("a/b");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(shown(cx, "first-run-new-folder-problem"), "why, in place");
    assert_eq!(step(&workspace, cx), Step::Browse, "Return in the name isn't the way on");
    cx.simulate_keystrokes("cmd-a backspace");
    assert!(!shown(cx, "first-run-new-folder-problem"), "gone as the name changes");
    cx.simulate_input("api");
    click(cx, "first-run-new-folder-make");
    assert!(shown(cx, "first-run-new-folder-problem"), "one already there");
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("garden");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let asked: Vec<_> = stand_in.seen_at("POST", "kuvo/folders").into_iter().filter_map(|seen| seen.body).collect();
    assert_eq!(asked.len(), 3);
    assert_eq!(asked[2], json!({ "in": "/Users/sam/Projects", "name": "garden" }));
    assert!(!shown(cx, "first-run-new-folder") && shown(cx, "first-run-browse-empty"), "the new folder, empty, is open");

    // The keyboard is back on the card: Return uses the folder.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(step(&workspace, cx), Step::Where);
    assert!(shown(cx, "first-run-folder-chosen"));
    assert_eq!(run(&workspace, cx).read_with(cx, |run, _| run.place().cloned()), Some(StartIn::Project("/Users/sam/Projects/garden".into())));
}

#[gpui::test]
fn with_several_agents_each_has_one_row_saying_what_the_box_says(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Crowded);
    let (workspace, cx) = open(cx, stand_in.clone());
    // A sign-in that ended needs you: the agents and plans aren't skipped.
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Agents);
    let first_run = run(&workspace, cx);
    let plans = first_run.read_with(cx, |run, _| names(run.plans()));
    // One row per agent (the account added beside Claude Code's own isn't a second row), then the
    // engine's plans; no account a key is entered for among them.
    assert_eq!(&plans[..5], ["Claude Code", "Codex", "Antigravity", "Cursor", "Grok"]);
    assert!(plans.iter().any(|name| name == "GitHub Copilot"));
    assert!(!plans.iter().any(|name| name.contains("Work") || name == "OpenAI" || name == "DeepSeek" || name == "OpenRouter"), "{plans:?}");
    // Signed in: a check, and nothing to press. Ended, signed out, not installed: the box's words.
    assert!(shown(cx, "first-run-agent-claude-code-signed-in") && !shown(cx, "first-run-agent-claude-code-act"));
    assert!(shown(cx, "first-run-agent-codex-cli-signed-in"));
    for agent in ["antigravity", "cursor", "grok-cli"] {
        assert!(shown(cx, &format!("first-run-agent-{agent}-act")));
    }
    let offers = first_run.read_with(cx, |run, _| {
        run.plans().into_iter().filter(|entry| entry.state != kuvo_box::accounts::State::SignedIn).map(|entry| (entry.integration.id.clone(), entry.actions[0].label.clone())).collect::<Vec<_>>()
    });
    assert!(offers.contains(&("antigravity".into(), "Sign In Again".into())) && offers.contains(&("grok-cli".into(), "Install".into())), "{offers:?}");

    // The keys are apart, and a key is added, never signed in to.
    click(cx, "first-run-keys");
    assert_eq!(step(&workspace, cx), Step::Keys);
    let keys = first_run.read_with(cx, |run, _| run.keys().into_iter().map(|entry| (entry.integration.name.clone(), entry.actions.first().map(|action| action.label.clone()))).collect::<Vec<_>>());
    assert!(keys.contains(&("OpenAI".into(), Some("Add Key".into()))), "{keys:?}");
    assert!(keys.iter().all(|(_, label)| label.as_deref().is_none_or(|label| !label.contains("Sign In"))), "{keys:?}");
    click(cx, "first-run-account-openai-act");
    assert!(shown(cx, "sign-in-key"));
    // A key the provider turns down stays, saying why; a good one connects.
    cx.simulate_input("wrong");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(shown(cx, "sign-in-key") && !shown(cx, "first-run-account-openai-signed-in"));
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("sk-made-up");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(shown(cx, "first-run-account-openai-signed-in") && !shown(cx, "sign-in-key"));
    let actions = stand_in.seen_at("POST", "kuvo/sign-in/action");
    assert_eq!(actions.len(), 2);
    assert!(actions.iter().all(|seen| seen.path == "kuvo/sign-in/action?integration=openai" && seen.body.as_ref().is_some_and(|body| body["action"] == "addKey")));
    // Nothing left the flow: Settings never opened.
    assert!(workspace.read_with(cx, |workspace, _| workspace.first_run().is_some() && workspace.area() == Area::Sessions));
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Agents, "Done comes back to the plans");
}

#[gpui::test]
fn a_sign_in_that_fails_says_why_in_place_and_cancel_gives_one_up(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Crowded);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "first-run-next");
    // Its page turns the sign-in down: the box's words, under its row, with a way to try again.
    click(cx, "first-run-account-poe-act");
    tick(cx);
    assert!(shown(cx, "sign-in-failure") && shown(cx, "sign-in-again"));
    click(cx, "first-run-account-poe-cancel");
    assert!(!shown(cx, "sign-in"));
    // One under way is given up on its engine as another opens, and by Cancel.
    click(cx, "first-run-agent-antigravity-act");
    assert!(shown(cx, "sign-in-waiting"));
    click(cx, "first-run-agent-antigravity-cancel");
    assert!(!shown(cx, "sign-in"));
    let cancelled = || stand_in.seen_at("POST", "kuvo/sign-in/action").into_iter().filter(|seen| seen.path == "kuvo/sign-in/action?integration=antigravity&agents=1" && seen.body.as_ref().is_some_and(|body| body["action"] == "cancel")).count();
    assert_eq!(cancelled(), 1);
    assert!(shown(cx, "first-run-agent-antigravity-act"), "still to sign in again");
    assert_eq!(step(&workspace, cx), Step::Agents);
    // Going on with one open gives it up too.
    click(cx, "first-run-agent-antigravity-act");
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Where);
    assert_eq!(cancelled(), 2);
}

#[gpui::test]
fn ready_models_still_visit_every_step_forward_and_back(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Running);
    let (workspace, cx) = open(cx, stand_in.clone());
    assert!(shown(cx, "agent-row-claude-code-words") && shown(cx, "first-run-next-primary"), "the welcome says what's ready");
    // Return is the way on.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(step(&workspace, cx), Step::Agents);
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Where);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(step(&workspace, cx), Step::Agents);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(step(&workspace, cx), Step::Welcome);
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Agents);
    assert!(shown(cx, "first-run-agent-claude-code-signed-in"));
    click(cx, "first-run-next");
    // The folder worked in latest is picked to begin with; another is a click.
    assert_eq!(run(&workspace, cx).read_with(cx, |run, _| run.place().cloned()), Some(StartIn::Project("/Users/sam/Projects/website".into())));
    click(cx, "first-run-folder-1");
    assert_eq!(run(&workspace, cx).read_with(cx, |run, _| run.place().cloned()), Some(StartIn::Project("/Users/sam/Projects/api".into())));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(stand_in.welcomed());
    assert!(shown(cx, "rail-settings"));
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.landing_place()), StartIn::Project("/Users/sam/Projects/api".into()));
    let landing = workspace.read_with(cx, |workspace, _| workspace.landing().clone());
    assert!(cx.update(|window, cx| landing.focus_handle(cx).contains_focused(window, cx)), "the keyboard is in the composer");
}

#[gpui::test]
fn no_project_starts_the_first_session_as_a_chat(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Running);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "first-run-next");
    click(cx, "first-run-next");
    click(cx, "first-run-no-project");
    click(cx, "first-run-next");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.landing_place()), StartIn::Chat);
    cx.simulate_input("What can you do?");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let started: Vec<_> = stand_in.seen_at("POST", "kuvo/sessions").into_iter().filter_map(|seen| seen.body).collect();
    assert_eq!(started[0]["chat"], json!(true));
}

#[gpui::test]
fn picking_another_computer_leaves_first_run(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Running);
    let (workspace, cx) = open(cx, stand_in);
    click(cx, "first-run-next");
    click(cx, "first-run-next");
    click(cx, "first-run-computer-key_devbox");
    assert!(workspace.read_with(cx, |workspace, _| workspace.first_run().is_none()));
    assert!(shown(cx, "rail-settings") && !shown(cx, "first-run"));
}

#[gpui::test]
fn a_box_that_turns_out_older_holds_the_first_run_until_it_has_updated(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Crowded);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Agents);
    // Its server started again on an older Kuvo: the first run says so, with nothing to go on to.
    stand_in.set_older(true);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "first-run-held"));
    assert!(!shown(cx, "first-run-next") && !shown(cx, "first-run-agent-cursor-act") && !shown(cx, "rail-settings"));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(step(&workspace, cx), Step::Agents);
    assert!(!stand_in.welcomed());
    // Updated: it carries on where it was.
    stand_in.set_older(false);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(!shown(cx, "first-run-held") && shown(cx, "first-run-agent-cursor-act"));
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Where);
}

#[gpui::test]
fn what_the_box_cant_say_is_said_with_a_way_to_ask_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Running);
    stand_in.set_first_run(|first_run| first_run.folders_fail = true);
    stand_in.agents_running(false);
    let (workspace, cx) = open(cx, stand_in.clone());
    // The coding agents' bridge isn't running: not skipped past, and said in the box's words,
    // with the engine's plans still there.
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Agents);
    assert!(shown(cx, "first-run-down") && shown(cx, "first-run-account-github-copilot-signed-in"));
    click(cx, "first-run-next");
    // The folders couldn't be read: No project can still be picked, and Try Again reads them.
    assert!(shown(cx, "first-run-folders-failed") && shown(cx, "first-run-no-project"));
    stand_in.set_first_run(|first_run| first_run.folders_fail = false);
    click(cx, "first-run-folders-failed-retry");
    assert!(shown(cx, "first-run-folder-0") && !shown(cx, "first-run-folders-failed"));
}

/// A first run whose box is still reading its providers says so in its words, asks again a second
/// on, then more slowly up to every four seconds, and lists them once they're read.
#[gpui::test]
fn the_accounts_step_asks_again_while_the_providers_are_read(cx: &mut TestAppContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Running);
    stand_in.providers_reading(true);
    let client = BoxClient::new(stand_in.clone());
    // Live: read on threads of their own, as the app reads, with its timers.
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.executor().allow_parking();
    cx.simulate_resize(size(px(1280.), px(1400.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    // The welcome waits a few seconds for the box to say whether there's anything to ask.
    for _ in 0..15 {
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
    }
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Agents);
    let reads = |stand_in: &StandIn| stand_in.seen_at("GET", "kuvo/accounts/catalog").len();
    assert!(shown(cx, "first-run-down"), "the box's words");
    assert!(!shown(cx, "first-run-account-github-copilot-signed-in"));
    assert!(reads(&stand_in) >= 5, "asked again soon all along: {}", reads(&stand_in));
    // By now every four seconds, no slower.
    let first = reads(&stand_in);
    for n in 1..3 {
        cx.executor().advance_clock(std::time::Duration::from_secs(4));
        cx.run_until_parked();
        assert_eq!(reads(&stand_in), first + n, "every four seconds");
    }
    stand_in.providers_reading(false);
    cx.executor().advance_clock(std::time::Duration::from_secs(4));
    cx.run_until_parked();
    assert_eq!(reads(&stand_in), first + 3);
    assert!(shown(cx, "first-run-account-github-copilot-signed-in") && !shown(cx, "first-run-down"));
    cx.executor().advance_clock(std::time::Duration::from_secs(10));
    cx.run_until_parked();
    assert_eq!(reads(&stand_in), first + 3, "no more asking once listed");
}

/// The window as the app starts it: the box not reached yet, nothing asked.
fn starting(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1400.)));
    workspace.update_in(cx, |workspace, _, cx| workspace.await_box(cx));
    cx.run_until_parked();
    (workspace, cx)
}

#[gpui::test]
fn until_the_box_has_said_the_window_waits_rather_than_show_the_app_and_take_it_away(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    let (workspace, cx) = starting(cx, stand_in.clone());
    // Being reached: neither the app nor the welcome yet.
    assert!(shown(cx, "window-waiting") && !shown(cx, "rail-settings") && !shown(cx, "first-run"));
    // It can't be reached: said, still without the app a first run would then take away.
    workspace.update_in(cx, |workspace, _, cx| workspace.connected(Err(kuvo_box::Error::NotRunning("Kuvo isn’t answering on this Mac.".into())), cx));
    cx.run_until_parked();
    assert!(shown(cx, "window-waiting-why") && !shown(cx, "rail-settings") && !shown(cx, "first-run"));
    // Reached: it says the first run hasn't been had, and the welcome is what shows.
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "first-run-card") && !shown(cx, "window-waiting") && !shown(cx, "rail-settings"));
}

#[gpui::test]
fn a_box_youve_had_it_with_opens_the_app_once_reached(cx: &mut TestAppContext) {
    let (workspace, cx) = starting(cx, StandIn::at(Replies::Never, NOW));
    assert!(shown(cx, "window-waiting"));
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "rail-settings") && !shown(cx, "window-waiting") && !shown(cx, "first-run"));
}

#[gpui::test]
fn a_box_held_for_its_update_at_the_start_says_so_in_the_app(cx: &mut TestAppContext) {
    // It can't say whether the first run's been had: the window's own notice, not a welcome.
    let (workspace, cx) = starting(cx, StandIn::held_older(Replies::Never));
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "update-chip") && !shown(cx, "window-waiting") && !shown(cx, "first-run"));
}

#[gpui::test]
fn a_box_that_couldnt_say_keeps_the_window_waiting_saying_why_until_it_can(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Running);
    stand_in.set_first_run(|first_run| first_run.setup_fails = true);
    let (workspace, cx) = starting(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    // Reached, but it couldn't say: not the app (which a first run would then take away, with
    // whatever was being typed), but why, in its words.
    assert!(shown(cx, "window-waiting-why") && !shown(cx, "rail-settings") && !shown(cx, "first-run"));
    // Asked again, it says the first run hasn't been had, and that's what shows.
    stand_in.set_first_run(|first_run| first_run.setup_fails = false);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "first-run-card") && !shown(cx, "window-waiting"));
}

#[gpui::test]
fn signed_in_with_a_key_alone_the_welcome_still_opens_agents(cx: &mut TestAppContext) {
    // No plan signed in, but a key whose model runs: nothing to draw an empty row for.
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Running);
    for agent in ["claude-code", "codex-cli", "antigravity"] {
        stand_in.set_account_said(agent, json!({ "state": "signedOut", "line": "Not signed in", "actions": [{ "id": "signIn", "label": "Sign In" }] }));
    }
    for account in ["github-copilot", "gitlab"] {
        stand_in.set_account_said(account, json!({ "state": "signedOut", "line": "Sign in", "actions": [{ "id": "signIn", "label": "Sign In" }] }));
    }
    let (workspace, cx) = open(cx, stand_in);
    // OpenCode is ready by OpenRouter's key, and Claude Code by the account added beside its own;
    // the others say they're signed out.
    let rows = states(&workspace, cx);
    assert!(rows.contains(&("opencode-agent".into(), AgentState::Ready, "Ready".into())), "{rows:?}");
    assert!(rows.contains(&("claude-code".into(), AgentState::Ready, "Ready".into())), "{rows:?}");
    assert!(rows.contains(&("codex-cli".into(), AgentState::SignedOut, "Signed out".into())), "{rows:?}");
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Agents);
}

#[gpui::test]
fn whether_the_accounts_step_is_passed_over_is_the_boxs_to_say(cx: &mut TestAppContext) {
    // Everything's signed in, but the box says there's something to ask: the step is shown.
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Running);
    stand_in.set_first_run(|first_run| first_run.ready_says = Some(false));
    let (workspace, cx) = open(cx, stand_in.clone());
    assert_eq!(stand_in.seen_at("GET", "kuvo/setup/ready").len(), 1);
    // (The rows say how each agent stands all the same.)
    assert!(shown(cx, "agent-row-claude-code-words"));
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Agents);
}

#[gpui::test]
fn a_box_that_cant_say_whether_theres_anything_to_ask_shows_the_accounts_step(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Running);
    stand_in.set_first_run(|first_run| first_run.ready_fails = true);
    let (workspace, cx) = open(cx, stand_in);
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Agents);
}

#[gpui::test]
fn signing_in_asks_the_box_again_whether_theres_anything_left_to_ask(cx: &mut TestAppContext) {
    // A sign-in that ended is fixed in the first run: the box is asked again, and says ready.
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Crowded);
    let (workspace, cx) = open(cx, stand_in.clone());
    assert!(!run(&workspace, cx).read_with(cx, |run, _| run.ready()));
    click(cx, "first-run-next");
    for (act, done) in [("first-run-agent-antigravity-act", "first-run-agent-antigravity-signed-in"), ("first-run-account-gitlab-act", "first-run-account-gitlab-signed-in")] {
        click(cx, act);
        stand_in.end_sign_ins(Ending::Complete, None);
        tick(cx);
        assert!(shown(cx, done));
    }
    assert!(stand_in.seen_at("GET", "kuvo/setup/ready").len() >= 3);
    assert!(run(&workspace, cx).read_with(cx, |run, _| run.ready()));
}

#[gpui::test]
fn the_box_saying_ready_still_opens_agents(cx: &mut TestAppContext) {
    // Nothing shows as signed in here, yet the box says ready: it's the box's to say.
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    stand_in.set_first_run(|first_run| first_run.ready_says = Some(true));
    let (workspace, cx) = open(cx, stand_in);
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Agents);
}

// MARK: The welcome's agents (#5629)

#[gpui::test]
fn the_welcome_lists_each_agent_on_a_row_of_its_own(cx: &mut TestAppContext) {
    // Two ready, one signed out, three not installed.
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Mixed);
    let (workspace, cx) = open(cx, stand_in.clone());
    assert_eq!(
        states(&workspace, cx),
        [
            ("claude-code".into(), AgentState::Ready, "Ready".into()),
            ("codex-cli".into(), AgentState::Ready, "Ready".into()),
            ("cursor".into(), AgentState::SignedOut, "Signed out".into()),
            ("antigravity".into(), AgentState::NotInstalled, "Not installed".into()),
            ("grok-cli".into(), AgentState::NotInstalled, "Not installed".into()),
            ("opencode-agent".into(), AgentState::NotInstalled, "Not installed".into()),
        ]
    );
    // Ready rows offer nothing; a signed-out one offers Sign In.
    assert!(shown(cx, "agent-row-claude-code") && shown(cx, "agent-row-codex-cli") && !shown(cx, "agent-row-claude-code-act"));
    assert!(shown(cx, "agent-row-cursor-act"));
    // Each row on a line of its own, one under the other.
    let (claude, codex) = (bounds(cx, "agent-row-claude-code").unwrap(), bounds(cx, "agent-row-codex-cli").unwrap());
    assert!(codex.top() >= claude.bottom(), "{claude:?} {codex:?}");
    // Those to install are behind a quiet disclosure, in the box's words.
    let welcome = run(&workspace, cx).read_with(cx, |run, _| run.welcome_agents().cloned()).unwrap();
    assert_eq!(welcome.install_fold.map(|fold| fold.words).as_deref(), Some("Install more agents (3)"));
    assert!(shown(cx, "agent-rows-install-fold") && !shown(cx, "agent-row-grok-cli"));
    click(cx, "agent-rows-install-fold");
    for agent in ["antigravity", "grok-cli", "opencode-agent"] {
        assert!(shown(cx, &format!("agent-row-{agent}-act")), "{agent} offers Install");
    }
    click(cx, "agent-rows-install-fold");
    assert!(!shown(cx, "agent-row-grok-cli"));
    // Ready ones: Continue, the box's way on, to the next step as before.
    assert_eq!((welcome.title.as_str(), welcome.next.label.as_str(), welcome.next.quiet), ("Welcome to Kuvo", "Continue", false));
    assert!(shown(cx, "first-run-next-primary") && !shown(cx, "agent-rows-more"));
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Agents);
}

/// Every ready agent is its own row, with its name and Ready: nothing folds them behind "N more
/// ready", a row that names no agent (#5653).
#[gpui::test]
fn every_ready_agent_has_its_own_row(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::AllReady);
    let (workspace, cx) = open(cx, stand_in);
    let rows = states(&workspace, cx);
    assert_eq!(rows.len(), 6);
    assert!(rows.iter().all(|(_, state, _)| *state == AgentState::Ready), "{rows:?}");
    for (id, _, _) in &rows {
        assert!(shown(cx, &format!("agent-row-{id}")), "{id} has its own row");
    }
    assert!(!shown(cx, "agent-rows-more") && !shown(cx, "agent-rows-install-fold"));
}

/// Eight ready agents in a small window: the card's list scrolls inside it, every agent still its
/// own row, and Continue stays in view under it (#5653).
#[gpui::test]
fn eight_ready_agents_scroll_inside_the_card_with_continue_in_view(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::EightReady);
    let (workspace, cx) = open(cx, stand_in);
    cx.simulate_resize(size(px(720.), px(480.)));
    cx.run_until_parked();
    let rows = states(&workspace, cx);
    assert_eq!(rows.len(), 8, "{rows:?}");
    assert!(rows.iter().all(|(_, state, _)| *state == AgentState::Ready), "{rows:?}");
    assert!(!shown(cx, "agent-rows-more"));
    let window = cx.update(|window, _| window.bounds());
    let (body, next) = (bounds(cx, "first-run-body").unwrap(), bounds(cx, "first-run-next-primary").unwrap());
    assert!(next.bottom() <= window.size.height && next.top() >= body.bottom(), "Continue {next:?} under the list {body:?}, in the window {window:?}");
    let last = bounds(cx, &format!("agent-row-{}", rows[7].0)).unwrap();
    assert!(last.bottom() > body.bottom(), "the list runs past what shows, and scrolls: {last:?} {body:?}");
}

#[gpui::test]
fn with_no_agent_installed_the_card_asks_for_one_with_every_agent_open(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    let (workspace, cx) = open(cx, stand_in);
    let welcome = run(&workspace, cx).read_with(cx, |run, _| run.welcome_agents().cloned()).unwrap();
    assert_eq!(welcome.title, "Install a coding agent to get started");
    assert_eq!(welcome.line.as_deref(), Some("Pick any agent below—you can add more anytime."));
    assert_eq!((welcome.next.label.as_str(), welcome.next.quiet), ("Skip for now", true));
    assert!(welcome.install_fold.is_none());
    // Every agent listed open, each with Install: never an empty box.
    assert!(!welcome.agents.is_empty() && welcome.agents.iter().all(|row| row.state == AgentState::NotInstalled));
    for row in &welcome.agents {
        assert!(shown(cx, &format!("agent-row-{}-act", row.id)), "{} offers Install", row.id);
    }
    assert!(!shown(cx, "agent-rows-install-fold") && shown(cx, "first-run-next-quiet"));
    // Skip for now goes on all the same.
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Agents);
}

#[gpui::test]
fn welcome_shows_the_install_failure_once_and_allows_retry(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Mixed);
    let reason = "Couldn’t install OpenCode. Check the connection and try again.";
    stand_in.fail_next_agent_install(reason);
    let (workspace, cx) = open(cx, stand_in);
    click(cx, "agent-rows-install-fold");
    click(cx, "agent-row-opencode-agent-act");
    let first_run = run(&workspace, cx);
    first_run.read_with(cx, |run, _| assert_eq!(run.agent_problem("opencode-agent"), Some(reason)));
    assert!(!shown(cx, "agent-row-opencode-agent-busy"));
    click(cx, "agent-row-opencode-agent-act");
    first_run.read_with(cx, |run, _| assert_eq!(run.agent_problem("opencode-agent"), None));
}

#[gpui::test]
fn install_and_sign_in_change_a_row_in_place(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Mixed);
    let (workspace, cx) = open(cx, stand_in.clone());
    // Sign In: the row says it's signing in, its sign-in under it; Cancel gives it up.
    click(cx, "agent-row-cursor-act");
    assert!(shown(cx, "agent-row-cursor-busy") && shown(cx, "sign-in") && !shown(cx, "agent-row-cursor-act"));
    click(cx, "agent-row-cursor-cancel");
    assert!(!shown(cx, "sign-in") && shown(cx, "agent-row-cursor-act"));
    // Install, from behind the fold: the same install as the agents' step, then its sign-in opens
    // in place, and once signed in, the box says it's ready.
    click(cx, "agent-rows-install-fold");
    click(cx, "agent-row-grok-cli-act");
    assert_eq!(stand_in.seen_at("POST", "kuvo/agents/api/integration/grok-cli/install").len(), 1);
    assert_eq!(step(&workspace, cx), Step::Welcome);
    assert!(shown(cx, "agent-row-grok-cli-busy") && shown(cx, "sign-in"));
    assert!(states(&workspace, cx).contains(&("grok-cli".into(), AgentState::SignedOut, "Signed out".into())));
    let welcome = run(&workspace, cx).read_with(cx, |run, _| run.welcome_agents().cloned()).unwrap();
    assert_eq!(welcome.install_fold.map(|fold| fold.words).as_deref(), Some("Install more agents (2)"));
    stand_in.end_sign_ins(Ending::Complete, None);
    tick(cx);
    assert!(!shown(cx, "sign-in") && !shown(cx, "agent-row-grok-cli-busy"));
    assert!(states(&workspace, cx).contains(&("grok-cli".into(), AgentState::Ready, "Ready".into())));
    assert!(shown(cx, "agent-row-grok-cli-words"));
    assert_eq!(step(&workspace, cx), Step::Welcome);
}

#[gpui::test]
fn going_on_with_a_sign_in_open_on_the_welcome_gives_it_up(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Mixed);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "agent-row-cursor-act");
    assert!(run(&workspace, cx).read_with(cx, |run, _| run.sign_in().is_some()));
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Agents);
    assert!(run(&workspace, cx).read_with(cx, |run, _| run.sign_in().is_none()), "not left running out of sight");
}

#[gpui::test]
fn this_computers_row_shows_only_while_its_kuvo_isnt_ready(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Mixed);
    let (workspace, cx) = open(cx, stand_in);
    let first_run = run(&workspace, cx);
    // Ready: no row for it, the card opens on the agents.
    assert_eq!(first_run.read_with(cx, |run, _| run.computer_row()), None);
    assert!(!shown(cx, "first-run-computer-starting") && !shown(cx, "first-run-computer-failed") && shown(cx, "agent-rows"));
    // Starting again: its row, in its box's words (kept from when it last answered).
    first_run.update(cx, |run, cx| run.set_box(BoxState::Connecting, "This Mac".into(), None, cx));
    cx.run_until_parked();
    assert_eq!(first_run.read_with(cx, |run, _| run.computer_row()), Some(ComputerRow::Starting("Setting up this Mac…".into())));
    assert!(shown(cx, "first-run-computer-starting") && !shown(cx, "agent-rows"));
    // It couldn't start: why, with Try Again, which reaches it again; ready, the row goes.
    workspace.update_in(cx, |workspace, _, cx| workspace.connected(Err(kuvo_box::Error::NotRunning("Kuvo isn’t answering on this Mac.".into())), cx));
    cx.run_until_parked();
    assert_eq!(first_run.read_with(cx, |run, _| run.computer_row()), Some(ComputerRow::Failed { title: "Couldn’t start".into(), why: "Kuvo isn’t answering on this Mac.".into() }));
    assert!(shown(cx, "first-run-computer-failed") && !shown(cx, "agent-rows"));
    click(cx, "first-run-computer-failed-retry");
    assert_eq!(first_run.read_with(cx, |run, _| run.computer_row()), None);
    assert!(!shown(cx, "first-run-computer-failed") && shown(cx, "agent-rows"));
    assert_eq!(step(&workspace, cx), Step::Welcome);
}

// MARK: What macOS allows Kuvo Helper

const SCREEN: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";

/// A new Mac whose Kuvo says macOS allows Kuvo Helper neither permission yet, with a stand-in
/// helper in a folder of the test's own (there, as the box says, to be offered to drag).
fn nothing_allowed(helper: &std::path::Path) -> StandIn {
    let bundle = helper.join("Kuvo Helper.app");
    std::fs::create_dir_all(bundle.join("Contents")).unwrap();
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    stand_in.set_permissions(|permissions| *permissions = kuvo::stand_in::permissions::Permissions { bundle: bundle.to_str().unwrap().to_owned(), ..kuvo::stand_in::permissions::Permissions::nothing_allowed() });
    stand_in
}

/// How many dots are under the card.
fn dots(cx: &mut VisualTestContext) -> f32 {
    bounds(cx, "first-run-dots").expect("the dots").size.width.into()
}

#[gpui::test]
fn what_macos_must_allow_kuvo_helper_is_a_step_after_the_agents(cx: &mut TestAppContext) {
    let helper = tempfile::tempdir().unwrap();
    let stand_in = nothing_allowed(helper.path());
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Agents);
    // Four dots, not three: the current one 16 wide, the rest 6, 6 apart.
    assert_eq!(dots(cx), 16. + 3. * 6. + 3. * 6., "a dot more for the step");
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Allow);
    // Each permission with the box's line and its own Open System Settings; Continue waits.
    assert!(shown(cx, "permissions-step") && shown(cx, "permission-screenRecording-open") && shown(cx, "permission-accessibility-open") && shown(cx, "permission-fullDiskAccess-open"));
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Allow);
    // System Settings on Screen Recording, with the tile beside it holding the helper.
    click(cx, "permission-screenRecording-open");
    assert_eq!(cx.opened_url().as_deref(), Some(SCREEN));
    let permissions = run(&workspace, cx).read_with(cx, |run, _| run.permissions().cloned()).expect("the permissions");
    assert!(permissions.read_with(cx, |permissions, _| permissions.tile().is_some()));
    // Allowed there (and Accessibility too): said once the box says so, and the way on opens.
    stand_in.set_permissions(|permissions| {
        permissions.screen_recording = true;
        permissions.accessibility = true;
        permissions.full_disk_access = true;
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(shown(cx, "permission-screenRecording-allowed"));
    assert!(permissions.read_with(cx, |permissions, _| permissions.tile().is_none()));
    // (A permission allowed in System Settings directly is read as the window comes back.)
    permissions.update(cx, |permissions, cx| permissions.read(cx));
    cx.run_until_parked();
    assert!(shown(cx, "permission-accessibility-allowed") && shown(cx, "permission-fullDiskAccess-allowed") && !shown(cx, "first-run-not-now"));
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Where);
    // Back comes to it again, still one of the steps.
    click(cx, "first-run-back");
    assert_eq!(step(&workspace, cx), Step::Allow);
    // And nothing's ever put off.
    assert!(stand_in.seen_at("POST", "kuvo/box/permissions").is_empty());
}

#[gpui::test]
fn not_now_puts_off_what_the_step_asks_about_and_goes_on(cx: &mut TestAppContext) {
    let helper = tempfile::tempdir().unwrap();
    let stand_in = nothing_allowed(helper.path());
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "first-run-next");
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Allow);
    click(cx, "first-run-not-now");
    assert_eq!(step(&workspace, cx), Step::Where);
    let later: Vec<_> = stand_in.seen_at("POST", "kuvo/box/permissions").iter().map(|seen| seen.body.as_ref().map(|body| body["later"].clone())).collect();
    assert_eq!(later, [Some(json!("screenRecording")), Some(json!("accessibility")), Some(json!("fullDiskAccess"))]);
    assert_eq!(cx.opened_url(), None);
    // On to the end: the window opens with nothing over it.
    click(cx, "first-run-no-project");
    click(cx, "first-run-next");
    assert!(shown(cx, "rail-settings") && !shown(cx, "permissions-step"));
}

#[gpui::test]
fn the_step_is_passed_over_where_nothing_needs_allowing(cx: &mut TestAppContext) {
    // Both allowed already: the agents go straight on to where to work.
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    stand_in.set_permissions(|permissions| *permissions = kuvo::stand_in::permissions::Permissions { screen_recording: true, accessibility: true, full_disk_access: true, ..kuvo::stand_in::permissions::Permissions::nothing_allowed() });
    let (workspace, cx) = open(cx, stand_in);
    click(cx, "first-run-next");
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Where);
    assert_eq!(dots(cx), 16. + 2. * 6. + 2. * 6., "three dots");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(step(&workspace, cx), Step::Agents);
}

#[gpui::test]
fn desktop_welcome_is_kept_across_launches_and_does_not_depend_on_the_box(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("settings.json");
    cx.update(|cx| {
        kuvo::yours::init(Some(path.clone()), cx);
        kuvo::yours::change(kuvo::yours::Change::Welcomed, cx);
        kuvo::yours::init(Some(path), cx);
    });
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    let (workspace, cx) = open(cx, stand_in.clone());
    assert!(workspace.read_with(cx, |workspace, _| workspace.first_run().is_none()));
    assert!(shown(cx, "rail-settings") && !shown(cx, "first-run"));
    assert!(stand_in.seen_at("GET", "kuvo/setup/welcomed").is_empty());
}
