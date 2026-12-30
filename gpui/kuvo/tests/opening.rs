//! The app's first minutes as someone meets them: the example, which holds nobody up; the plans, with
//! what goes on for each said in its own place; joining their other computers; and the app closing
//! around Chief with what he asks first. Clicks and keys go through the window. The box is the
//! stand-in: nothing real is installed, signed in to or reached. Time is the test clock's, its frames
//! delivered by hand. (Setting Kuvo up, and what's said of that, is in `launch.rs`.)

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AppContext as _, Bounds, Entity, Focusable as _, IntoElement, KeyUpEvent, Keystroke, Modifiers, ParentElement as _, Pixels, Render, Styled as _, TestAppContext, VisualTestContext, div, point, px, size,
};
use kuvo::area::Area;
use kuvo::first_jobs::FirstJobs;
use kuvo::opening::{Here, Opening, Screen, Step};
use kuvo::plan_list::sign_ins::{Now, Row};
use kuvo::settings::sign_in::POLL;
use kuvo::stand_in::bots::Free;
use kuvo::stand_in::first_run::Scenario;
use kuvo::stand_in::permissions::Permissions;
use kuvo::stand_in::settings::Ending;
use kuvo::stand_in::{HOME, Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo::yours::{self, Change, TextSize};
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

mod support;
use support::run_for;

const NOW: f64 = 1_794_650_000_000.0;
/// This computer, as a sentence says it.
const HERE: &str = kuvo::launch::HERE_IN_WORDS;

// MARK: The window

/// The opening in a window of its own, which counts how often it's drawn.
struct Alone {
    opening: Entity<Opening>,
    drawn: Rc<Cell<usize>>,
}

impl Render for Alone {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        self.drawn.set(self.drawn.get() + 1);
        div().size_full().child(self.opening.clone())
    }
}

/// A device on which nobody has used the app.
fn begin(cx: &mut TestAppContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
        yours::init(None, cx);
    });
}

/// Kuvo is being set up on this computer.
fn alone(cx: &mut TestAppContext) -> (Entity<Opening>, Rc<Cell<usize>>, &mut VisualTestContext) {
    begin(cx);
    let drawn = Rc::<Cell<usize>>::default();
    let counts = drawn.clone();
    let window = cx.add_window(move |_, cx| Alone { opening: cx.new(|cx| Opening::new(Step::Hello, false, cx)), drawn: counts });
    let opening = window.root(cx).unwrap().read_with(cx, |root, _| root.opening.clone());
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1240.), px(820.)));
    opening.update(cx, |opening, cx| opening.follow(Here::SettingUp, cx));
    cx.run_until_parked();
    (opening, drawn, cx)
}

/// A box answers: `scenario`, with nobody's first minutes had there.
fn answers(opening: &Entity<Opening>, stand_in: &StandIn, cx: &mut VisualTestContext) {
    let client = BoxClient::new(stand_in.clone());
    opening.update(cx, |opening, cx| opening.follow(Here::Up(client), cx));
    cx.run_until_parked();
}

/// Its plans, all there, with this box.
fn plans<'a>(cx: &'a mut TestAppContext, stand_in: &StandIn) -> (Entity<Opening>, &'a mut VisualTestContext) {
    let (opening, _, cx) = alone(cx);
    answers(&opening, stand_in, cx);
    press(cx, "escape");
    run_for(cx, 1.6);
    assert_eq!(step(&opening, cx), Step::Plans);
    (opening, cx)
}

/// The app on this box, whose first minutes nobody has had.
fn app<'a>(cx: &'a mut TestAppContext, stand_in: &StandIn) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    begin(cx);
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1240.), px(820.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

fn new_computer(scenario: Scenario) -> StandIn {
    StandIn::first_run(Replies::Never, NOW, scenario)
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

/// A key pressed and let go.
fn press(cx: &mut VisualTestContext, key: &'static str) {
    cx.simulate_keystrokes(key);
    cx.simulate_event(KeyUpEvent { keystroke: Keystroke::parse(key).unwrap() });
    cx.run_until_parked();
}

/// `seconds` in large steps, for a part that isn't looked at.
fn soon(cx: &mut VisualTestContext, seconds: f32) {
    for _ in 0..(seconds * 10.).round() as usize {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    }
}

/// The sign-ins' clock moves on: the box is asked how they go.
fn ask_how_it_goes(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(POLL);
    cx.run_until_parked();
}

// MARK: What's there

fn step(opening: &Entity<Opening>, cx: &mut VisualTestContext) -> Step {
    opening.read_with(cx, |opening, _| opening.step())
}

/// What Chief says over the plans, and what the way on is called.
fn says(opening: &Entity<Opening>, cx: &mut VisualTestContext) -> (String, &'static str) {
    let says = opening.read_with(cx, |opening, cx| opening.says(cx));
    (says.words, says.go)
}

/// A plan, by its tile where it has one.
fn plan(opening: &Entity<Opening>, key: &str, cx: &mut VisualTestContext) -> Row {
    let row = opening.read_with(cx, |opening, cx| {
        let sign_ins = opening.sign_ins().read(cx);
        sign_ins.tiles(cx).into_iter().find(|row| row.key == key).or_else(|| sign_ins.row_of(key, cx))
    });
    row.unwrap_or_else(|| panic!("{key}"))
}

fn now(opening: &Entity<Opening>, key: &str, cx: &mut VisualTestContext) -> Now {
    plan(opening, key, cx).now
}

/// What's said in a plan's place, under its name.
fn under(opening: &Entity<Opening>, key: &str, cx: &mut VisualTestContext) -> String {
    plan(opening, key, cx).under().to_string()
}

fn is_in(opening: &Entity<Opening>, key: &str, cx: &mut VisualTestContext) -> bool {
    matches!(now(opening, key, cx), Now::In)
}

fn over(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Entity<Opening>> {
    workspace.read_with(cx, |workspace, _| workspace.opening().cloned())
}

/// The sign-ins `account` was given up on its engine.
fn given_up(stand_in: &StandIn, account: &str) -> usize {
    let path = format!("kuvo/sign-in/action?integration={account}");
    stand_in.seen_at("POST", "kuvo/sign-in/action").into_iter().filter(|seen| seen.path.starts_with(&path) && seen.body.as_ref().is_some_and(|body| body["action"] == "cancel")).count()
}

fn installs(stand_in: &StandIn, method: &str, agent: &str) -> usize {
    stand_in.seen_at(method, &format!("kuvo/agents/api/integration/{agent}/install")).len()
}

// MARK: The example

/// What's drawn and what's done about it count the same wait: with two ways of rounding it was over
/// for one and never for the other after some answers, and the plans didn't come.
#[gpui::test]
fn the_plans_come_by_themselves_whenever_its_answered(cx: &mut TestAppContext) {
    for late in 0..8 {
        let (opening, _, cx) = alone(cx);
        soon(cx, 10.7);
        cx.executor().advance_clock(Duration::from_micros(11_100 * late));
        press(cx, "1");
        assert_eq!(step(&opening, cx), Step::Hello, "its answer is seen first");
        run_for(cx, 1.1);
        assert_eq!(step(&opening, cx), Step::Plans, "answered {late} steps late");
    }
}

#[gpui::test]
fn the_example_can_be_left_at_any_moment(cx: &mut TestAppContext) {
    for (ix, at) in [0.2, 0.9, 1.6, 2.8, 3.3, 4.5, 7.6, 10.2, 11.5].into_iter().enumerate() {
        let (opening, _, cx) = alone(cx);
        soon(cx, at);
        if ix % 2 == 0 { press(cx, "escape") } else { click(cx, "opening-skip") }
        assert_eq!(step(&opening, cx), Step::Plans, "left at {at}");
        run_for(cx, 1.4);
        assert!(shown(cx, "opening-says") && shown(cx, "opening-go") && !shown(cx, "opening-skip"), "left at {at}");
        // Return is the way on from there, whatever had the keyboard before.
        press(cx, "enter");
        assert!(opening.read_with(cx, |opening, _| opening.starting()), "left at {at}");
    }
}

#[gpui::test]
fn the_question_is_there_to_be_answered_by_key_or_click(cx: &mut TestAppContext) {
    let (opening, _, cx) = alone(cx);
    // Nothing answers it before it's asked.
    soon(cx, 9.);
    press(cx, "1");
    soon(cx, 1.8);
    assert!(shown(cx, "opening-answer-1") && shown(cx, "opening-answer-2"));
    assert_eq!(step(&opening, cx), Step::Hello);
    // It waits for its answer, however long that takes. The keyboard is at the first one.
    soon(cx, 20.);
    assert_eq!(step(&opening, cx), Step::Hello);
    press(cx, "enter");
    run_for(cx, 1.1);
    assert_eq!(step(&opening, cx), Step::Plans);

    let (opening, _, cx) = alone(cx);
    soon(cx, 10.9);
    click(cx, "opening-answer-2");
    run_for(cx, 1.1);
    assert_eq!(step(&opening, cx), Step::Plans);
}

/// The example never waits for setting up, nor does setting up wait for it.
#[gpui::test]
fn the_plans_are_there_before_the_box_is_and_say_so(cx: &mut TestAppContext) {
    let (opening, _, cx) = alone(cx);
    press(cx, "escape");
    run_for(cx, 1.6);
    // The plans Kuvo knows of, with nothing said of how they stand and nothing to press yet.
    assert_eq!(says(&opening, cx), (format!("I’m looking at what’s on {HERE}."), "Skip for Now"));
    assert!(shown(cx, "opening-plan-agent-codex-cli") && shown(cx, "opening-setup") && !shown(cx, "opening-join"));
    assert!(matches!(now_known(&opening, "agent-codex-cli", cx), Now::Unknown));
    // It answers: how each one stands, in the same place.
    let place = bounds(cx, "opening-plan-agent-codex-cli");
    answers(&opening, &new_computer(Scenario::Mixed), cx);
    run_for(cx, 0.5);
    assert_eq!(bounds(cx, "opening-plan-agent-codex-cli"), place);
    assert!(is_in(&opening, "agent-codex-cli", cx) && shown(cx, "opening-join"));
    assert_eq!(says(&opening, cx), (format!("You’re signed in to two of these on {HERE} already. Add others now, or whenever you like."), "Start"));
}

/// A plan as it's drawn, also before any list was read.
fn now_known(opening: &Entity<Opening>, key: &str, cx: &mut VisualTestContext) -> Now {
    opening.read_with(cx, |opening, cx| opening.sign_ins().read(cx).tiles(cx)).into_iter().find(|row| row.key == key).unwrap_or_else(|| panic!("{key}")).now
}

/// Standing still, it's drawn only for his eyes, and with Reduce Motion not at all.
#[gpui::test]
fn nothing_is_drawn_once_it_stands_still(cx: &mut TestAppContext) {
    let (opening, drawn, cx) = alone(cx);
    answers(&opening, &new_computer(Scenario::Mixed), cx);
    press(cx, "escape");
    run_for(cx, 16.);
    let before = drawn.get();
    run_for(cx, 30.);
    let share = (drawn.get() - before) as f32 / (30. * 60.);
    assert!(share < 0.15, "drawn in {:.0}% of the frames", share * 100.);

    cx.update(|_, cx| cx.set_reduce_motion(true));
    let (opening, drawn, cx) = alone(cx);
    answers(&opening, &new_computer(Scenario::Mixed), cx);
    // (The question too: it waits, and nothing about it moves.)
    soon(cx, 12.);
    let before = drawn.get();
    run_for(cx, 10.);
    assert_eq!(drawn.get(), before, "the question, still");
    press(cx, "escape");
    run_for(cx, 3.);
    let before = drawn.get();
    run_for(cx, 10.);
    assert_eq!(drawn.get(), before, "the plans, still");
}

/// A window that was hidden, or a computer that slept, misses nothing of it.
#[gpui::test]
fn it_goes_on_where_it_was_after_a_pause(cx: &mut TestAppContext) {
    let (opening, _, cx) = alone(cx);
    // (The three come out of the one sentence.)
    soon(cx, 5.4);
    let before = opening.read_with(cx, |opening, _| opening.t());
    cx.executor().advance_clock(Duration::from_secs(3_600));
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    let after = opening.read_with(cx, |opening, _| opening.t());
    assert!(after - before < 0.25, "{before} to {after}");
}

// MARK: The plans

/// 12-26: Grok Build and Antigravity were offered as Kuvo's own agents and again under
/// OpenCode's name.
#[gpui::test]
fn each_plan_is_there_once_with_what_runs_it(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Crowded);
    let (opening, cx) = plans(cx, &stand_in);
    let tiles: Vec<(String, String)> = opening.read_with(cx, |opening, cx| opening.sign_ins().read(cx).tiles(cx)).iter().map(|row| (row.name.to_string(), row.runs.to_string())).collect();
    let own = [("ChatGPT", "Codex"), ("Claude", "Claude Code"), ("Grok", "Grok Build"), ("Google AI", "Antigravity"), ("GitHub Copilot", "OpenCode")];
    assert_eq!(tiles.iter().take(own.len()).map(|(name, runs)| (name.as_str(), runs.as_str())).collect::<Vec<_>>(), own);
    let mut names: Vec<&String> = tiles.iter().map(|(name, _)| name).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), tiles.len(), "each once: {tiles:?}");
    // Not as plans: an account added by hand, what comes with a key alone, and what runs others.
    for key in ["agent-claude-code@w0rk1a2b", "agent-opencode-agent", "account-openai", "account-anthropic", "account-deepseek", "account-xai"] {
        assert!(!shown(cx, &format!("opening-plan-{key}")), "{key}");
    }
    // Every other provider is a few letters away, by what it's known as too.
    click(cx, "opening-others");
    cx.simulate_input("supergrok");
    cx.run_until_parked();
    assert!(shown(cx, "opening-other-account-xai") && !shown(cx, "opening-other-account-deepseek"));
}

#[gpui::test]
fn a_plan_is_signed_in_to_right_where_its_pressed(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Mixed);
    let (opening, cx) = plans(cx, &stand_in);
    click(cx, "opening-plan-agent-cursor");
    assert_eq!(stand_in.seen_at("POST", "kuvo/sign-in/start").len(), 1);
    // All that happens is in the browser: nothing opens here for it.
    assert!(!shown(cx, "opening-card"));
    assert_eq!(under(&opening, "agent-cursor", cx), "Finish in your browser");
    assert_eq!(says(&opening, cx), ("Sign in to Grok in your browser. I’ll see it here when you’re done.".into(), "Start"));
    stand_in.end_sign_ins(Ending::Complete, None);
    ask_how_it_goes(cx);
    assert!(is_in(&opening, "agent-cursor", cx));
    assert_eq!(says(&opening, cx), ("ChatGPT, Claude and Grok are ready. Add others now, or whenever you like.".into(), "Start"));
}

/// What a sign-in asks for here is beside its plan, and one alone at a time.
#[gpui::test]
fn what_a_sign_in_asks_for_opens_beside_its_plan(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Nothing);
    let (opening, cx) = plans(cx, &stand_in);
    click(cx, "opening-plan-agent-claude-code");
    // It wasn't here: installed first, then its sign-in opens by itself.
    assert_eq!(installs(&stand_in, "POST", "claude-code"), 1);
    assert_eq!(under(&opening, "agent-claude-code", cx), "Waiting for its code");
    assert!(shown(cx, "opening-card") && shown(cx, "sign-in-code"));
    // Put away, also from its field, what waits in the browser goes on, and Continue brings it back.
    press(cx, "escape");
    assert!(!shown(cx, "opening-card"));
    assert!(matches!(now(&opening, "agent-claude-code", cx), Now::Asks { .. }));
    assert_eq!(given_up(&stand_in, "claude-code"), 0);
    // Another's question takes the place beside its own plan. That one only waits here: put away, it's
    // given up.
    click(cx, "opening-plan-account-github-copilot");
    assert!(shown(cx, "opening-card") && shown(cx, "sign-in-field-deploymentType-0") && !shown(cx, "sign-in-code"));
    press(cx, "escape");
    assert!(!shown(cx, "opening-card"));
    assert!(matches!(now(&opening, "account-github-copilot", cx), Now::Out { .. }));
    click(cx, "opening-plan-agent-claude-code");
    assert!(shown(cx, "sign-in-code"));
    cx.simulate_input("a-code");
    press(cx, "enter");
    ask_how_it_goes(cx);
    assert!(is_in(&opening, "agent-claude-code", cx) && !shown(cx, "opening-card"));
}

/// A press on what a card opened from is its own: Cancel beside it gives the sign-in up, and a maker's
/// chip puts its card away again.
#[gpui::test]
fn a_card_leaves_what_it_opened_from_to_be_pressed(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Nothing);
    let (opening, cx) = plans(cx, &stand_in);
    click(cx, "opening-plan-agent-claude-code");
    assert!(shown(cx, "opening-card"));
    click(cx, "opening-plan-agent-claude-code-cancel");
    assert!(!shown(cx, "opening-card") && given_up(&stand_in, "claude-code") == 1);
    assert!(matches!(now(&opening, "agent-claude-code", cx), Now::Out { .. }));
    for chip in ["opening-maker-alibaba-coding-plan", "opening-others"] {
        click(cx, chip);
        assert!(shown(cx, "opening-card"), "{chip}");
        click(cx, chip);
        assert!(!shown(cx, "opening-card"), "{chip}");
        // Anywhere else puts it away too, and by keyboard Escape does.
        click(cx, chip);
        click(cx, "opening-says");
        assert!(!shown(cx, "opening-card"), "{chip}");
        click(cx, chip);
        press(cx, "escape");
        assert!(!shown(cx, "opening-card"), "{chip}");
    }
    // After all these clicks Return is the way on.
    click(cx, "opening-says");
    press(cx, "enter");
    assert!(opening.read_with(cx, |opening, _| opening.starting()));
}

/// One that ends beside it leaves the field another has in use, and what's typed there.
#[gpui::test]
fn a_sign_in_that_ends_leaves_the_field_another_has_in_use(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Nothing);
    let (opening, cx) = plans(cx, &stand_in);
    click(cx, "opening-plan-agent-codex-cli");
    click(cx, "opening-plan-agent-claude-code");
    cx.simulate_input("half a ");
    // (Ended by itself, not by a click: that takes the keyboard anywhere.)
    let sign_ins = opening.read_with(cx, |opening, _| opening.sign_ins().clone());
    sign_ins.update(cx, |sign_ins, cx| sign_ins.cancel("agent-codex-cli", cx));
    cx.run_until_parked();
    assert!(matches!(now(&opening, "agent-codex-cli", cx), Now::Out { .. }) && shown(cx, "sign-in-code"));
    cx.simulate_input("code");
    press(cx, "enter");
    let sent: Vec<Value> = stand_in.seen_at("POST", "kuvo/sign-in/action").into_iter().filter_map(|seen| seen.body).filter(|body| body["action"] == "complete").map(|body| body["code"].clone()).collect();
    assert_eq!(sent, [json!("half a code")]);
}

/// 12-21: starting one dropped the sign-in under way beside it.
#[gpui::test]
fn sign_ins_go_side_by_side_each_with_its_own_cancel(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Nothing);
    let (opening, cx) = plans(cx, &stand_in);
    for agent in ["codex-cli", "cursor", "antigravity"] {
        click(cx, &format!("opening-plan-agent-{agent}"));
    }
    for agent in ["codex-cli", "cursor", "antigravity"] {
        assert!(shown(cx, &format!("opening-plan-agent-{agent}-cancel")), "{agent} is still under way");
    }
    click(cx, "opening-plan-agent-cursor-cancel");
    assert_eq!((given_up(&stand_in, "codex-cli"), given_up(&stand_in, "cursor"), given_up(&stand_in, "antigravity")), (0, 1, 0));
    assert!(matches!(now(&opening, "agent-cursor", cx), Now::Out { does: Some("Sign In"), .. }));
    stand_in.end_sign_ins(Ending::Complete, None);
    ask_how_it_goes(cx);
    assert!(is_in(&opening, "agent-codex-cli", cx) && is_in(&opening, "agent-antigravity", cx) && !is_in(&opening, "agent-cursor", cx));
    assert_eq!(says(&opening, cx).0, "ChatGPT and Google AI are ready. Add others now, or whenever you like.");
}

#[gpui::test]
fn a_sign_in_that_fails_says_why_and_is_tried_again_where_it_was(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Crowded);
    let (opening, cx) = plans(cx, &stand_in);
    // Its page turns it down.
    click(cx, "opening-plan-account-poe");
    ask_how_it_goes(cx);
    let Now::Stopped { why, .. } = now(&opening, "account-poe", cx) else { panic!("it was turned down") };
    assert_eq!(under(&opening, "account-poe", cx), "Couldn’t sign in");
    let (words, go) = says(&opening, cx);
    assert!(words.starts_with(&why) && words.ends_with("so you can start without it.") && go == "Start", "{words}");
    click(cx, "opening-plan-account-poe");
    assert_eq!(stand_in.seen_at("POST", "kuvo/sign-in/start").len(), 2);
    assert!(!matches!(now(&opening, "account-poe", cx), Now::Stopped { .. }));
}

/// 12-25: two installs under way were forgotten by going to another step and back.
#[gpui::test]
fn installs_go_on_whatever_is_looked_at_and_end_in_their_sign_ins(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Nothing);
    stand_in.hold_agent_installs();
    let (opening, cx) = plans(cx, &stand_in);
    for agent in ["claude-code", "codex-cli"] {
        click(cx, &format!("opening-plan-agent-{agent}"));
        assert_eq!(under(&opening, &format!("agent-{agent}"), cx), format!("Installing {}…", if agent == "codex-cli" { "Codex" } else { "Claude Code" }));
    }
    let (words, go) = says(&opening, cx);
    assert_eq!((words.as_str(), go), ("Codex and Claude Code are on their way. Go on meanwhile: each sign-in opens by itself.", "Go On"));
    // To their other computers and back: both still at it, neither asked for again.
    click(cx, "opening-join");
    run_for(cx, 0.5);
    assert_eq!(step(&opening, cx), Step::Screen);
    press(cx, "escape");
    run_for(cx, 0.5);
    assert_eq!(step(&opening, cx), Step::Plans);
    assert!(shown(cx, "opening-plan-agent-claude-code-cancel") && shown(cx, "opening-plan-agent-codex-cli-cancel"));
    stand_in.end_agent_install("claude-code", None);
    stand_in.end_agent_install("codex-cli", Some("Couldn’t install Codex."));
    reads_again(&opening, cx);
    assert!(shown(cx, "sign-in-code"), "Claude's sign-in, by itself");
    assert!(matches!(now(&opening, "agent-codex-cli", cx), Now::Stopped { .. }));
    assert_eq!((installs(&stand_in, "POST", "claude-code"), installs(&stand_in, "POST", "codex-cli")), (1, 1));
    assert_eq!((installs(&stand_in, "DELETE", "claude-code"), installs(&stand_in, "DELETE", "codex-cli")), (0, 0));
}

/// The accounts read again, as the box's word of an install has them.
fn reads_again(opening: &Entity<Opening>, cx: &mut VisualTestContext) {
    let sign_ins = opening.read_with(cx, |opening, _| opening.sign_ins().clone());
    sign_ins.update(cx, |sign_ins, cx| sign_ins.read(cx));
    cx.run_until_parked();
}

#[gpui::test]
fn an_install_from_before_the_app_was_opened_is_found(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Nothing);
    stand_in.hold_agent_installs();
    BoxClient::new(stand_in.clone()).install_agent("claude-code").unwrap();
    let (opening, cx) = plans(cx, &stand_in);
    assert_eq!(under(&opening, "agent-claude-code", cx), "Installing Claude Code…");
    stand_in.end_agent_install("claude-code", None);
    reads_again(&opening, cx);
    assert!(shown(cx, "sign-in-code"));
    assert_eq!(installs(&stand_in, "POST", "claude-code"), 1);
}

/// 12-21: ChatGPT's button spun, then came back with nothing said.
#[gpui::test]
fn an_attempt_that_comes_to_nothing_says_why(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Nothing);
    let (opening, cx) = plans(cx, &stand_in);
    stand_in.fail_next_agent_install("Claude Code couldn’t be downloaded. Check the connection and try again.");
    click(cx, "opening-plan-agent-claude-code");
    assert_eq!(says(&opening, cx), ("Claude Code couldn’t be downloaded. Check the connection and try again.".into(), "Skip for Now"));
    // Installed, as its installer says, but still listed as not installed.
    stand_in.set_account_said("codex-cli", json!({ "state": "notInstalled", "line": "Not installed", "actions": [{ "id": "install", "label": "Install" }] }));
    click(cx, "opening-plan-agent-codex-cli");
    assert!(matches!(now(&opening, "agent-codex-cli", cx), Now::Stopped { why, .. } if why.contains("can’t find the program")));
    // Signed in, as its page says, but still listed as signed out.
    stand_in.set_account_said("cursor", json!({ "state": "signedOut", "line": "Not signed in", "actions": [{ "id": "signIn", "label": "Sign In" }] }));
    click(cx, "opening-plan-agent-cursor");
    stand_in.end_sign_ins(Ending::Complete, None);
    ask_how_it_goes(cx);
    assert!(matches!(now(&opening, "agent-cursor", cx), Now::Stopped { why, .. } if why.contains("still shows as signed out")));
}

/// Two of a sign-in's own questions: which kind of GitHub it is, a press on which is the answer, and
/// its address only where it's asked for.
#[gpui::test]
fn copilot_asks_only_what_applies(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Mixed);
    let (opening, cx) = plans(cx, &stand_in);
    let sent = || stand_in.seen_at("POST", "kuvo/sign-in/start").into_iter().filter_map(|seen| seen.body).map(|body| body["answer"].clone()).collect::<Vec<_>>();
    click(cx, "opening-plan-account-github-copilot");
    assert_eq!(under(&opening, "account-github-copilot", cx), "It asks for a little more");
    assert!(shown(cx, "sign-in-field-deploymentType-0") && !shown(cx, "sign-in-field-enterpriseUrl") && !shown(cx, "sign-in-continue"));
    click(cx, "sign-in-field-deploymentType-0");
    assert_eq!(sent(), [json!({ "deploymentType": "github.com" })]);
    assert!(shown(cx, "sign-in-user-code"));
    click(cx, "opening-plan-account-github-copilot-cancel");
    assert!(!shown(cx, "opening-card"));
    // The other one by the keyboard alone, which goes on to its address and could come back.
    click(cx, "opening-plan-account-github-copilot");
    press(cx, "down");
    press(cx, "enter");
    assert!(shown(cx, "sign-in-field-enterpriseUrl") && shown(cx, "sign-in-continue") && sent().len() == 1);
    cx.simulate_input("company");
    press(cx, "shift-tab");
    press(cx, "enter");
    press(cx, "tab");
    cx.simulate_input(".ghe.com");
    press(cx, "enter");
    assert_eq!(sent()[1..], [json!({ "deploymentType": "enterprise", "enterpriseUrl": "company.ghe.com" })]);
}

/// A plan that comes with a key is chosen by who sells it. A key that's turned down stays, saying why.
#[gpui::test]
fn a_plan_with_a_key_is_chosen_by_its_maker(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Crowded);
    let (opening, cx) = plans(cx, &stand_in);
    click(cx, "opening-maker-alibaba-coding-plan");
    assert!(shown(cx, "opening-card") && shown(cx, "sign-in-key") && shown(cx, "opening-region") && shown(cx, "opening-kind"));
    cx.simulate_input("wrong");
    press(cx, "enter");
    assert!(shown(cx, "sign-in-key") && !is_in(&opening, "account-alibaba-coding-plan", cx));
    let field = if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" };
    cx.simulate_keystrokes(field);
    cx.simulate_input("sk-made-up");
    press(cx, "enter");
    assert!(is_in(&opening, "account-alibaba-coding-plan", cx) && !shown(cx, "opening-card"));
    // It counts like any other, and its maker's chip says so.
    assert!(says(&opening, cx).0.contains("Alibaba is ready") || says(&opening, cx).0.contains("ready"), "{}", says(&opening, cx).0);
}

/// A key takes a while where what runs it is loaded first: its card put away meanwhile gives it up on
/// its computer too, by the name it was sent with, so that it isn't saved after all.
#[gpui::test]
fn a_key_given_up_while_its_added_is_given_up_on_its_computer(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    begin(cx);
    let stand_in = new_computer(Scenario::Crowded);
    // (Asked as the app asks, so that Escape comes before the answer.)
    let window = cx.add_window(|_, cx| Alone { opening: cx.new(|cx| Opening::new(Step::Plans, true, cx)), drawn: Rc::default() });
    let opening = window.root(cx).unwrap().read_with(cx, |root, _| root.opening.clone());
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1240.), px(820.)));
    answers(&opening, &stand_in, cx);
    soon(cx, 1.6);
    click(cx, "opening-maker-alibaba-coding-plan");
    cx.simulate_input("sk-made-up");
    cx.update(|window, cx| {
        for key in ["enter", "escape"] {
            window.dispatch_keystroke(Keystroke::parse(key).unwrap(), cx);
        }
    });
    let given_up = || -> Vec<String> {
        let actions = stand_in.seen_at("POST", "kuvo/sign-in/action").into_iter().filter_map(|seen| seen.body);
        actions.filter(|body| body["action"] == "cancel").map(|body| body["attempt"].as_str().expect("its name").to_owned()).collect()
    };
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while given_up().is_empty() && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    cx.run_until_parked();
    assert!(given_up().len() == 1 && given_up()[0].starts_with("key_"), "{:?}", given_up());
    assert!(!shown(cx, "opening-card") && matches!(now(&opening, "account-alibaba-coding-plan", cx), Now::Out { .. }));
}

#[gpui::test]
fn another_of_a_makers_regions_takes_the_place_of_the_first(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Crowded);
    let (opening, cx) = plans(cx, &stand_in);
    click(cx, "opening-maker-alibaba-coding-plan");
    let regions = bounds(cx, "opening-region").unwrap();
    cx.simulate_click(point(regions.right() - px(12.), regions.center().y), Modifiers::default());
    cx.run_until_parked();
    assert!(matches!(now(&opening, "account-alibaba-coding-plan", cx), Now::Out { .. }) && matches!(now(&opening, "account-alibaba-coding-plan-cn", cx), Now::Asks { .. }));
    cx.simulate_input("sk-made-up");
    press(cx, "enter");
    let sent = stand_in.seen_at("POST", "kuvo/sign-in/action");
    assert_eq!(sent.last().map(|seen| seen.path.as_str()), Some("kuvo/sign-in/action?integration=alibaba-coding-plan-cn"));
}

/// Every other provider is found and signed in to in the same place, with a way back to the list.
#[gpui::test]
fn another_provider_is_found_and_given_its_key(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Crowded);
    let (opening, cx) = plans(cx, &stand_in);
    click(cx, "opening-others");
    cx.simulate_input("openai");
    cx.run_until_parked();
    click(cx, "opening-other-account-openai");
    assert!(shown(cx, "sign-in-key"));
    click(cx, "opening-card-back");
    assert!(shown(cx, "opening-other-account-openai") && !shown(cx, "sign-in-key"));
    // By keyboard: Return takes the one the arrows are at, the first until then.
    let field = if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" };
    cx.simulate_keystrokes(field);
    cx.simulate_input("o");
    let listed: Vec<String> = opening.read_with(cx, |opening, cx| opening.list().read(cx).others_found(cx));
    let openai = listed.iter().position(|key| key == "account-openai").unwrap();
    assert!(openai > 0, "{listed:?}");
    for _ in 0..openai {
        press(cx, "down");
    }
    press(cx, "enter");
    assert!(shown(cx, "sign-in-key"));
    cx.simulate_input("sk-made-up");
    press(cx, "enter");
    assert!(is_in(&opening, "account-openai", cx));
    // From then on it has a place of its own among them.
    assert!(shown(cx, "opening-plan-account-openai"));
}

/// The keyboard alone: the arrows go round the plans that can be pressed, Return is the way on where
/// it's at none of them, and what was opened from one gives it back there.
#[gpui::test]
fn the_plans_by_keyboard(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Mixed);
    let (opening, cx) = plans(cx, &stand_in);
    let at = |cx: &mut VisualTestContext| opening.read_with(cx, |opening, cx| opening.list().read(cx).keyboard_at().map(|name| name.to_string()));
    // (Codex and Claude Code are signed in to: there's nothing to press on them.)
    press(cx, "right");
    assert_eq!(at(cx).as_deref(), Some("opening-plan-agent-cursor"));
    press(cx, "left");
    assert_eq!(at(cx).as_deref(), Some("opening-plan-agent-cursor"));
    press(cx, "enter");
    assert_eq!(stand_in.seen_at("POST", "kuvo/sign-in/start").len(), 1, "Return on a plan is that plan's");
    // Busy, its one button is Cancel, and the keyboard is at that.
    assert_eq!(under(&opening, "agent-cursor", cx), "Finish in your browser");
    press(cx, "enter");
    assert_eq!(given_up(&stand_in, "cursor"), 1);
    // A card opened from one, put away, leaves the keyboard there.
    press(cx, "right");
    press(cx, "right");
    assert_eq!(at(cx).as_deref(), Some("opening-plan-account-github-copilot"));
    press(cx, "enter");
    assert!(shown(cx, "opening-card"));
    press(cx, "escape");
    assert!(!shown(cx, "opening-card"));
    assert_eq!(at(cx).as_deref(), Some("opening-plan-account-github-copilot"));
    // One signed in to has nothing to press any more: Return is the way on.
    press(cx, "left");
    while at(cx).as_deref() != Some("opening-plan-agent-cursor") {
        press(cx, "left");
    }
    press(cx, "enter");
    stand_in.end_sign_ins(Ending::Complete, None);
    ask_how_it_goes(cx);
    assert!(is_in(&opening, "agent-cursor", cx) && at(cx).is_none() && !opening.read_with(cx, |opening, _| opening.starting()));
    press(cx, "enter");
    assert!(opening.read_with(cx, |opening, _| opening.starting()));
}

/// Only the keyboard moves from thing to thing: after a click Return is the way on, as its button says.
#[gpui::test]
fn after_a_click_return_is_the_way_on(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Mixed);
    let (opening, cx) = plans(cx, &stand_in);
    click(cx, "opening-plan-agent-cursor");
    press(cx, "enter");
    assert!(opening.read_with(cx, |opening, _| opening.starting()));
    assert_eq!(given_up(&stand_in, "cursor"), 0);
}

/// Kuvo didn't say who's signed in: why, in its words, with a way to ask again, and the way on stays.
#[gpui::test]
fn a_box_that_doesnt_say_how_the_plans_stand_says_why(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Mixed);
    stand_in.set_down(true);
    let (opening, cx) = plans(cx, &stand_in);
    let (why, go) = says(&opening, cx);
    assert!(!why.is_empty() && why != format!("I’m looking at what’s on {HERE}.") && go == "Skip for Now", "{why}");
    assert!(shown(cx, "opening-trouble") && shown(cx, "opening-go"));
    stand_in.set_down(false);
    click(cx, "opening-trouble");
    assert!(is_in(&opening, "agent-codex-cli", cx) && !shown(cx, "opening-trouble"));
}

/// A box that's still reading its providers says so in its words, is asked again a second on, then more
/// slowly up to every four seconds, and has them listed once they're read.
#[gpui::test]
fn the_plans_are_asked_for_again_while_the_providers_are_read(cx: &mut TestAppContext) {
    begin(cx);
    cx.executor().allow_parking();
    let stand_in = new_computer(Scenario::Running);
    stand_in.providers_reading(true);
    // Live: read off the window's thread, as in the app, with its timers.
    let window = cx.add_window(|_, cx| Alone { opening: cx.new(|cx| Opening::new(Step::Plans, true, cx)), drawn: Rc::default() });
    let opening = window.root(cx).unwrap().read_with(cx, |root, _| root.opening.clone());
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1240.), px(820.)));
    answers(&opening, &stand_in, cx);
    let after = |seconds: u64, cx: &mut VisualTestContext| {
        for _ in 0..seconds {
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
        }
        stand_in.seen_at("GET", "kuvo/accounts/catalog").len()
    };
    let first = after(15, cx);
    assert!(first >= 5, "asked again soon all along: {first}");
    let wall = |cx: &mut VisualTestContext| opening.read_with(cx, |opening, cx| opening.sign_ins().read(cx).tiles(cx).iter().map(|row| row.key.clone()).collect::<Vec<_>>());
    let places = wall(cx);
    assert!(matches!(now(&opening, "account-github-copilot", cx), Now::Unknown) && is_in(&opening, "agent-codex-cli", cx));
    // By now every four seconds, no slower.
    assert_eq!((after(4, cx), after(4, cx)), (first + 1, first + 2));
    stand_in.providers_reading(false);
    assert_eq!(after(4, cx), first + 3);
    assert!(is_in(&opening, "account-github-copilot", cx));
    assert_eq!(wall(cx), places, "each was in its place before");
    assert_eq!(after(10, cx), first + 3, "no more asking once they're listed");
}

/// Nobody's said to be signed out while that isn't known of all of them.
#[gpui::test]
fn chief_asks_which_plan_only_once_all_of_them_are_known(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Nothing);
    stand_in.providers_reading(true);
    let (opening, cx) = plans(cx, &stand_in);
    assert_eq!(says(&opening, cx), (format!("I’m looking at what’s on {HERE}."), "Skip for Now"));
    assert_eq!(under(&opening, "account-github-copilot", cx), "Runs in OpenCode");
    stand_in.providers_reading(false);
    opening.read_with(cx, |opening, _| opening.sign_ins().clone()).update(cx, |sign_ins, cx| sign_ins.read(cx));
    cx.run_until_parked();
    assert_eq!(says(&opening, cx).0, "Which of these do you have? Sign in to one and we can start.");
}

/// The coding agents' own server isn't running: what's still known counts.
#[gpui::test]
fn agents_that_cant_be_asked_leave_the_other_plans(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Running);
    stand_in.agents_running(false);
    let (opening, cx) = plans(cx, &stand_in);
    assert!(is_in(&opening, "account-github-copilot", cx));
    assert_eq!(says(&opening, cx).1, "Start");
}

/// Nothing to sign in to at all: a model that needs no account.
#[gpui::test]
fn a_free_model_is_a_way_on_and_can_be_given_up(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Nothing);
    stand_in.with_chief(false);
    let (workspace, cx) = app(cx, &stand_in);
    press(cx, "escape");
    run_for(cx, 1.6);
    let opening = over(&workspace, cx).unwrap();
    assert_eq!(says(&opening, cx), ("Which of these do you have? Sign in to one and we can start.".into(), "Skip for Now"));
    let hears = |cx: &mut VisualTestContext| {
        workspace.update(cx, |workspace, cx| workspace.read_bots_at_once(cx));
        run_for(cx, 0.4);
    };
    click(cx, "opening-free");
    hears(cx);
    assert_eq!(says(&opening, cx).1, "Go On");
    assert!(shown(cx, "opening-free-stop") && !shown(cx, "opening-free"));
    click(cx, "opening-free-stop");
    hears(cx);
    assert!(shown(cx, "opening-free"));
    // One that would learn from what's sent is said as such, and used only if that's wanted.
    stand_in.set_chief(|chief| chief.free = Free::Learns);
    hears(cx);
    let words = says(&opening, cx).0;
    assert!(words.contains("may learn from what you send"), "{words}");
    click(cx, "opening-free");
    hears(cx);
    assert_eq!(stand_in.seen_at("POST", "kuvo/free-model").into_iter().filter_map(|seen| seen.body).map(|body| body["learns"].clone()).collect::<Vec<_>>(), [json!(false), json!(true)]);
    assert_eq!(says(&opening, cx).1, "Start");
}

/// In a small window, and with larger text, all of it is there and the way on stays in view.
#[gpui::test]
fn small_windows_and_large_text_keep_the_way_on_in_view(cx: &mut TestAppContext) {
    for (width, height) in [(720., 480.), (960., 640.), (1240., 820.), (1728., 1080.)] {
        for text in TextSize::ALL {
            let stand_in = new_computer(Scenario::Crowded);
            let (opening, _, cx) = alone(cx);
            cx.update(|_, cx| yours::change(Change::TextSize(text), cx));
            cx.simulate_resize(size(px(width), px(height)));
            answers(&opening, &stand_in, cx);
            soon(cx, 11.4);
            let about = format!("{width}×{height}, text {text:?}");
            for button in ["opening-answer-1", "opening-answer-2", "opening-skip"] {
                let at = bounds(cx, button).unwrap_or_else(|| panic!("{button} in {about}"));
                assert!(at.left() >= px(0.) && at.right() <= px(width) && at.top() >= px(0.) && at.bottom() <= px(height), "{button} in {about}: {at:?}");
            }
            press(cx, "escape");
            run_for(cx, 1.6);
            for there in ["opening-says", "opening-go", "opening-join"] {
                let at = bounds(cx, there).unwrap_or_else(|| panic!("{there} in {about}"));
                assert!(at.left() >= px(0.) && at.right() <= px(width) && at.top() >= px(0.) && at.bottom() <= px(height), "{there} in {about}: {at:?}");
            }
        }
    }
    cx.update(|cx| yours::change(Change::TextSize(TextSize::default()), cx));
}

// MARK: Their other computers

const CODE: &str = "k7qm4txw9r2c";

/// The code's screen, with the code typed.
fn typed(opening: &Entity<Opening>, cx: &mut VisualTestContext) {
    click(cx, "opening-join");
    run_for(cx, 0.6);
    assert_eq!(step(opening, cx), Step::Screen);
    cx.simulate_input(CODE);
    cx.run_until_parked();
}

/// What the other computers answered, as the form hears it.
fn answered(opening: &Entity<Opening>, stand_in: &StandIn, state: &str, cx: &mut VisualTestContext) -> Vec<String> {
    stand_in.desktop_join_state(state);
    let form = opening.read_with(cx, |opening, _| opening.join_form().cloned()).expect("the code's screen");
    form.update(cx, |form, cx| form.hear(cx));
    run_for(cx, 0.5);
    opening.read_with(cx, |opening, _| opening.words())
}

fn asked_to_join(stand_in: &StandIn) -> Vec<Value> {
    stand_in.seen_at("POST", "kuvo/computers/join").into_iter().filter_map(|seen| seen.body).filter(|body| body["action"] == "request").collect()
}

#[gpui::test]
fn joining_goes_from_the_code_to_being_together(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Mixed);
    stand_in.set_permissions(|permissions| *permissions = Permissions { screen_recording: true, accessibility: true, full_disk_access: true, ..Permissions::nothing_allowed() });
    let (opening, cx) = plans(cx, &stand_in);
    typed(&opening, cx);
    press(cx, "enter");
    let asked = asked_to_join(&stand_in);
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0]["code"].as_str().map(|code| code.replace([' ', '-'], "").to_lowercase()).as_deref(), Some(CODE));
    // The same name and number are on the other computer.
    let words = answered(&opening, &stand_in, "waiting", cx);
    assert_eq!(words[0], "Now allow it over there.");
    assert!(shown(cx, "opening-number"));
    assert_eq!(answered(&opening, &stand_in, "approved", cx)[0], "It’s allowed.");
    assert_eq!(answered(&opening, &stand_in, "joined", cx)[0], "Your computers are together.");
    // Return is the way on, and it starts in the app.
    press(cx, "enter");
    assert!(opening.read_with(cx, |opening, _| opening.starting()));
}

/// Each way it can go wrong says so, sends nothing by itself, and has a way back to the plans, where
/// everything is as it was.
#[gpui::test]
fn a_join_that_goes_wrong_says_how_and_leads_back(cx: &mut TestAppContext) {
    for (state, title, on) in [
        ("invalid", "Join your computers.", "Ask to Join"),
        ("denied", "It wasn’t allowed.", "Enter a New Code"),
        ("expired", "That code no longer works.", "Enter a New Code"),
        ("offline", "I couldn’t check.", "Check Again"),
        ("blocked", "", ""),
    ] {
        let stand_in = new_computer(Scenario::Nothing);
        stand_in.hold_agent_installs();
        let (opening, cx) = plans(cx, &stand_in);
        click(cx, "opening-plan-agent-codex-cli");
        typed(&opening, cx);
        press(cx, "enter");
        let words = answered(&opening, &stand_in, state, cx);
        assert!(words[0].starts_with(title) && (on.is_empty() || words.iter().any(|words| words == on)), "{state}: {words:?}");
        assert_eq!(asked_to_join(&stand_in).len(), 1, "{state}");
        press(cx, "escape");
        run_for(cx, 0.6);
        assert_eq!(step(&opening, cx), Step::Plans, "{state}");
        assert!(shown(cx, "opening-plan-agent-codex-cli-cancel"), "{state}: its install went on");
    }
}

/// What macOS must allow is asked for where it's needed: once the computers are together. All of it can
/// be left for later.
#[gpui::test]
fn permissions_come_once_the_computers_are_together(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Mixed);
    stand_in.with_chief(true);
    stand_in.set_permissions(|permissions| *permissions = Permissions::nothing_allowed());
    cx.update(|cx| cx.set_global(kuvo::this_app::ThisApp("/Applications/Kuvo.app".into())));
    let (workspace, cx) = app(cx, &stand_in);
    let opening = over(&workspace, cx).unwrap();
    press(cx, "escape");
    run_for(cx, 1.6);
    // Nothing of it before.
    assert!(!shown(cx, "permissions-step"));
    typed(&opening, cx);
    press(cx, "enter");
    let words = answered(&opening, &stand_in, "joined", cx);
    assert!(words.iter().any(|words| words == "Skip for Now") && !words.iter().any(|words| words == "Go On"), "{words:?}");
    assert!(shown(cx, "permissions-step") && shown(cx, "permission-screenRecording-open"));
    // Kuvo Helper asks macOS first, told before that where this app is, so the list that opens has it.
    click(cx, "permission-screenRecording-open");
    let told: Vec<String> = stand_in.seen().into_iter().filter(|seen| seen.method == "POST" && matches!(seen.path.as_str(), "kuvo/box/app" | "kuvo/box/permissions")).map(|seen| seen.path).collect();
    assert_eq!(told, ["kuvo/box/app", "kuvo/box/permissions"]);
    assert!(shown(cx, "permission-screenRecording-waiting"));
    // Pressed again it asks and opens again; another one's button moves the waiting there.
    click(cx, "permission-screenRecording-open");
    click(cx, "permission-accessibility-open");
    let asked: Vec<Value> = stand_in.seen_at("POST", "kuvo/box/permissions").into_iter().filter_map(|seen| seen.body).map(|body| body["ask"].clone()).collect();
    assert_eq!(asked, [json!("screenRecording"), json!("screenRecording"), json!("accessibility")]);
    assert!(shown(cx, "permission-accessibility-waiting") && !shown(cx, "permission-screenRecording-waiting"));
    // Waited for a while, the box says what to do where the list doesn't have Kuvo Helper: on the row
    // that waits, and on no other.
    for (missing, there) in [("screenRecording", false), ("accessibility", true)] {
        stand_in.set_permissions(|permissions| permissions.missing = Some(missing.into()));
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert_eq!(shown(cx, "permission-accessibility-show"), there, "{missing}");
        assert!(!shown(cx, "permission-screenRecording-show"), "{missing}");
    }
    // A box from before it had its helper ask: its own line, and where the helper is to drag it from.
    stand_in.set_permissions(|permissions| (permissions.missing, permissions.before_asking) = (None, true));
    click(cx, "permission-accessibility-open");
    assert!(shown(cx, "permission-accessibility-waiting") && shown(cx, "permission-accessibility-show") && !shown(cx, "permission-screenRecording-show"));
    stand_in.set_permissions(|permissions| permissions.before_asking = false);
    // Allowed, all of it: the way on.
    stand_in.set_permissions(|permissions| (permissions.screen_recording, permissions.accessibility, permissions.full_disk_access) = (true, true, true));
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert!(shown(cx, "permission-screenRecording-allowed") && shown(cx, "opening-go-on") && !shown(cx, "opening-skip-permissions"));
    press(cx, "enter");
    run_for(cx, 1.);
    assert!(over(&workspace, cx).is_none() && shown(cx, "column-settings") && stand_in.welcomed());
    assert!(stand_in.seen_at("POST", "kuvo/box/permissions").iter().all(|seen| seen.body.as_ref().is_some_and(|body| body["later"].is_null())));
}

#[gpui::test]
fn permissions_can_be_left_for_later(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Mixed);
    stand_in.with_chief(true);
    stand_in.set_permissions(|permissions| *permissions = Permissions::nothing_allowed());
    let (workspace, cx) = app(cx, &stand_in);
    let opening = over(&workspace, cx).unwrap();
    press(cx, "escape");
    run_for(cx, 1.6);
    typed(&opening, cx);
    press(cx, "enter");
    answered(&opening, &stand_in, "joined", cx);
    click(cx, "opening-skip-permissions");
    run_for(cx, 1.);
    let later: Vec<_> = stand_in.seen_at("POST", "kuvo/box/permissions").iter().filter_map(|seen| seen.body.as_ref().map(|body| body["later"].clone())).collect();
    assert_eq!(later, [json!("screenRecording"), json!("accessibility"), json!("fullDiskAccess")]);
    assert_eq!(cx.opened_url(), None);
    assert!(over(&workspace, cx).is_none() && shown(cx, "column-settings"));
}

// MARK: The app closes around him

/// The way on pressed at the plans, and all of the closing.
fn starts(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    press(cx, "escape");
    run_for(cx, 1.6);
    let opening = over(workspace, cx).expect("the plans");
    opening.update(cx, |opening, cx| opening.start(cx));
    cx.run_until_parked();
    run_for(cx, 2.2);
}

fn chief_chat(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    workspace.read_with(cx, |workspace, _| workspace.area() == Area::Bots && workspace.bot_chat().is_some_and(|(bot, _)| bot == "bot_chief"))
}

/// What was sent to Chief, in order.
fn told_chief(stand_in: &StandIn) -> Vec<String> {
    stand_in.seen_at("POST", "kuvo/sessions/ses_chief/send").into_iter().filter_map(|seen| Some(seen.body?["words"].as_str()?.to_owned())).collect()
}

#[gpui::test]
fn the_app_closes_around_chief_with_three_first_jobs(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Mixed);
    stand_in.with_chief(true);
    let (workspace, cx) = app(cx, &stand_in);
    // Nothing of the app is there, nor does it take a key, until then.
    assert!(shown(cx, "opening") && !shown(cx, "column-settings"));
    cx.simulate_keystrokes("secondary-n");
    cx.run_until_parked();
    let greeted = || stand_in.seen_at("POST", "kuvo/bots/bot_chief/seen").len();
    assert!(shown(cx, "opening") && !stand_in.welcomed() && greeted() == 0);
    starts(&workspace, cx);
    assert!(over(&workspace, cx).is_none() && shown(cx, "column-settings"));
    assert!(chief_chat(&workspace, cx) && shown(cx, "first-jobs") && shown(cx, "composer-card"));
    assert!(stand_in.welcomed() && greeted() == 1, "his greeting is seen, and its box told once");
    let jobs = workspace.read_with(cx, |workspace, cx| workspace.first_jobs().unwrap().read(cx).jobs().to_vec());
    assert_eq!(jobs.len(), 3);
    assert!(jobs.iter().all(|job| job.agent.is_some()), "each goes to an agent that's signed in");
    // Writing goes to him at once.
    cx.simulate_input("hello");
    let field = workspace.read_with(cx, |workspace, cx| workspace.bot_chat().unwrap().1.read(cx).composer().read(cx).field().clone());
    assert_eq!(field.read_with(cx, |field, _| field.text().to_owned()), "hello");
}

/// A first job is asked in his chat, as any message is, and its card says how it goes from what the box
/// says of the session he starts for it.
#[gpui::test]
fn a_first_job_goes_to_chief_and_its_card_follows_it(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Mixed);
    stand_in.with_chief(true);
    let (workspace, cx) = app(cx, &stand_in);
    starts(&workspace, cx);
    let jobs = workspace.read_with(cx, |workspace, _| workspace.first_jobs().cloned()).unwrap();
    let job = jobs.read_with(cx, |jobs, _| jobs.jobs()[0].clone());
    click(cx, "first-job-0");
    run_for(cx, 0.6);
    let told = told_chief(&stand_in);
    assert_eq!(told, [job.message.clone().unwrap()]);
    let stands = |cx: &mut VisualTestContext| jobs.read_with(cx, |jobs, _| jobs.asked().iter().map(|asked| asked.stands().words().to_string()).collect::<Vec<_>>());
    assert_eq!(stands(cx), ["Starting"]);
    // Pressed again it isn't asked again.
    click(cx, "first-job-0");
    assert_eq!(told_chief(&stand_in).len(), 1);
    // He starts a session for it: heard from the box's list alone.
    stand_in.add_sub_session("ses_chief", "ses_job", "Check my changes", NOW + 1., json!({ "kind": "project", "project": job.project, "directory": job.project, "bot": "bot_chief", "agent": "codex", "running": true }));
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    run_for(cx, 0.6);
    assert_eq!(stands(cx), ["At work"]);
    stand_in.set_facts("ses_job", |facts| facts["running"] = json!(false));
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    run_for(cx, 0.6);
    assert_eq!(stands(cx), ["Done"]);
}

/// With nobody signed in the message waits for him on the box, and the plans open for it.
#[gpui::test]
fn a_first_job_nobody_can_do_yet_waits_and_asks_for_an_agent(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Nothing);
    stand_in.with_chief(false);
    stand_in.set_first_run(|run| run.jobs = Some(3));
    let (workspace, cx) = app(cx, &stand_in);
    starts(&workspace, cx);
    assert!(over(&workspace, cx).is_none() && shown(cx, "first-jobs") && shown(cx, "chief-needs-agent") && !shown(cx, "composer-card"));
    click(cx, "first-job-0");
    assert_eq!(told_chief(&stand_in).len(), 1);
    assert!(over(&workspace, cx).is_none(), "its words are seen going first");
    run_for(cx, 1.4);
    let opening = over(&workspace, cx).expect("the plans, over the app");
    assert!(opening.read_with(cx, |opening, _| opening.is_over_app()) && shown(cx, "opening-go"));
    // Escape gives the app back as it was.
    press(cx, "escape");
    run_for(cx, 0.6);
    assert!(over(&workspace, cx).is_none() && shown(cx, "first-jobs"));
    // Asked for from his chat, they're the same.
    click(cx, "chief-sign-in");
    run_for(cx, 0.6);
    assert!(shown(cx, "opening-plan-agent-codex-cli"));
}

/// With no project here, a folder is chosen in the system's own dialog and Chief is told of it.
#[gpui::test]
fn without_a_project_a_folder_is_chosen(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Mixed);
    stand_in.with_chief(true);
    stand_in.set_first_run(|run| run.jobs = Some(0));
    let (workspace, cx) = app(cx, &stand_in);
    starts(&workspace, cx);
    let folder = kuvo_box::place::home_folder().map_or_else(|| HOME.into(), |home| home.join("Projects/website"));
    click(cx, "first-job-0");
    assert!(told_chief(&stand_in).is_empty() && cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.directories && !options.files && !options.multiple);
        Some(vec![folder])
    });
    cx.run_until_parked();
    let told = told_chief(&stand_in);
    assert_eq!(told.len(), 1);
    let shown_as = format!("~{0}Projects{0}website", std::path::MAIN_SEPARATOR);
    assert!(told[0].contains(&shown_as) || told[0].contains("~/Projects/website"), "{told:?}");
    // The others begin a message for the person to go on with, one in place of the other.
    let written = |cx: &mut VisualTestContext| workspace.read_with(cx, |workspace, cx| workspace.bot_chat().unwrap().1.read(cx).composer().read(cx).field().read(cx).text().to_owned());
    click(cx, "first-job-1");
    let first = written(cx);
    click(cx, "first-job-2");
    let second = written(cx);
    assert!(!first.is_empty() && !second.is_empty() && first != second && !second.contains(first.trim()), "{first:?}, {second:?}");
    assert_eq!(told_chief(&stand_in).len(), 1);
}

/// With Reduce Motion one goes before the other comes: nothing closes, and nothing is there twice.
#[gpui::test]
fn with_reduce_motion_the_app_is_just_there(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_reduce_motion(true));
    let stand_in = new_computer(Scenario::Mixed);
    stand_in.with_chief(true);
    let (workspace, cx) = app(cx, &stand_in);
    press(cx, "escape");
    run_for(cx, 0.5);
    press(cx, "enter");
    run_for(cx, 0.5);
    assert!(over(&workspace, cx).is_none() && chief_chat(&workspace, cx) && shown(cx, "first-jobs"));
}

/// Chief lives on another computer, or this Kuvo is from before the first jobs: the app is there with
/// what it has.
#[gpui::test]
fn a_chief_who_isnt_here_or_cant_say_opens_the_app_all_the_same(cx: &mut TestAppContext) {
    // He doesn't come at all: a new session to write in, after a while.
    let stand_in = new_computer(Scenario::Mixed);
    let (workspace, cx) = app(cx, &stand_in);
    starts(&workspace, cx);
    run_for(cx, 0.5);
    assert!(over(&workspace, cx).is_none() && shown(cx, "column-settings") && shown(cx, "composer-card") && !shown(cx, "first-jobs"));

    let stand_in = new_computer(Scenario::Mixed);
    stand_in.with_chief(true);
    stand_in.set_first_run(|run| run.jobs = None);
    let (workspace, cx) = app(cx, &stand_in);
    starts(&workspace, cx);
    assert!(over(&workspace, cx).is_none() && chief_chat(&workspace, cx) && shown(cx, "first-jobs") && !shown(cx, "first-job-0"));
}

/// Still being made, he's waited for behind the plans, whose way on says so; and not for ever.
#[gpui::test]
fn a_chief_whos_still_being_made_is_waited_for(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Mixed);
    stand_in.chief_coming();
    let (workspace, cx) = app(cx, &stand_in);
    starts(&workspace, cx);
    assert!(over(&workspace, cx).is_some() && !shown(cx, "column-settings"));
    stand_in.with_chief(true);
    workspace.update(cx, |workspace, cx| workspace.read_bots_at_once(cx));
    run_for(cx, 2.4);
    assert!(over(&workspace, cx).is_none() && chief_chat(&workspace, cx) && shown(cx, "first-jobs"));

    let stand_in = new_computer(Scenario::Mixed);
    stand_in.chief_coming();
    let (workspace, cx) = app(cx, &stand_in);
    starts(&workspace, cx);
    cx.executor().advance_clock(Duration::from_secs(10));
    run_for(cx, 0.6);
    assert!(over(&workspace, cx).is_none() && shown(cx, "column-settings") && shown(cx, "composer-card"));
}

/// What was asked for on the way goes on in the app, whose sidebar says so while it does.
#[gpui::test]
fn what_is_on_its_way_goes_on_in_the_app(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Nothing);
    stand_in.with_chief(false);
    stand_in.hold_agent_installs();
    let (workspace, cx) = app(cx, &stand_in);
    press(cx, "escape");
    run_for(cx, 1.6);
    click(cx, "opening-plan-agent-codex-cli");
    let opening = over(&workspace, cx).unwrap();
    assert_eq!(says(&opening, cx).1, "Go On");
    press(cx, "enter");
    run_for(cx, 2.2);
    assert!(over(&workspace, cx).is_none() && shown(cx, "column-coming"));
    assert_eq!((installs(&stand_in, "POST", "codex-cli"), installs(&stand_in, "DELETE", "codex-cli")), (1, 0));
    // A press on it opens the plans, which say how it goes.
    click(cx, "column-coming");
    run_for(cx, 0.6);
    let opening = over(&workspace, cx).expect("the plans");
    assert_eq!(under(&opening, "agent-codex-cli", cx), "Installing Codex…");
    click(cx, "opening-plan-agent-codex-cli-cancel");
    click(cx, "opening-go");
    run_for(cx, 0.6);
    assert!(over(&workspace, cx).is_none() && !shown(cx, "column-coming"));
    assert_eq!(installs(&stand_in, "DELETE", "codex-cli"), 1);
}

/// An agent on its way does the first jobs once it's there: they're asked for again as his box says
/// who comes, with the plans still open too.
#[gpui::test]
fn the_first_jobs_go_to_the_agent_on_its_way(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Nothing);
    stand_in.with_chief(false);
    stand_in.set_first_run(|run| run.jobs = Some(3));
    stand_in.hold_agent_installs();
    let (workspace, cx) = app(cx, &stand_in);
    press(cx, "escape");
    run_for(cx, 1.6);
    let opening = over(&workspace, cx).unwrap();
    let who = |jobs: &Entity<FirstJobs>, cx: &mut VisualTestContext| {
        jobs.read_with(cx, |jobs, _| (jobs.line().to_string().rsplit_once(". ").unwrap().1.to_owned(), jobs.jobs().iter().map(|job| job.agent.clone()).collect::<Vec<_>>()))
    };
    let jobs = opening.read_with(cx, |opening, _| opening.jobs().cloned()).unwrap();
    let nobody = ("Pick one, and I’ll ask which agent should do it.".to_owned(), vec![None; 3]);
    let codex = ("These only read, nothing is changed.".to_owned(), vec![Some("codex-cli".to_owned()); 3]);
    assert_eq!(who(&jobs, cx), nobody);
    // Its box says who comes a moment after it's pressed.
    let comes = |name: Option<&str>, cx: &mut VisualTestContext| {
        stand_in.set_chief(|chief| chief.comes = name.map(str::to_owned));
        workspace.update(cx, |workspace, cx| workspace.read_bots_at_once(cx));
        cx.run_until_parked();
    };
    click(cx, "opening-plan-agent-codex-cli");
    comes(Some("Codex"), cx);
    assert_eq!(who(&jobs, cx), codex);
    press(cx, "enter");
    run_for(cx, 2.2);
    assert!(over(&workspace, cx).is_none() && shown(cx, "first-jobs"));
    assert_eq!(who(&jobs, cx), codex);
    // Given up again.
    click(cx, "column-coming");
    run_for(cx, 0.6);
    click(cx, "opening-plan-agent-codex-cli-cancel");
    comes(None, cx);
    assert_eq!(who(&jobs, cx), nobody);
}

/// What's said over the app covers it: the page under it follows nothing until its way on is pressed.
#[gpui::test]
fn the_page_under_what_is_said_follows_nothing_until_its_left(cx: &mut TestAppContext) {
    begin(cx);
    cx.executor().allow_parking();
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.library_sample(true);
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1240.), px(820.)));
    workspace.update_in(cx, |workspace, window, cx| {
        yours::change(Change::Welcomed, cx);
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.show_area(Area::Library, window, cx);
    });
    // (It's followed on a thread of its own.)
    let follows = |wanted: bool, cx: &mut VisualTestContext| {
        for _ in 0..2_000 {
            run_for(cx, 0.02);
            if stand_in.follows_library() == wanted {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the library is followed: {}", !wanted);
    };
    follows(true, cx);
    workspace.update(cx, |workspace, cx| {
        let opening = cx.new(|cx| Opening::new(Step::Hello, false, cx));
        opening.update(cx, |opening, cx| opening.follow(Here::Says(Screen::Left("This Mac has two setups of Kuvo.".into())), cx));
        workspace.take_opening(opening, cx);
    });
    follows(false, cx);
    click(cx, "opening-go-on");
    run_for(cx, 0.6);
    assert!(over(&workspace, cx).is_none());
    follows(true, cx);
}

/// A box that turns out older halfway: the app's own word for it is what shows, and once it has updated
/// the first minutes go on where they were.
#[gpui::test]
fn a_box_held_for_its_update_halfway_comes_back_to_where_it_was(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Mixed);
    stand_in.with_chief(true);
    let (workspace, cx) = app(cx, &stand_in);
    press(cx, "escape");
    run_for(cx, 1.6);
    stand_in.set_older(true);
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    run_for(cx, 0.6);
    assert!(over(&workspace, cx).is_none() && shown(cx, "update-chip") && !stand_in.welcomed());
    stand_in.set_older(false);
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    run_for(cx, 0.6);
    let opening = over(&workspace, cx).expect("the plans again");
    assert_eq!(step(&opening, cx), Step::Plans);
}

/// All of it without a pointer, from the window's first frame to a first job.
#[gpui::test]
fn from_the_first_frame_to_a_first_job_by_keyboard(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Mixed);
    stand_in.with_chief(true);
    let (workspace, cx) = app(cx, &stand_in);
    soon(cx, 11.);
    press(cx, "enter");
    run_for(cx, 2.6);
    let opening = over(&workspace, cx).unwrap();
    assert_eq!(step(&opening, cx), Step::Plans);
    press(cx, "enter");
    run_for(cx, 2.2);
    assert!(over(&workspace, cx).is_none() && shown(cx, "first-jobs"));
    // (His chat has the keyboard; the jobs are before its writing field.)
    for _ in 0..12 {
        if workspace.update_in(cx, |workspace, window, cx| workspace.first_jobs().unwrap().read(cx).keyboard_at(window)).is_some() {
            break;
        }
        press(cx, "shift-tab");
    }
    press(cx, "enter");
    run_for(cx, 0.4);
    assert_eq!(told_chief(&stand_in).len(), 1);
}

// MARK: Before the box has said whether they were had

/// The window of a box that isn't reached yet, with nothing of an installer's over it.
fn awaiting<'a>(cx: &'a mut TestAppContext, stand_in: &StandIn) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    begin(cx);
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1240.), px(820.)));
    workspace.update(cx, |workspace, cx| workspace.await_box(cx));
    cx.run_until_parked();
    assert!(shown(cx, "window-waiting") && !shown(cx, "column-settings") && !shown(cx, "opening"));
    (workspace, cx)
}

fn reached(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
}

/// The window waits rather than show the app and take it away again.
#[gpui::test]
fn until_the_box_has_said_the_window_waits(cx: &mut TestAppContext) {
    let (workspace, cx) = awaiting(cx, &new_computer(Scenario::Nothing));
    // It can't be reached: said, still without the app.
    workspace.update(cx, |workspace, cx| workspace.connected(Err(kuvo_box::Error::NotRunning("Kuvo isn’t answering on this Mac.".into())), cx));
    cx.run_until_parked();
    assert!(shown(cx, "window-waiting-why") && !shown(cx, "column-settings") && !shown(cx, "opening"));
    reached(&workspace, cx);
    assert!(shown(cx, "opening") && !shown(cx, "window-waiting") && !shown(cx, "column-settings"));

    // Reached, but it couldn't say: why, in its words, until it can.
    let stand_in = new_computer(Scenario::Running);
    stand_in.set_first_run(|run| run.setup_fails = true);
    let (workspace, cx) = awaiting(cx, &stand_in);
    reached(&workspace, cx);
    assert!(shown(cx, "window-waiting-why") && !shown(cx, "column-settings") && !shown(cx, "opening"));
    stand_in.set_first_run(|run| run.setup_fails = false);
    reached(&workspace, cx);
    assert!(shown(cx, "opening") && !shown(cx, "window-waiting"));
}

#[gpui::test]
fn a_box_they_were_had_with_opens_the_app(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = awaiting(cx, &stand_in);
    reached(&workspace, cx);
    assert!(over(&workspace, cx).is_none() && shown(cx, "column-settings") && !shown(cx, "window-waiting"));
    assert!(stand_in.seen_at("POST", "kuvo/setup/welcomed").is_empty());

    // Held for its update it can't say: the window's own word for that, not a hello.
    let (workspace, cx) = awaiting(cx, &StandIn::held_older(Replies::Never));
    reached(&workspace, cx);
    assert!(shown(cx, "update-chip") && !shown(cx, "window-waiting") && !shown(cx, "opening"));
}

/// This device remembers them by itself: its box isn't even asked.
#[gpui::test]
fn they_are_had_once_on_a_device(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join(yours::FILE);
    let stand_in = new_computer(Scenario::Nothing);
    begin(cx);
    cx.update(|cx| {
        yours::init(Some(file.clone()), cx);
        yours::change(Change::Welcomed, cx);
        yours::init(Some(file), cx);
    });
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    reached(&workspace, cx);
    assert!(over(&workspace, cx).is_none() && shown(cx, "column-settings"));
    assert!(stand_in.seen_at("GET", "kuvo/setup/welcomed").is_empty());
}

/// Its field takes what's typed: a click in it doesn't give the keyboard back to the screen.
#[gpui::test]
fn the_codes_field_keeps_the_keyboard(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Mixed);
    let (opening, cx) = plans(cx, &stand_in);
    click(cx, "opening-join");
    run_for(cx, 0.6);
    let field = opening.read_with(cx, |opening, cx| opening.join_form().unwrap().read(cx).field().clone());
    let at = bounds(cx, "opening-note").unwrap();
    cx.simulate_input("k7qm");
    cx.simulate_click(point(at.center().x, at.top() - px(20.)), Modifiers::default());
    cx.simulate_input("4txw");
    cx.run_until_parked();
    let written: String = field.read_with(cx, |field, _| field.text().chars().filter(char::is_ascii_alphanumeric).collect());
    assert_eq!(written.to_lowercase(), "k7qm4txw");
    assert!(cx.update(|window, cx| field.focus_handle(cx).is_focused(window)));
}

// MARK: The keyboard, whatever's there

/// With nobody signed in there's nothing to write in: the app's keys work all the same, and what's
/// typed goes to the writing field once there's one.
#[gpui::test]
fn with_nobody_signed_in_the_apps_keys_work(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Nothing);
    stand_in.with_chief(false);
    let (workspace, cx) = app(cx, &stand_in);
    starts(&workspace, cx);
    assert!(over(&workspace, cx).is_none() && shown(cx, "chief-needs-agent") && !shown(cx, "composer-card"));
    cx.simulate_keystrokes("secondary-n");
    cx.run_until_parked();
    assert!(!chief_chat(&workspace, cx), "a new session");
    cx.dispatch_action(kuvo::area::ShowBots);
    cx.run_until_parked();
    assert!(chief_chat(&workspace, cx) && shown(cx, "chief-needs-agent"));
    stand_in.set_chief(|chief| chief.signed_in = true);
    workspace.update(cx, |workspace, cx| workspace.read_bots_at_once(cx));
    run_for(cx, 0.3);
    assert!(shown(cx, "composer-card"));
    cx.simulate_input("hello");
    let written = workspace.read_with(cx, |workspace, cx| workspace.bot_chat().unwrap().1.read(cx).composer().read(cx).field().read(cx).text().to_owned());
    assert_eq!(written, "hello");
}

/// The plans over the app have the keys: none of its shortcuts act on what they cover, and Tab stays
/// in them.
#[gpui::test]
fn the_plans_over_the_app_keep_the_keys(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Nothing);
    stand_in.with_chief(false);
    let (workspace, cx) = app(cx, &stand_in);
    starts(&workspace, cx);
    click(cx, "chief-sign-in");
    run_for(cx, 0.6);
    let opening = over(&workspace, cx).expect("the plans");
    assert!(shown(cx, "opening-go") && !shown(cx, "opening-join"), "from the app, joining others is in Settings");
    for keys in ["secondary-n", "secondary-,", "ctrl-2", "secondary-backspace", "secondary-b"] {
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
        assert!(chief_chat(&workspace, cx) && over(&workspace, cx).is_some() && shown(cx, "column-settings"), "{keys}");
    }
    for at in 0..40 {
        press(cx, "tab");
        assert!(cx.update(|window, cx| opening.focus_handle(cx).contains_focused(window, cx)), "Tab {at}");
    }
    press(cx, "escape");
    run_for(cx, 0.6);
    assert!(over(&workspace, cx).is_none());
    cx.simulate_keystrokes("secondary-n");
    cx.run_until_parked();
    assert!(!chief_chat(&workspace, cx));
}

/// What a sign-in asks for waits for the plans: on the code's screen what's typed is the code.
#[gpui::test]
fn a_question_that_comes_on_the_codes_screen_waits_for_the_plans(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Nothing);
    stand_in.hold_agent_installs();
    let (opening, cx) = plans(cx, &stand_in);
    click(cx, "opening-plan-agent-claude-code");
    click(cx, "opening-join");
    run_for(cx, 0.6);
    cx.simulate_input("k7qm");
    stand_in.end_agent_install("claude-code", None);
    reads_again(&opening, cx);
    cx.simulate_input("4txw");
    cx.run_until_parked();
    let written: String = opening.read_with(cx, |opening, cx| opening.join_form().unwrap().read(cx).field().read(cx).text().chars().filter(char::is_ascii_alphanumeric).collect());
    assert_eq!(written.to_lowercase(), "k7qm4txw");
    press(cx, "escape");
    run_for(cx, 0.6);
    assert_eq!(step(&opening, cx), Step::Plans);
    assert!(shown(cx, "sign-in-code") && given_up(&stand_in, "claude-code") == 0);
}

/// Return is the way on at the plans, not past what a card there asks.
#[gpui::test]
fn return_isnt_the_way_on_while_something_is_asked(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Mixed);
    let (opening, cx) = plans(cx, &stand_in);
    click(cx, "opening-plan-account-github-copilot");
    assert!(shown(cx, "opening-card"));
    press(cx, "enter");
    assert!(!opening.read_with(cx, |opening, _| opening.starting()));
    press(cx, "escape");
    click(cx, "opening-says");
    press(cx, "enter");
    assert!(opening.read_with(cx, |opening, _| opening.starting()));
}

// MARK: What changed meanwhile

/// The plans opened again say who was signed in to since, wherever that was done.
#[gpui::test]
fn the_plans_opened_again_say_what_was_signed_in_to_since(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Nothing);
    stand_in.with_chief(false);
    stand_in.hold_agent_installs();
    let (workspace, cx) = app(cx, &stand_in);
    press(cx, "escape");
    run_for(cx, 1.6);
    click(cx, "opening-plan-agent-codex-cli");
    press(cx, "enter");
    run_for(cx, 2.2);
    stand_in.set_account_said("claude-code", json!({ "state": "signedIn", "line": "Signed in", "actions": [] }));
    click(cx, "column-coming");
    run_for(cx, 0.6);
    let opening = over(&workspace, cx).expect("the plans");
    assert!(is_in(&opening, "agent-claude-code", cx));
    assert_eq!(under(&opening, "agent-codex-cli", cx), "Installing Codex…");
}

/// One that's together with others already, or that its box says can't, isn't asked to join any.
#[gpui::test]
fn a_computer_that_cant_join_others_isnt_asked_to(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Mixed);
    stand_in.desktop_join_state("blocked");
    let (_, cx) = plans(cx, &stand_in);
    assert!(shown(cx, "opening-go") && !shown(cx, "opening-join"));
}

/// While its box can't say yet, it's asked again.
#[gpui::test]
fn joining_others_is_offered_once_the_box_can_say(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Mixed);
    stand_in.desktop_join_state("not said");
    let (opening, cx) = plans(cx, &stand_in);
    assert!(!shown(cx, "opening-join"));
    stand_in.desktop_join_state("ready");
    reads_again(&opening, cx);
    assert!(shown(cx, "opening-join"));
}

/// A free model and a plan OpenCode runs wait for the same install: given up for the plan, it goes on.
#[gpui::test]
fn an_install_the_free_model_waits_for_goes_on(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Nothing);
    stand_in.with_chief(false);
    stand_in.hold_agent_installs();
    let (workspace, cx) = app(cx, &stand_in);
    press(cx, "escape");
    run_for(cx, 1.6);
    let opening = over(&workspace, cx).unwrap();
    click(cx, "opening-free");
    BoxClient::new(stand_in.clone()).install_agent("opencode-agent").unwrap();
    workspace.update(cx, |workspace, cx| workspace.read_bots_at_once(cx));
    reads_again(&opening, cx);
    assert!(shown(cx, "opening-free-stop"));
    click(cx, "opening-plan-account-github-copilot");
    assert_eq!(under(&opening, "account-github-copilot", cx), "Installing OpenCode…");
    click(cx, "opening-plan-account-github-copilot-cancel");
    assert!(matches!(now(&opening, "account-github-copilot", cx), Now::Out { .. }));
    assert_eq!(installs(&stand_in, "DELETE", "opencode-agent"), 0);
}

/// The way on pressed while Kuvo is still set up doesn't pass what's then said of it.
#[gpui::test]
fn what_is_said_once_its_set_up_is_there_to_read(cx: &mut TestAppContext) {
    let (opening, _, cx) = alone(cx);
    press(cx, "escape");
    run_for(cx, 1.6);
    press(cx, "enter");
    let starting = |cx: &mut VisualTestContext| opening.read_with(cx, |opening, _| opening.starting());
    assert!(starting(cx));
    opening.update(cx, |opening, cx| opening.follow(Here::Says(Screen::Left("They’re in another folder.".into())), cx));
    run_for(cx, 0.5);
    assert!(step(&opening, cx) == Step::Screen && !starting(cx));
    press(cx, "enter");
    run_for(cx, 0.5);
    assert!(step(&opening, cx) == Step::Plans && !starting(cx));
}

/// Something else comes in his chat's place just as the app closes around him: it's there all the same.
#[gpui::test]
fn the_app_is_there_where_his_chat_never_shows(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Mixed);
    stand_in.with_chief(true);
    let (workspace, cx) = app(cx, &stand_in);
    press(cx, "escape");
    run_for(cx, 1.6);
    let opening = over(&workspace, cx).unwrap();
    opening.update(cx, |opening, cx| opening.start(cx));
    workspace.update_in(cx, |workspace, window, cx| {
        opening.update(cx, |opening, _| assert!(opening.starting()));
        workspace.show_area(Area::Queue, window, cx);
    });
    run_for(cx, 3.);
    assert!(over(&workspace, cx).is_none() && shown(cx, "column-settings"));
}

// MARK: The first jobs, once more

/// A folder picked after going elsewhere is still for Chief to be told, once, however often its card
/// was pressed.
#[gpui::test]
fn a_folder_picked_after_going_elsewhere_is_for_chief(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Mixed);
    stand_in.with_chief(true);
    stand_in.set_first_run(|run| run.jobs = Some(0));
    let (workspace, cx) = app(cx, &stand_in);
    starts(&workspace, cx);
    click(cx, "first-job-0");
    click(cx, "first-job-0");
    cx.dispatch_action(kuvo::area::ShowSessions);
    cx.run_until_parked();
    assert!(!chief_chat(&workspace, cx) && cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| Some(vec!["/Users/sam/Projects/website".into()]));
    cx.run_until_parked();
    assert!(!cx.did_prompt_for_paths(), "one dialog");
    assert_eq!(told_chief(&stand_in).len(), 1);
    assert!(!chief_chat(&workspace, cx), "you stay where you went");
}

/// One whose message is taken back before it went can be asked for again.
#[gpui::test]
fn a_first_job_taken_back_can_be_asked_for_again(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Nothing);
    stand_in.with_chief(false);
    stand_in.set_first_run(|run| run.jobs = Some(3));
    let (workspace, cx) = app(cx, &stand_in);
    starts(&workspace, cx);
    let jobs = workspace.read_with(cx, |workspace, _| workspace.first_jobs().cloned()).unwrap();
    let asked = |cx: &mut VisualTestContext| jobs.read_with(cx, |jobs, _| jobs.asked().iter().map(|asked| asked.stands().words().to_string()).collect::<Vec<_>>());
    click(cx, "first-job-0");
    assert_eq!(asked(cx), ["Waits for an agent"]);
    // The plans open for it: left as they are.
    run_for(cx, 1.4);
    press(cx, "escape");
    run_for(cx, 0.6);
    workspace.update(cx, |workspace, cx| workspace.read_open_at_once("ses_chief", cx));
    run_for(cx, 0.3);
    let message = stand_in.queue_of("ses_chief").last().and_then(|item| item["id"].as_str().map(str::to_owned)).expect("it waits on the box");
    assert!(!shown(cx, &format!("edit-waiting-{message}")), "there's nothing to edit it in");
    click(cx, &format!("remove-waiting-{message}"));
    run_for(cx, 0.6);
    assert!(asked(cx).is_empty() && stand_in.queue_of("ses_chief").is_empty());
    click(cx, "first-job-0");
    assert_eq!((told_chief(&stand_in).len(), asked(cx).len()), (2, 1));
}

/// Two jobs in one project are each what Chief started for them.
#[gpui::test]
fn two_jobs_in_a_project_each_follow_their_own_session(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Mixed);
    stand_in.with_chief(true);
    let (workspace, cx) = app(cx, &stand_in);
    starts(&workspace, cx);
    let jobs = workspace.read_with(cx, |workspace, _| workspace.first_jobs().cloned()).unwrap();
    let project = "/Users/sam/Projects/payments-api";
    jobs.update(cx, |jobs, cx| {
        let ids: Vec<String> = jobs.jobs().iter().map(|job| job.id.clone()).collect();
        jobs.begin(&ids[0], Some(project.into()), "msg_one", cx);
        jobs.begin(&ids[1], Some(project.into()), "msg_two", cx);
    });
    let stands = |cx: &mut VisualTestContext| jobs.read_with(cx, |jobs, _| jobs.asked().iter().map(|asked| asked.stands().words().to_string()).collect::<Vec<_>>());
    let starts = |id: &str, at: f64, running: bool, cx: &mut VisualTestContext| {
        stand_in.add_sub_session("ses_chief", id, "A job", at, json!({ "kind": "project", "project": project, "directory": project, "bot": "bot_chief", "agent": "codex", "running": running }));
        workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
        run_for(cx, 0.4);
    };
    starts("ses_one", NOW + 1., false, cx);
    assert_eq!(stands(cx), ["Done", "Starting"]);
    starts("ses_two", NOW + 2., true, cx);
    assert_eq!(stands(cx), ["Done", "At work"]);
}

#[gpui::test]
fn back_withdraws_a_join_while_the_other_computer_is_deciding(cx: &mut TestAppContext) {
    let stand_in = new_computer(Scenario::Nothing);
    let (opening, cx) = plans(cx, &stand_in);
    typed(&opening, cx);
    press(cx, "enter");
    answered(&opening, &stand_in, "waiting", cx);
    press(cx, "escape");
    run_for(cx, 0.6);
    assert_eq!(step(&opening, cx), Step::Plans);
    assert!(stand_in.seen_at("POST", "kuvo/computers/join").iter()
        .any(|seen| seen.body.as_ref().is_some_and(|body| body["action"] == "withdraw")));
}
