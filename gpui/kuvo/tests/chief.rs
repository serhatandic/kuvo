//! Chief, the setup's main bot, as a new user meets it, against the stand-in box (nothing real is
//! reached, no key is real): the first run lands in its conversation; its greeting is a message of
//! its own with no avatar or name header, in the composer's column, with the getting-started
//! checklist right under it; before any coding agent is signed
//! in, the sign-in has the composer's place; once one is, starters; each step's mark follows what
//! the box says (to do, under way, done), "Ready to go" once the steps the setup needs are done;
//! × puts it away for good (told once); it's pinned first in Bots as Main; ⌃1 and ⇧⌘C open
//! it; its title is just its name. Everything drawn is the box's (`primaryBot`, `primaryGuide`):
//! the stand-in says it as a box does. Clicks and keys go through the window.

use gpui::{Bounds, Entity, Focusable, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::stand_in::first_run::Scenario;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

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
    cx.simulate_resize(size(px(1280.), px(1200.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        // (As the app opens it: the keyboard is in the window.)
        window.focus(&workspace.focus_handle(cx), cx);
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

/// The bot whose conversation Bots shows now.
fn chat(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, _| workspace.bot_chat().map(|(bot, _)| bot.to_owned()))
}

/// The bodies sent to `route`, in order.
fn bodies(stand_in: &StandIn, method: &str, route: &str) -> Vec<Value> {
    stand_in.seen_at(method, route).into_iter().map(|seen| seen.body.unwrap_or(Value::Null)).collect()
}

/// The box's bots read again, as Bots does as it comes on screen.
fn read_bots(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    let view = workspace.read_with(cx, |workspace, _| workspace.area_view(Area::Bots).cloned()).expect("Bots");
    view.update(cx, |view, cx| view.shown(cx));
    cx.run_until_parked();
}

/// A sample box with Chief made on it, as a fresh setup makes it.
fn with_chief(signed_in: bool) -> StandIn {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.with_chief(signed_in);
    stand_in
}

/// Each checklist step's mark, as drawn: to do, under way or done, in order.
fn marks(cx: &mut VisualTestContext) -> Vec<&'static str> {
    (0..4).map(|n| ["toDo", "underWay", "done"].into_iter().find(|state| shown(cx, &format!("chief-checklist-item-{n}-{state}"))).unwrap_or("none")).collect()
}

#[gpui::test]
fn the_first_run_lands_in_chiefs_conversation_without_a_folder_step(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Running);
    stand_in.with_chief(true);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "first-run-next");
    assert!(stand_in.welcomed());
    assert!(!shown(cx, "first-run-card"));
    assert!(stand_in.seen_at("GET", "kuvo/folders/suggested").is_empty());
    // Not an empty landing view: Chief's greeting without an avatar or name header, its words in
    // the composer's column, the checklist right under it, and what you might ask it first.
    assert_eq!(chat(&workspace, cx).as_deref(), Some("bot_chief"));
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Bots);
    assert!(!shown(cx, "chief-greeting-head"));
    let words = bounds(cx, "words-msg_chief").expect("Chief's greeting words");
    let composer = bounds(cx, "composer-card").expect("the composer");
    let inset = bounds(cx, "face-msg_chief").expect("Chief's face").size.width + px(10.);
    assert_eq!((words.left(), words.right()), (composer.left() + inset, composer.right()), "Chief's words stand beside its face, in the composer's column");
    let checklist = bounds(cx, "chief-checklist").expect("the checklist");
    assert_eq!(checklist.left(), words.left(), "the checklist is in line with them");
    assert!(words.bottom() <= checklist.top(), "the checklist sits under the greeting");
    assert!(shown(cx, "chief-starters") && shown(cx, "composer-card"));
    assert!(!shown(cx, "chief-sign-in"));
    // Its title is just its name, and where it runs, with more than one computer: what it's for is
    // on its page.
    let title = workspace.read_with(cx, |workspace, cx| workspace.title(cx));
    assert_eq!(title, (Some("Chief".into()), Some("This Mac".into())));
}

/// The first run had on a box whose Chief is still being made: the window waits for it.
fn awaiting_chief(cx: &mut TestAppContext) -> (StandIn, Entity<Workspace>, &mut VisualTestContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    stand_in.chief_coming();
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "first-run-next");
    assert!(shown(cx, "awaiting-chief") && !shown(cx, "composer-card"), "no empty view first");
    assert!(shown(cx, "column-settings"), "the window is there around it");
    assert!(!shown(cx, "bots-none"), "nor does the list say there are none");
    (stand_in, workspace, cx)
}

#[gpui::test]
fn a_chief_still_being_made_is_awaited_without_an_empty_view_first(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = awaiting_chief(cx);
    // Read again without it, and typed into: still the same.
    read_bots(&workspace, cx);
    cx.simulate_input("hello");
    assert!(shown(cx, "awaiting-chief"));
    stand_in.with_chief(false);
    read_bots(&workspace, cx);
    assert_eq!(chat(&workspace, cx).as_deref(), Some("bot_chief"));
    assert!(!shown(cx, "awaiting-chief") && shown(cx, "chief-sign-in"));
    // It's where the window starts: there's nothing before it to go back to.
    cx.simulate_keystrokes("cmd-[");
    cx.run_until_parked();
    assert_eq!(chat(&workspace, cx).as_deref(), Some("bot_chief"));
}

#[gpui::test]
fn a_chief_that_does_not_come_leaves_a_new_session_to_start(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = awaiting_chief(cx);
    cx.executor().advance_clock(std::time::Duration::from_secs(11));
    cx.run_until_parked();
    assert!(!shown(cx, "awaiting-chief") && shown(cx, "composer-card"));
    let landing = workspace.read_with(cx, |workspace, _| workspace.landing().clone());
    cx.simulate_input("Look at the login page");
    assert_eq!(landing.read_with(cx, |composer, cx| composer.field().read(cx).text().to_owned()), "Look at the login page");
    // Made after all, it's in the list, and takes nothing from what's being written.
    stand_in.with_chief(true);
    read_bots(&workspace, cx);
    assert!(shown(cx, "pin-bot_chief"));
    assert_eq!(chat(&workspace, cx), None);
}

#[gpui::test]
fn a_setup_without_a_chief_opens_a_new_session_at_once(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::first_run(Replies::Never, NOW, Scenario::Nothing));
    click(cx, "first-run-next");
    assert!(!shown(cx, "awaiting-chief") && shown(cx, "composer-card") && shown(cx, "bots-none"));
    assert_eq!(chat(&workspace, cx), None);
}

#[gpui::test]
fn going_elsewhere_while_chief_is_awaited_stays_there(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = awaiting_chief(cx);
    cx.simulate_keystrokes("cmd-n");
    cx.run_until_parked();
    assert!(!shown(cx, "awaiting-chief") && shown(cx, "composer-card"), "a new session was asked for");
    stand_in.with_chief(true);
    read_bots(&workspace, cx);
    assert_eq!(chat(&workspace, cx), None);
}

#[gpui::test]
fn skipping_sign_in_opens_chief_without_a_project(cx: &mut TestAppContext) {
    let stand_in = StandIn::first_run(Replies::Never, NOW, Scenario::Nothing);
    stand_in.with_chief(false);
    let (workspace, cx) = open(cx, stand_in.clone());
    click(cx, "first-run-next");
    assert!(stand_in.welcomed());
    assert_eq!(chat(&workspace, cx).as_deref(), Some("bot_chief"));
    assert!(shown(cx, "chief-sign-in") && shown(cx, "column-settings"));
    assert!(stand_in.seen_at("POST", "kuvo/sessions").is_empty());
}

#[gpui::test]
fn chief_lines_up_like_any_bot_conversation(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, with_chief(true));
    cx.dispatch_action(kuvo::area::ShowBots);
    assert_eq!(chat(&workspace, cx).as_deref(), Some("bot_chief"));
    assert!(!shown(cx, "chief-greeting-head"));
    let chief = bounds(cx, "words-msg_chief").expect("Chief's greeting words");
    let chief_composer = bounds(cx, "composer-card").expect("Chief's composer");
    let inset = bounds(cx, "face-msg_chief").expect("Chief's face").size.width + px(10.);
    let column = |composer: Bounds<Pixels>| (composer.left() + inset, composer.size.width - inset);
    assert_eq!((chief.left(), chief.size.width), column(chief_composer), "Chief's words stand beside its face, in the composer's column");

    click(cx, "bot-bot_mira");
    assert_eq!(chat(&workspace, cx).as_deref(), Some("bot_mira"));
    let mira = bounds(cx, "words-msg_m2").expect("Mira's words");
    let mira_composer = bounds(cx, "composer-card").expect("Mira's composer");
    assert_eq!((mira.left(), mira.size.width), column(mira_composer), "any bot's words stand beside its face");
    assert_eq!((chief.left(), chief.size.width), (mira.left(), mira.size.width), "Chief's column is any bot's");
}

#[gpui::test]
fn before_any_agent_is_signed_in_chief_offers_sign_in_instead_of_a_composer(cx: &mut TestAppContext) {
    // (Settings reads its tabs on a thread of its own, as in the app.)
    cx.executor().allow_parking();
    let stand_in = with_chief(false);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowSessions);
    cx.simulate_keystrokes("cmd-shift-c");
    cx.run_until_parked();
    assert_eq!(chat(&workspace, cx).as_deref(), Some("bot_chief"));
    // The box's agents, each the same way, and the way to the rest; nothing to write in.
    assert!(shown(cx, "chief-sign-in"));
    assert!(shown(cx, "chief-sign-in-claude-code") && shown(cx, "chief-sign-in-codex-cli") && shown(cx, "chief-more-agents"));
    assert!(!shown(cx, "composer-card") && !shown(cx, "chief-starters"));
    // No model is said for a Chief that has none yet.
    assert!(!shown(cx, "model-chip-name-Claude Opus 5.5"));
    // Nothing is sent to a Chief that couldn't answer, even asked straight.
    let composer = workspace.read_with(cx, |workspace, cx| workspace.bot_chat().map(|(_, view)| view.read(cx).composer().clone())).expect("Chief's composer");
    composer.update(cx, |composer, cx| {
        composer.restore("hello", &[], cx);
        composer.send(cx);
    });
    cx.run_until_parked();
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_chief/send").is_empty());

    // An agent's button opens Accounts on Chief's computer.
    click(cx, "chief-sign-in-codex-cli");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Settings);

    // Signed in (the box says so): the composer is back, with the starters over it.
    stand_in.set_chief(|chief| chief.signed_in = true);
    read_bots(&workspace, cx);
    cx.simulate_keystrokes("cmd-shift-c");
    cx.run_until_parked();
    assert!(!shown(cx, "chief-sign-in"));
    assert!(shown(cx, "composer-card") && shown(cx, "chief-starters"));
    // A starter is sent as it reads, and then they go.
    click(cx, "chief-starter-What can Kuvo do?");
    let sent = bodies(&stand_in, "POST", "kuvo/sessions/ses_chief/send");
    assert_eq!(sent.len(), 1);
    assert!(sent[0].to_string().contains("What can Kuvo do?"), "{sent:?}");
    assert!(!shown(cx, "chief-starters"));
}

#[gpui::test]
fn each_steps_mark_follows_what_the_box_says(cx: &mut TestAppContext) {
    let stand_in = with_chief(false);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    assert_eq!(chat(&workspace, cx).as_deref(), Some("bot_chief"));
    assert!(shown(cx, "chief-checklist-title-Get started with Kuvo"));
    assert_eq!(marks(cx), ["toDo"; 4]);

    // A sign-in's window open: its step turns.
    stand_in.set_chief(|chief| chief.signing_in = true);
    read_bots(&workspace, cx);
    assert_eq!(marks(cx), ["underWay", "toDo", "toDo", "toDo"]);

    // Signed in, and the first session running.
    stand_in.set_chief(|chief| {
        chief.signed_in = true;
        chief.session_running = true;
    });
    read_bots(&workspace, cx);
    assert_eq!(marks(cx), ["done", "underWay", "toDo", "toDo"]);
    assert!(shown(cx, "chief-checklist-title-Get started with Kuvo"));

    // It finished: the steps the setup needs are done, and the title softens; the optional ones stay.
    stand_in.set_chief(|chief| {
        chief.session_running = false;
        chief.session_run = true;
    });
    read_bots(&workspace, cx);
    assert_eq!(marks(cx), ["done", "done", "toDo", "toDo"]);
    assert!(shown(cx, "chief-checklist-title-Ready to go"));

    // A step to do is a click away: Make another bot opens New Bot.
    click(cx, "chief-checklist-item-3");
    assert!(workspace.read_with(cx, |workspace, cx| workspace.area() == Area::Bots && workspace.bot_chat().is_none()
        && workspace.area_view(Area::Bots).and_then(|view| view.read(cx).selected().map(str::to_owned)).as_deref() == Some("new")));

    // Everything done: one quiet line.
    stand_in.set_chief(|chief| {
        chief.computer_added = true;
        chief.bot_made = true;
    });
    read_bots(&workspace, cx);
    cx.simulate_keystrokes("cmd-shift-c");
    cx.run_until_parked();
    assert!(shown(cx, "chief-checklist-complete") && !shown(cx, "chief-checklist"));
}

#[gpui::test]
fn dismiss_puts_the_checklist_away_at_once_and_for_good(cx: &mut TestAppContext) {
    let stand_in = with_chief(true);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    assert_eq!(chat(&workspace, cx).as_deref(), Some("bot_chief"));
    let dismiss = bounds(cx, "chief-checklist-dismiss").expect("×");
    // One click, no question; a second click where it was does nothing more.
    cx.simulate_click(dismiss.center(), Modifiers::default());
    cx.simulate_click(dismiss.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(!shown(cx, "chief-checklist"));
    // (Asked again straight, as a second click before it went would: still once.)
    workspace.update_in(cx, |workspace, window, cx| workspace.chief_act(kuvo::chief::Act::Dismiss, window, cx));
    cx.run_until_parked();
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_chief"), vec![json!({ "onboardingDismissed": true })]);
    assert_eq!(stand_in.chief().map(|chief| (chief.dismissed, chief.dismissals)), Some((true, 1)));
    // Gone for good: back in Chief after elsewhere, read again, it isn't there.
    cx.dispatch_action(kuvo::area::ShowSessions);
    cx.dispatch_action(kuvo::area::ShowBots);
    read_bots(&workspace, cx);
    assert_eq!(chat(&workspace, cx).as_deref(), Some("bot_chief"));
    assert!(!shown(cx, "chief-checklist") && !shown(cx, "chief-checklist-complete"));
    assert!(shown(cx, "chief-greeting"));
}

#[gpui::test]
fn chief_is_pinned_on_top_of_bots(cx: &mut TestAppContext) {
    let stand_in = with_chief(true);
    stand_in.set_bot_now("bot_chief", json!({ "working": 0, "asking": 0, "state": "idle", "since": NOW }));
    let (_workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    let chief = bounds(cx, "pin-bot_chief").expect("Chief's face");
    let first_other = bounds(cx, "bot-bot_mira").expect("Mira's row");
    assert!(chief.bottom() <= first_other.top(), "Chief, then the rest");
    assert!(!shown(cx, "bot-bot_chief"), "listed once");
}

#[gpui::test]
fn control_1_and_the_shortcut_open_chief_unless_another_bot_was_last_open(cx: &mut TestAppContext) {
    let stand_in = with_chief(true);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    assert_eq!(chat(&workspace, cx).as_deref(), Some("bot_chief"));
    // Another bot open last: that's where Bots comes back to.
    click(cx, "bot-bot_mira");
    assert_eq!(chat(&workspace, cx).as_deref(), Some("bot_mira"));
    cx.dispatch_action(kuvo::area::ShowSessions);
    cx.dispatch_action(kuvo::area::ShowBots);
    assert_eq!(chat(&workspace, cx).as_deref(), Some("bot_mira"));
    // ⇧⌘C goes to Chief from anywhere.
    cx.dispatch_action(kuvo::area::ShowSessions);
    cx.simulate_keystrokes("cmd-shift-c");
    cx.run_until_parked();
    assert_eq!(chat(&workspace, cx).as_deref(), Some("bot_chief"));
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Bots);
    // Help › Keyboard Shortcuts lists it.
    let listed = cx.update(|_, cx| kuvo::settings::shortcuts::read(cx));
    assert!(listed.iter().any(|shortcut| shortcut.title == "Show Chief" && shortcut.keys == "⇧⌘C"), "{listed:?}");
}

#[gpui::test]
fn a_box_from_before_the_guide_shows_chief_as_any_bot(cx: &mut TestAppContext) {
    // It names Chief, nothing more: its conversation has its composer, and nothing is added.
    let stand_in = with_chief(false);
    stand_in.set_chief(|chief| chief.older = true);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    assert_eq!(chat(&workspace, cx).as_deref(), Some("bot_chief"));
    assert!(shown(cx, "composer-card"));
    for part in ["chief-sign-in", "chief-starters", "chief-checklist", "chief-checklist-complete"] {
        assert!(!shown(cx, part), "{part}");
    }
}
