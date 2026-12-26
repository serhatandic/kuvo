//! The first run as someone meets it, against the stand-in box (nothing real is reached, no key is
//! real): a new computer with nothing on it; one with several agents, some signed in, one ended,
//! one not installed; one where a model runs already; a box that turns out
//! older mid-way. Clicks and keys go through the window; a sign-in is followed on the test's own
//! clock.

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use gpui::{AppContext as _, Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::first_run::{ComputerRow, FirstRun, Step};
use kuvo::workspace::BoxState;
use kuvo::settings::sign_in::POLL;
use kuvo::stand_in::first_run::Scenario;
use kuvo::stand_in::settings::Ending;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::transport::{Closer, Request, Response, Stream, Transport};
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

#[gpui::test]
fn a_box_youve_had_the_first_run_with_opens_the_app(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    assert!(workspace.read_with(cx, |workspace, _| workspace.first_run().is_none()));
    assert!(shown(cx, "column-settings") && !shown(cx, "first-run"));
    assert!(stand_in.seen_at("POST", "kuvo/setup/welcomed").is_empty());
}

#[gpui::test]
fn on_a_new_computer_sign_in_and_start_a_chat_without_picking_a_folder(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    let (workspace, cx) = open(cx, stand_in.clone());
    // The first run has the window to itself: no sidebar, none of the app's keys.
    assert!(shown(cx, "first-run-card") && !shown(cx, "column-settings") && !shown(cx, "area-sidebar"));
    cx.simulate_keystrokes("ctrl-5");
    cx.simulate_keystrokes("cmd-n");
    cx.run_until_parked();
    assert_eq!(step(&workspace, cx), Step::Welcome);
    assert!(!shown(cx, "column-settings"));

    assert!(shown(cx, "first-run-next") && !shown(cx, "first-run-continue"));
    // Install, then its sign-in opens in place, under its row.
    click(cx, "first-run-agent-claude-code-act");
    assert_eq!(stand_in.seen_at("POST", "kuvo/agents/api/integration/claude-code/install").len(), 1);
    assert!(shown(cx, "sign-in"), "its sign-in, in place");
    assert_eq!(step(&workspace, cx), Step::Welcome);
    assert_eq!(stand_in.seen_at("POST", "kuvo/sign-in/start").len(), 1);
    stand_in.end_sign_ins(Ending::Complete, None);
    tick(cx);
    assert!(!shown(cx, "sign-in"));
    assert!(shown(cx, "first-run-agent-claude-code-signed-in"));

    // With no Chief yet, setup finishes directly in a chat.
    assert!(shown(cx, "first-run-next"));
    click(cx, "first-run-continue");
    assert!(workspace.read_with(cx, |workspace, _| workspace.first_run().is_none()));
    assert!(stand_in.welcomed());
    assert_eq!(stand_in.seen_at("POST", "kuvo/setup/welcomed").into_iter().filter_map(|seen| seen.body).collect::<Vec<_>>(), [json!({ "welcomed": true })]);
    assert!(shown(cx, "column-settings"));
    assert!(workspace.read_with(cx, |workspace, _| workspace.is_landing() && workspace.area() == Area::Sessions));
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.landing_place()), StartIn::Chat);
    assert!(stand_in.seen_at("GET", "kuvo/folders/suggested").is_empty());
    assert!(stand_in.seen_at("GET", "kuvo/folders").is_empty());
    cx.simulate_input("What can you do?");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let started: Vec<_> = stand_in.seen_at("POST", "kuvo/sessions").into_iter().filter_map(|seen| seen.body).collect();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0]["chat"], json!(true));
    assert!(started[0]["project"].is_null());
}

#[gpui::test]
fn welcome_lists_each_plan_once_and_keeps_keys_apart(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Crowded);
    let (workspace, cx) = open(cx, stand_in.clone());
    let mut bottom = px(0.);
    for key in ["agent-claude-code", "agent-codex-cli", "agent-cursor", "account-github-copilot", "more"] {
        let row = bounds(cx, &format!("first-run-{key}")).unwrap_or_else(|| panic!("{key}"));
        assert!(row.top() >= bottom, "{key}");
        bottom = row.bottom();
    }
    assert!(shown(cx, "first-run-agent-claude-code-signed-in") && !shown(cx, "first-run-agent-claude-code-act"));
    assert!(shown(cx, "first-run-agent-codex-cli-signed-in"));
    assert!(shown(cx, "first-run-continue") && shown(cx, "first-run-next"));
    assert!(!shown(cx, "first-run-account-poe"));
    click(cx, "first-run-more");
    for key in ["account-gitlab", "account-poe", "agent-antigravity"] {
        assert!(shown(cx, &format!("first-run-{key}-act")), "{key}");
    }
    for key in ["agent-claude-code@w0rk1a2b", "account-openai", "agent-opencode-agent", "account-anthropic", "account-deepseek"] {
        assert!(!shown(cx, &format!("first-run-{key}")), "{key}");
    }
    click(cx, "first-run-more");
    assert!(!shown(cx, "first-run-account-poe"));
    click(cx, "first-run-keys");
    assert_eq!(step(&workspace, cx), Step::Keys);
    click(cx, "first-run-account-openai-act");
    assert!(shown(cx, "sign-in-key") && shown(cx, "first-run-skip"));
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
    assert_eq!(step(&workspace, cx), Step::Welcome, "Done comes back to Welcome");
}

#[gpui::test]
fn a_sign_in_that_fails_says_why_in_place_and_cancel_gives_one_up(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Crowded);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "first-run-more");
    // Its page turns the sign-in down: the box's words, under its row, with a way to try again.
    click(cx, "first-run-account-poe-act");
    tick(cx);
    assert!(shown(cx, "sign-in-failure") && shown(cx, "sign-in-again"));
    assert!(shown(cx, "first-run-next"));
    click(cx, "sign-in-again");
    assert!(shown(cx, "sign-in-user-code"));
    assert_eq!(stand_in.seen_at("POST", "kuvo/sign-in/start").len(), 2);
    // Another opens beside it, and Cancel gives up that one alone, on its engine too.
    click(cx, "first-run-agent-antigravity-act");
    assert!(shown(cx, "sign-in-open") && shown(cx, "first-run-next"));
    click(cx, "first-run-agent-antigravity-cancel");
    assert!(!shown(cx, "first-run-agent-antigravity-cancel") && shown(cx, "first-run-account-poe-cancel"));
    let cancelled = || stand_in.seen_at("POST", "kuvo/sign-in/action").into_iter().filter(|seen| seen.path == "kuvo/sign-in/action?integration=antigravity&agents=1" && seen.body.as_ref().is_some_and(|body| body["action"] == "cancel")).count();
    assert_eq!(cancelled(), 1);
    assert!(shown(cx, "first-run-agent-antigravity-act"), "still to sign in again");
    assert_eq!(step(&workspace, cx), Step::Welcome);
    // Going on with one open leaves it going.
    click(cx, "first-run-agent-antigravity-act");
    click(cx, "first-run-next");
    assert!(workspace.read_with(cx, |workspace, _| workspace.first_run().is_none()));
    assert_eq!(cancelled(), 1);
}

#[gpui::test]
fn a_box_that_turns_out_older_holds_the_first_run_until_it_has_updated(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Crowded);
    let (workspace, cx) = open(cx, stand_in.clone());
    assert_eq!(step(&workspace, cx), Step::Welcome);
    // Its server started again on an older Kuvo: the first run says so, with nothing to go on to.
    stand_in.set_older(true);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "first-run-held"));
    assert!(!shown(cx, "first-run-next") && !shown(cx, "first-run-agent-cursor-act") && !shown(cx, "column-settings"));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(step(&workspace, cx), Step::Welcome);
    assert!(!stand_in.welcomed());
    // Updated: it carries on where it was.
    stand_in.set_older(false);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(!shown(cx, "first-run-held") && shown(cx, "first-run-agent-cursor-act"));
    click(cx, "first-run-next");
    assert!(workspace.read_with(cx, |workspace, _| workspace.first_run().is_none()));
}

#[gpui::test]
fn a_bridge_that_is_down_and_unreadable_folders_do_not_block_setup(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Running);
    stand_in.set_first_run(|first_run| first_run.folders_fail = true);
    stand_in.agents_running(false);
    let (workspace, cx) = open(cx, stand_in.clone());
    // The coding agents' bridge isn't running: not skipped past, and said in the box's words,
    // with the engine's plans still there.
    assert_eq!(step(&workspace, cx), Step::Welcome);
    assert!(shown(cx, "first-run-down") && shown(cx, "first-run-account-github-copilot-signed-in"));
    click(cx, "first-run-next");
    assert!(stand_in.welcomed());
    assert!(stand_in.seen_at("GET", "kuvo/folders/suggested").is_empty());
}

/// A first run whose box is still reading its providers says so in its words, asks again a second
/// on, then more slowly up to every four seconds, and lists them once they're read.
#[gpui::test]
fn welcome_asks_again_while_the_providers_are_read(cx: &mut TestAppContext) {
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
    assert!(shown(cx, "first-run-next"));
    for _ in 0..15 {
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
    }
    assert_eq!(step(&workspace, cx), Step::Welcome);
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
    assert!(shown(cx, "window-waiting") && !shown(cx, "column-settings") && !shown(cx, "first-run"));
    // It can't be reached: said, still without the app a first run would then take away.
    workspace.update_in(cx, |workspace, _, cx| workspace.connected(Err(kuvo_box::Error::NotRunning("Kuvo isn’t answering on this Mac.".into())), cx));
    cx.run_until_parked();
    assert!(shown(cx, "window-waiting-why") && !shown(cx, "column-settings") && !shown(cx, "first-run"));
    // Reached: it says the first run hasn't been had, and the welcome is what shows.
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "first-run-card") && !shown(cx, "window-waiting") && !shown(cx, "column-settings"));
}

#[gpui::test]
fn a_box_youve_had_it_with_opens_the_app_once_reached(cx: &mut TestAppContext) {
    let (workspace, cx) = starting(cx, StandIn::at(Replies::Never, NOW));
    assert!(shown(cx, "window-waiting"));
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "column-settings") && !shown(cx, "window-waiting") && !shown(cx, "first-run"));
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
    assert!(shown(cx, "window-waiting-why") && !shown(cx, "column-settings") && !shown(cx, "first-run"));
    // Asked again, it says the first run hasn't been had, and that's what shows.
    stand_in.set_first_run(|first_run| first_run.setup_fails = false);
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, "first-run-card") && !shown(cx, "window-waiting"));
}

#[gpui::test]
fn chatgpt_starts_codex_and_copilot_uses_its_provider(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    let (_workspace, cx) = open(cx, stand_in.clone());
    click(cx, "first-run-agent-codex-cli-act");
    assert_eq!(stand_in.seen_at("POST", "kuvo/agents/api/integration/codex-cli/install").len(), 1);
    assert!(shown(cx, "sign-in-open") && shown(cx, "first-run-next"));
    click(cx, "first-run-account-github-copilot-act");
    assert_eq!(stand_in.seen_at("POST", "kuvo/agents/api/integration/opencode-agent/install").len(), 1);
    click(cx, "sign-in-continue");
    assert!(shown(cx, "sign-in-user-code") && shown(cx, "sign-in-open") && shown(cx, "first-run-next"));
    let starts = stand_in.seen_at("POST", "kuvo/sign-in/start");
    assert_eq!(starts.iter().map(|request| request.path.as_str()).collect::<Vec<_>>(), [
        "kuvo/sign-in/start?integration=codex-cli&agents=1",
        "kuvo/sign-in/start?integration=github-copilot"
    ]);
    click(cx, "first-run-next");
    assert!(stand_in.welcomed());
    // Both sign-ins go on in the browser, though setup is over.
    assert!(stand_in.seen_at("POST", "kuvo/sign-in/action").is_empty());
}

#[gpui::test]
fn welcome_shows_the_install_failure_once_and_allows_retry(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    let reason = "Couldn’t install Claude Code. Check the connection and try again.";
    stand_in.fail_next_agent_install(reason);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "first-run-agent-claude-code-act");
    assert!(shown(cx, "first-run-agent-claude-code-problem") && shown(cx, "first-run-next"));
    assert_eq!(run(&workspace, cx).read_with(cx, |run, _| run.agent_problem("claude-code").map(str::to_owned)).as_deref(), Some(reason));
    assert!(stand_in.seen_at("POST", "kuvo/sign-in/start").is_empty());
    click(cx, "first-run-agent-claude-code-act");
    assert!(!shown(cx, "first-run-agent-claude-code-problem"));
    assert!(shown(cx, "sign-in-code") && shown(cx, "first-run-next"));
}

#[gpui::test]
fn skip_stays_in_view_during_install_even_in_a_small_window(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "first-run-more");
    cx.simulate_resize(size(px(720.), px(480.)));
    let first = run(&workspace, cx);
    first.update(cx, |run, cx| run.show_installing("agent-claude-code", cx));
    cx.run_until_parked();
    assert!(shown(cx, "first-run-agent-claude-code-installing"));
    let skip = bounds(cx, "first-run-next").unwrap();
    assert!(skip.bottom() <= px(480.) && skip.top() >= bounds(cx, "first-run-body").unwrap().bottom());
    click(cx, "first-run-next");
    assert!(stand_in.welcomed() && shown(cx, "column-settings"));
    assert!(stand_in.seen_at("POST", "kuvo/sign-in/start").is_empty());
}

#[gpui::test]
fn skipping_a_live_install_drops_the_sign_in_even_if_the_card_survives(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    let client = BoxClient::new(stand_in.clone());
    let (_workspace, cx) = open(cx, stand_in.clone());
    cx.executor().allow_parking();
    let first = cx.new(|cx| FirstRun::new(client, true, BoxState::Connected, "This Mac".into(), None, cx));
    cx.run_until_parked();
    first.update(cx, |run, cx| {
        run.act("agent-claude-code", cx);
        run.go_on(cx);
    });
    cx.run_until_parked();
    assert!(first.read_with(cx, |run, _| run.sign_in("agent-claude-code").is_none()));
    assert!(stand_in.seen_at("POST", "kuvo/sign-in/start").is_empty());
}

#[gpui::test]
fn this_computers_row_shows_only_while_its_kuvo_isnt_ready(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Mixed);
    let (workspace, cx) = open(cx, stand_in);
    let first_run = run(&workspace, cx);
    // Ready: no row for it, the card opens on the agents.
    assert_eq!(first_run.read_with(cx, |run, _| run.computer_row()), None);
    assert!(!shown(cx, "first-run-computer-starting") && !shown(cx, "first-run-computer-failed") && shown(cx, "first-run-accounts"));
    // Starting again: its row, in its box's words (kept from when it last answered).
    first_run.update(cx, |run, cx| run.set_box(BoxState::Connecting, "This Mac".into(), None, cx));
    cx.run_until_parked();
    assert_eq!(first_run.read_with(cx, |run, _| run.computer_row()), Some(ComputerRow::Starting("Setting up this Mac…".into())));
    assert!(shown(cx, "first-run-computer-starting") && !shown(cx, "first-run-accounts"));
    // It couldn't start: why, with Try Again, which reaches it again; ready, the row goes.
    workspace.update_in(cx, |workspace, _, cx| workspace.connected(Err(kuvo_box::Error::NotRunning("Kuvo isn’t answering on this Mac.".into())), cx));
    cx.run_until_parked();
    assert_eq!(first_run.read_with(cx, |run, _| run.computer_row()), Some(ComputerRow::Failed { title: "Couldn’t start".into(), why: "Kuvo isn’t answering on this Mac.".into() }));
    assert!(shown(cx, "first-run-computer-failed") && !shown(cx, "first-run-accounts"));
    click(cx, "first-run-computer-failed-retry");
    assert_eq!(first_run.read_with(cx, |run, _| run.computer_row()), None);
    assert!(!shown(cx, "first-run-computer-failed") && shown(cx, "first-run-accounts"));
    assert_eq!(step(&workspace, cx), Step::Welcome);
}

// MARK: What macOS allows Kuvo Helper

const SCREEN: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";

/// A new Mac whose Kuvo says macOS allows Kuvo Helper no permission yet.
fn nothing_allowed() -> StandIn {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    stand_in.set_permissions(|permissions| *permissions = kuvo::stand_in::permissions::Permissions::nothing_allowed());
    stand_in
}

/// How many dots are under the card.
fn dots(cx: &mut VisualTestContext) -> f32 {
    bounds(cx, "first-run-dots").expect("the dots").size.width.into()
}

/// A box that says nothing when it's told where the app is until it's asked for a permission, or for far
/// longer than the app may wait; and which of the two came first.
struct Hangs {
    stand_in: StandIn,
    came: Arc<(Mutex<Vec<&'static str>>, Condvar)>,
}

impl Transport for Hangs {
    fn send(&self, request: &Request) -> kuvo_box::Result<Response> {
        let (came, changed) = &*self.came;
        match (request.method.as_str(), request.route()) {
            ("POST", "kuvo/box/app") => changed.wait_timeout_while(came.lock().unwrap(), Duration::from_secs(20), |came| came.is_empty()).unwrap().0.push("answered"),
            ("POST", "kuvo/box/permissions") => {
                came.lock().unwrap().push("asked");
                changed.notify_all();
            }
            _ => {}
        }
        self.stand_in.send(request)
    }

    fn open(&self, request: &Request, hold: &dyn Fn(Closer) -> bool) -> kuvo_box::Result<Stream> {
        self.stand_in.open(request, hold)
    }

    fn streams(&self) -> bool {
        self.stand_in.streams()
    }

    fn here(&self) -> bool {
        true
    }

    fn describe(&self) -> String {
        self.stand_in.describe()
    }
}

/// Telling the box where the app is never holds up the button for long: the permission is asked for,
/// and its list opens, while the box still says nothing.
#[gpui::test]
fn a_box_that_doesnt_answer_where_the_app_is_doesnt_hold_up_the_button(cx: &mut TestAppContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        cx.set_global(kuvo::this_app::ThisApp("/Applications/Kuvo.app".into()));
    });
    let came = Arc::<(Mutex<Vec<&'static str>>, Condvar)>::default();
    let client = BoxClient::new(Hangs { stand_in: nothing_allowed(), came: came.clone() });
    let window = cx.add_window(move |window, cx| kuvo::permissions::HeadsUp::new(client, false, window, cx));
    let permissions = window.root(cx).unwrap();
    permissions.update(cx, |permissions, cx| {
        permissions.read(cx);
        permissions.open_settings("screenRecording", cx);
    });
    cx.run_until_parked();
    assert_eq!(came.0.lock().unwrap().first(), Some(&"asked"));
    assert_eq!(cx.opened_url().as_deref(), Some(SCREEN));
}

#[gpui::test]
fn what_macos_must_allow_kuvo_helper_is_a_step_after_welcome(cx: &mut TestAppContext) {
    let stand_in = nothing_allowed();
    cx.update(|cx| cx.set_global(kuvo::this_app::ThisApp("/Applications/Kuvo.app".into())));
    let (workspace, cx) = open(cx, stand_in.clone());
    assert_eq!(dots(cx), 16. + 6. + 6., "Welcome and permissions");
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Allow);
    // Each permission with the box's line and its own Open System Settings; Continue waits.
    assert!(shown(cx, "permissions-step") && shown(cx, "permission-screenRecording-open") && shown(cx, "permission-accessibility-open") && shown(cx, "permission-fullDiskAccess-open"));
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Allow);
    // Kuvo Helper asks macOS first, so that the list which opens next has it; and the row waits.
    let asked = |stand_in: &StandIn| stand_in.seen_at("POST", "kuvo/box/permissions").iter().filter_map(|seen| seen.body.as_ref()?["ask"].as_str().map(str::to_owned)).collect::<Vec<_>>();
    click(cx, "permission-screenRecording-open");
    assert_eq!(asked(&stand_in), ["screenRecording"]);
    // (Told first where this app is, whose copy of Kuvo Helper is the one macOS lists.)
    let told: Vec<_> = stand_in.seen().into_iter().filter(|seen| seen.method == "POST" && matches!(seen.path.as_str(), "kuvo/box/app" | "kuvo/box/permissions")).collect();
    assert_eq!(told.iter().map(|seen| seen.path.as_str()).collect::<Vec<_>>(), ["kuvo/box/app", "kuvo/box/permissions"]);
    assert_eq!(told[0].body.as_ref().unwrap()["desktop"], "/Applications/Kuvo.app");
    assert_eq!(cx.opened_url().as_deref(), Some(SCREEN));
    assert!(shown(cx, "permission-screenRecording-waiting") && !shown(cx, "permission-accessibility-waiting"));
    let permissions = run(&workspace, cx).read_with(cx, |run, _| run.permissions().cloned()).expect("the permissions");
    // Open Again asks and opens again; another one's button moves the waiting there.
    click(cx, "permission-screenRecording-open");
    click(cx, "permission-accessibility-open");
    assert_eq!(asked(&stand_in), ["screenRecording", "screenRecording", "accessibility"]);
    assert!(shown(cx, "permission-accessibility-waiting") && !shown(cx, "permission-screenRecording-waiting"));
    // Waited for a while, the box says what to do where the list doesn't have Kuvo Helper: on the row
    // that waits, and on no other.
    assert!(!shown(cx, "permission-accessibility-show"));
    for (missing, there) in [("screenRecording", false), ("accessibility", true)] {
        stand_in.set_permissions(|permissions| permissions.missing = Some(missing.into()));
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(shown(cx, "permission-accessibility-show"), there, "{missing}");
        assert!(!shown(cx, "permission-screenRecording-show"), "{missing}");
    }
    // A box from before it had its helper ask: its own line, and where the helper is to drag it from.
    stand_in.set_permissions(|permissions| (permissions.missing, permissions.before_asking) = (None, true));
    click(cx, "permission-accessibility-open");
    assert!(shown(cx, "permission-accessibility-waiting") && shown(cx, "permission-accessibility-show") && !shown(cx, "permission-screenRecording-show"));
    stand_in.set_permissions(|permissions| permissions.before_asking = false);
    // Allowed there (and Accessibility too): said once the box says so, and the way on opens.
    stand_in.set_permissions(|permissions| {
        permissions.screen_recording = true;
        permissions.accessibility = true;
        permissions.full_disk_access = true;
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(shown(cx, "permission-screenRecording-allowed") && shown(cx, "permission-accessibility-allowed") && !shown(cx, "permission-accessibility-waiting") && !shown(cx, "permission-accessibility-show"));
    // (A permission allowed in System Settings directly is read as the window comes back.)
    permissions.update(cx, |permissions, cx| permissions.read(cx));
    cx.run_until_parked();
    assert!(shown(cx, "permission-accessibility-allowed") && shown(cx, "permission-fullDiskAccess-allowed") && !shown(cx, "first-run-not-now"));
    click(cx, "first-run-back");
    assert_eq!(step(&workspace, cx), Step::Welcome);
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Allow);
    click(cx, "first-run-next");
    assert!(stand_in.welcomed());
    // And nothing's ever put off.
    assert!(stand_in.seen_at("POST", "kuvo/box/permissions").iter().all(|seen| seen.body.as_ref().is_some_and(|body| body["later"].is_null())));
}

#[gpui::test]
fn not_now_puts_off_what_the_step_asks_about_and_goes_on(cx: &mut TestAppContext) {
    let stand_in = nothing_allowed();
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "first-run-next");
    assert_eq!(step(&workspace, cx), Step::Allow);
    click(cx, "first-run-not-now");
    assert!(workspace.read_with(cx, |workspace, _| workspace.first_run().is_none()));
    let later: Vec<_> = stand_in.seen_at("POST", "kuvo/box/permissions").iter().map(|seen| seen.body.as_ref().map(|body| body["later"].clone())).collect();
    assert_eq!(later, [Some(json!("screenRecording")), Some(json!("accessibility")), Some(json!("fullDiskAccess"))]);
    assert_eq!(cx.opened_url(), None);
    assert!(shown(cx, "column-settings") && !shown(cx, "permissions-step"));
}

#[gpui::test]
fn the_step_is_passed_over_where_nothing_needs_allowing(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    stand_in.set_permissions(|permissions| *permissions = kuvo::stand_in::permissions::Permissions { screen_recording: true, accessibility: true, full_disk_access: true, ..kuvo::stand_in::permissions::Permissions::nothing_allowed() });
    let (workspace, cx) = open(cx, stand_in);
    assert!(!shown(cx, "first-run-dots"));
    click(cx, "first-run-next");
    assert!(workspace.read_with(cx, |workspace, _| workspace.first_run().is_none()));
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
    assert!(shown(cx, "column-settings") && !shown(cx, "first-run"));
    assert!(stand_in.seen_at("GET", "kuvo/setup/welcomed").is_empty());
}

#[gpui::test]
fn welcome_join_opens_the_same_form_and_back_keeps_welcome(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    let (workspace, cx) = open(cx, stand_in.clone());
    for (width, height) in [(1280., 820.), (1247., 812.), (720., 480.)] {
        cx.simulate_resize(size(px(width), px(height)));
        cx.run_until_parked();
        let card = bounds(cx, "first-run-card").unwrap();
        let keys = bounds(cx, "first-run-keys").expect("API keys");
        let join = bounds(cx, "first-run-join").expect("Join Your Computers");
        let skip = bounds(cx, "first-run-next").expect("Skip for now");
        assert!(card.left() <= keys.left() && keys.right() <= join.left());
        assert!(join.right() <= skip.left() && skip.right() <= card.right());
        assert_eq!(keys.top(), join.top());
        assert_eq!(join.top(), skip.top());
        click(cx, "first-run-join");
        assert!(shown(cx, "join-request") && !shown(cx, "first-run-next"));
        assert!(!shown(cx, "add-code"));
        click(cx, "join-back");
        assert_eq!(step(&workspace, cx), Step::Welcome);
        assert!(shown(cx, "first-run-join") && !shown(cx, "join-request"));
    }
    assert!(!stand_in.welcomed());
    assert!(stand_in.setup_code_now().is_none());
    assert_eq!(stand_in.seen_at("POST", "kuvo/computers/join").len(), 3);
    click(cx, "first-run-keys");
    assert_eq!(step(&workspace, cx), Step::Keys);
}

#[gpui::test]
fn welcome_join_keeps_signed_in_actions_available_and_finishes_after_join(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Crowded);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.simulate_resize(size(px(1247.), px(812.)));
    cx.run_until_parked();
    let card = bounds(cx, "first-run-card").unwrap();
    // Continue adds a fourth action. If it needs another line, keep
    // both navigation actions together and below the two shortcuts.
    let keys = bounds(cx, "first-run-keys").unwrap();
    let join = bounds(cx, "first-run-join").unwrap();
    let skip = bounds(cx, "first-run-next").unwrap();
    let next = bounds(cx, "first-run-continue").unwrap();
    assert!(keys.left() >= card.left() && keys.right() <= join.left() && join.right() <= card.right());
    assert!(skip.left() >= card.left() && skip.right() <= next.left() && next.right() <= card.right());
    assert_eq!(keys.center().y, join.center().y);
    assert_eq!(skip.center().y, next.center().y);
    assert!(join.right() <= skip.left() || join.bottom() <= next.top());
    assert!(next.bottom() <= card.bottom());
    stand_in.desktop_join_state("joined");
    click(cx, "first-run-join");
    assert!(!stand_in.welcomed());
    click(cx, "join-show");
    assert!(stand_in.welcomed());
    assert!(workspace.read_with(cx, |workspace, _| workspace.first_run().is_none()));
}

/// 12-21: starting one dropped the sign-in under way beside it.
#[gpui::test]
fn sign_ins_go_side_by_side_each_with_its_own_cancel(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    let (_workspace, cx) = open(cx, stand_in.clone());
    let cancelled = |account: &str| {
        let path = format!("kuvo/sign-in/action?integration={account}");
        stand_in.seen_at("POST", "kuvo/sign-in/action").into_iter().filter(|seen| seen.path.starts_with(&path) && seen.body.as_ref().is_some_and(|body| body["action"] == "cancel")).count()
    };
    for account in ["agent-codex-cli", "agent-claude-code", "agent-cursor"] {
        click(cx, &format!("first-run-{account}-act"));
    }
    for account in ["agent-codex-cli", "agent-claude-code", "agent-cursor"] {
        assert!(shown(cx, &format!("first-run-{account}-cancel")), "{account} is still under way");
    }
    click(cx, "first-run-agent-claude-code-cancel");
    assert_eq!((cancelled("codex-cli"), cancelled("claude-code"), cancelled("cursor")), (0, 1, 0));
    assert!(shown(cx, "first-run-agent-claude-code-act"));
    stand_in.end_sign_ins(Ending::Complete, None);
    tick(cx);
    for account in ["agent-codex-cli", "agent-cursor"] {
        assert!(shown(cx, &format!("first-run-{account}-signed-in")), "{account}");
    }
    assert!(shown(cx, "first-run-continue"));
}

const CLAUDE: &str = "kuvo/agents/api/integration/claude-code/install";
const CODEX: &str = "kuvo/agents/api/integration/codex-cli/install";

/// Looks at API keys, then at Join Your Computers, and comes back from each.
fn look_around(cx: &mut VisualTestContext) {
    click(cx, "first-run-keys");
    click(cx, "first-run-back");
    click(cx, "first-run-join");
    click(cx, "join-back");
}

/// 12-25: two installs under way were forgotten by going to API keys and back.
#[gpui::test]
fn installs_go_on_while_you_look_at_other_steps_and_end_in_their_sign_ins(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    stand_in.hold_agent_installs();
    let (_workspace, cx) = open(cx, stand_in.clone());
    for account in ["claude-code", "codex-cli"] {
        click(cx, &format!("first-run-agent-{account}-act"));
    }
    look_around(cx);
    for account in ["claude-code", "codex-cli"] {
        assert!(shown(cx, &format!("first-run-agent-{account}-installing")), "{account}");
        assert!(!shown(cx, &format!("first-run-agent-{account}-act")), "{account} isn't offered again");
    }
    // One ends while another step is open: its sign-in waits until its row is back.
    click(cx, "first-run-keys");
    stand_in.end_agent_install("claude-code", None);
    assert!(stand_in.seen_at("POST", "kuvo/sign-in/start").is_empty());
    click(cx, "first-run-back");
    assert!(shown(cx, "sign-in-code"), "Claude's sign-in, in place");
    assert!(shown(cx, "first-run-agent-codex-cli-installing"));
    stand_in.end_agent_install("codex-cli", None);
    look_around(cx);
    assert!(shown(cx, "sign-in-open") && !shown(cx, "first-run-agent-codex-cli-installing"));
    assert_eq!(stand_in.seen_at("POST", "kuvo/sign-in/start").len(), 2);
    assert_eq!((stand_in.seen_at("POST", CLAUDE).len(), stand_in.seen_at("POST", CODEX).len()), (1, 1));
    assert!(stand_in.seen_at("DELETE", CLAUDE).is_empty() && stand_in.seen_at("DELETE", CODEX).is_empty());
}

#[gpui::test]
fn a_sign_in_under_way_is_as_it_was_after_other_steps(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    let (_workspace, cx) = open(cx, stand_in.clone());
    click(cx, "first-run-agent-codex-cli-act");
    assert!(shown(cx, "sign-in-open"));
    look_around(cx);
    assert!(shown(cx, "sign-in-open") && shown(cx, "first-run-agent-codex-cli-cancel"));
    assert_eq!(stand_in.seen_at("POST", "kuvo/sign-in/start").len(), 1);
    assert!(stand_in.seen_at("POST", "kuvo/sign-in/action").is_empty());
    // It finishes while its row is out of view.
    click(cx, "first-run-keys");
    stand_in.end_sign_ins(Ending::Complete, None);
    tick(cx);
    click(cx, "first-run-back");
    assert!(shown(cx, "first-run-agent-codex-cli-signed-in"));
}

#[gpui::test]
fn an_install_from_before_the_app_was_opened_is_found_and_ends_in_its_sign_in(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    stand_in.hold_agent_installs();
    for account in ["claude-code", "codex-cli"] {
        BoxClient::new(stand_in.clone()).install_agent(account).unwrap();
    }
    let (_workspace, cx) = open(cx, stand_in.clone());
    assert!(shown(cx, "first-run-agent-claude-code-installing") && shown(cx, "first-run-agent-codex-cli-installing"));
    stand_in.end_agent_install("claude-code", None);
    stand_in.end_agent_install("codex-cli", Some("Couldn’t install Codex."));
    look_around(cx);
    assert!(shown(cx, "sign-in-code"), "Claude's sign-in, in place");
    assert!(shown(cx, "first-run-agent-codex-cli-problem") && shown(cx, "first-run-agent-codex-cli-act"));
    assert_eq!(stand_in.seen_at("POST", CLAUDE).len(), 1);
}

#[gpui::test]
fn only_cancel_stops_an_install(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    stand_in.hold_agent_installs();
    let (_workspace, cx) = open(cx, stand_in.clone());
    click(cx, "first-run-agent-claude-code-act");
    click(cx, "first-run-agent-codex-cli-act");
    click(cx, "first-run-agent-claude-code-cancel");
    assert_eq!((stand_in.seen_at("DELETE", CLAUDE).len(), stand_in.seen_at("DELETE", CODEX).len()), (1, 0));
    assert!(shown(cx, "first-run-agent-claude-code-act") && !shown(cx, "first-run-agent-claude-code-problem"));
    assert!(shown(cx, "first-run-agent-codex-cli-installing"));
    // Setup skipped: the other goes on, and nothing opens over the app when it ends.
    click(cx, "first-run-next");
    assert!(stand_in.welcomed() && shown(cx, "column-settings"));
    stand_in.end_agent_install("codex-cli", None);
    tick(cx);
    assert!(stand_in.seen_at("DELETE", CODEX).is_empty());
    assert!(stand_in.seen_at("POST", "kuvo/sign-in/start").is_empty());
}

/// 12-21: ChatGPT's button spun, then came back with nothing said.
#[gpui::test]
fn an_attempt_that_comes_to_nothing_says_why_in_its_row(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    let (workspace, cx) = open(cx, stand_in.clone());
    // Installed, as its installer says, but still listed as not installed.
    stand_in.set_account_said("codex-cli", json!({ "state": "notInstalled", "line": "Not installed", "actions": [{ "id": "install", "label": "Install" }] }));
    click(cx, "first-run-agent-codex-cli-act");
    assert!(shown(cx, "first-run-agent-codex-cli-problem") && shown(cx, "first-run-agent-codex-cli-act"));
    // Signed in, as its page says, but still listed as signed out.
    stand_in.set_account_said("claude-code", json!({ "state": "signedOut", "line": "Not signed in", "actions": [{ "id": "signIn", "label": "Sign In" }] }));
    click(cx, "first-run-agent-claude-code-act");
    stand_in.end_sign_ins(Ending::Complete, None);
    tick(cx);
    assert!(shown(cx, "first-run-agent-claude-code-problem") && shown(cx, "first-run-agent-claude-code-act"));
    // Cut off, as this computer's Kuvo went away.
    click(cx, "first-run-agent-cursor-act");
    let first = run(&workspace, cx);
    first.update(cx, |run, cx| {
        run.set_box(BoxState::Unreachable("It stopped.".into()), "This Mac".into(), None, cx);
        run.set_box(BoxState::Connected, "This Mac".into(), None, cx);
    });
    cx.run_until_parked();
    assert!(shown(cx, "first-run-agent-cursor-problem") && shown(cx, "first-run-agent-cursor-act"));
}

#[gpui::test]
fn a_sign_in_that_ends_leaves_the_field_another_has_in_use(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "first-run-agent-codex-cli-act");
    click(cx, "first-run-agent-claude-code-act");
    cx.simulate_input("half a ");
    // (Closed by itself, not by a click: that takes the keyboard anywhere.)
    let first = run(&workspace, cx);
    let (codex, claude) = first.read_with(cx, |run, _| (run.sign_in("agent-codex-cli").cloned().unwrap(), run.sign_in("agent-claude-code").cloned().unwrap()));
    codex.update(cx, |sheet, cx| sheet.close(cx));
    cx.run_until_parked();
    assert!(shown(cx, "first-run-agent-codex-cli-act"));
    let typed = |cx: &mut VisualTestContext| claude.read_with(cx, |sheet, cx| sheet.code_field().read(cx).text().to_string());
    assert_eq!(typed(cx), "half a ");
    cx.simulate_input("code");
    assert_eq!(typed(cx), "half a code");
}

/// 12-21: GitHub Copilot's form drew a choice and a field only Enterprise needs as two text boxes.
#[gpui::test]
fn a_providers_form_offers_its_choices_and_asks_only_what_applies(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    let (_workspace, cx) = open(cx, stand_in.clone());
    let answers = || stand_in.seen_at("POST", "kuvo/sign-in/start").into_iter().filter_map(|seen| seen.body).map(|body| body["answer"].clone()).collect::<Vec<_>>();
    click(cx, "first-run-account-github-copilot-act");
    assert!(shown(cx, "sign-in-field-deploymentType-0") && shown(cx, "sign-in-field-deploymentType-1"));
    assert!(!shown(cx, "sign-in-field-enterpriseUrl"));
    // The row keeps its Cancel beside its name, over the form.
    let form = bounds(cx, "sign-in-field-deploymentType").unwrap();
    assert!(bounds(cx, "first-run-account-github-copilot-cancel").unwrap().bottom() <= form.top());
    // The usual one is picked already.
    click(cx, "sign-in-continue");
    assert_eq!(answers(), [json!({ "deploymentType": "github.com" })]);
    click(cx, "first-run-account-github-copilot-cancel");
    // Enterprise needs its address before it goes on.
    click(cx, "first-run-account-github-copilot-act");
    click(cx, "sign-in-field-deploymentType-1");
    assert!(shown(cx, "sign-in-field-enterpriseUrl"));
    click(cx, "sign-in-continue");
    assert_eq!(answers().len(), 1);
    click(cx, "sign-in-field-enterpriseUrl");
    cx.simulate_input("company.ghe.com");
    // Back to the usual one, what was typed isn't sent.
    click(cx, "sign-in-field-deploymentType-0");
    assert!(!shown(cx, "sign-in-field-enterpriseUrl"));
    click(cx, "sign-in-field-deploymentType-1");
    click(cx, "sign-in-continue");
    assert_eq!(answers()[1..], [json!({ "deploymentType": "enterprise", "enterpriseUrl": "company.ghe.com" })]);
}
