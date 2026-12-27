//! Chief, the setup's main bot, in the app, against the stand-in box (nothing real is reached, no key
//! is real): his conversation is where a window that was nowhere yet opens; while nothing answers him
//! the way to an agent stands in its composer's place, with a model that needs no account beside it;
//! as soon as one is on its way he can be written to, and what's sent waits for it; he's pinned first
//! in Bots; ⌃1 and ⇧⌘C open him. Everything drawn is the box's (`primaryBot`, `primaryGuide`): the
//! stand-in says it as a box does. Clicks and keys go through the window. (What he asks first, and the
//! app closing around him, is in `opening.rs`.)

use gpui::{Bounds, Entity, Focusable, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::stand_in::bots::Free;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

mod support;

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

/// A window that was nowhere yet, on a box whose Chief is still being made.
fn awaiting_chief(cx: &mut TestAppContext) -> (StandIn, Entity<Workspace>, &mut VisualTestContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.chief_coming();
    let (workspace, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.restore("key".into(), window, cx));
    cx.run_until_parked();
    assert!(shown(cx, "awaiting-chief") && !shown(cx, "composer-card"), "no empty view first");
    assert!(shown(cx, "column-settings"), "the window is there around it");
    (stand_in, workspace, cx)
}

#[gpui::test]
fn a_chief_still_being_made_is_awaited_without_an_empty_view_first(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = awaiting_chief(cx);
    // Read again without him, and typed into: still the same.
    read_bots(&workspace, cx);
    cx.simulate_input("hello");
    assert!(shown(cx, "awaiting-chief"));
    stand_in.with_chief(false);
    read_bots(&workspace, cx);
    assert_eq!(chat(&workspace, cx).as_deref(), Some("bot_chief"));
    assert!(!shown(cx, "awaiting-chief") && shown(cx, "chief-sign-in"));
    // It's where the window starts: there's nothing before it to go back to.
    cx.simulate_keystrokes("secondary-[");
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
    // Made after all, he's in the list, and takes nothing from what's being written.
    stand_in.with_chief(true);
    read_bots(&workspace, cx);
    assert!(shown(cx, "pin-bot_chief"));
    assert_eq!(chat(&workspace, cx), None);
}

#[gpui::test]
fn going_elsewhere_while_chief_is_awaited_stays_there(cx: &mut TestAppContext) {
    let (stand_in, workspace, cx) = awaiting_chief(cx);
    cx.simulate_keystrokes("secondary-n");
    cx.run_until_parked();
    assert!(!shown(cx, "awaiting-chief") && shown(cx, "composer-card"), "a new session was asked for");
    stand_in.with_chief(true);
    read_bots(&workspace, cx);
    assert_eq!(chat(&workspace, cx), None);
}

/// Something was said since his first message: his words stand as any bot's do.
#[gpui::test]
fn chief_lines_up_like_any_bot_conversation(cx: &mut TestAppContext) {
    let stand_in = with_chief(true);
    stand_in.add_message("ses_chief", json!({ "type": "user", "id": "msg_asked", "time": { "created": NOW }, "text": "What can you do?" }));
    stand_in.add_message("ses_chief", json!({ "type": "assistant", "id": "msg_told", "time": { "created": NOW + 1., "completed": NOW + 1. }, "agent": "build", "finish": "stop", "content": [{ "type": "text", "text": "Quick things myself, larger ones with your agents." }] }));
    let (workspace, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    assert_eq!(chat(&workspace, cx).as_deref(), Some("bot_chief"));
    assert!(!shown(cx, "first-jobs"), "what he asks first is only there where nothing was said");
    let chief = bounds(cx, "words-msg_told").expect("Chief's words");
    let chief_composer = bounds(cx, "composer-card").expect("Chief's composer");
    let inset = bounds(cx, "face-msg_told").expect("Chief's face").size.width + px(10.);
    let column = |composer: Bounds<Pixels>| (composer.left() + inset, composer.size.width - inset);
    assert_eq!((chief.left(), chief.size.width), column(chief_composer), "Chief's words stand beside its face, in the composer's column");

    click(cx, "bot-bot_mira");
    assert_eq!(chat(&workspace, cx).as_deref(), Some("bot_mira"));
    let mira = bounds(cx, "words-msg_m2").expect("Mira's words");
    let mira_composer = bounds(cx, "composer-card").expect("Mira's composer");
    assert_eq!((mira.left(), mira.size.width), column(mira_composer), "any bot's words stand beside its face");
    assert_eq!((chief.left(), chief.size.width), (mira.left(), mira.size.width), "Chief's column is any bot's");
}

fn composer(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<kuvo::composer::Composer> {
    workspace.read_with(cx, |workspace, cx| workspace.bot_chat().map(|(_, view)| view.read(cx).composer().clone())).expect("Chief's composer")
}

fn sent(stand_in: &StandIn) -> Vec<Value> {
    bodies(stand_in, "POST", "kuvo/sessions/ses_chief/send").into_iter().map(|body| body["words"].clone()).collect()
}

#[gpui::test]
fn before_any_agent_is_signed_in_the_way_to_one_stands_in_his_composers_place(cx: &mut TestAppContext) {
    let stand_in = with_chief(false);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    assert_eq!(chat(&workspace, cx).as_deref(), Some("bot_chief"));
    assert!(shown(cx, "chief-needs-agent") && shown(cx, "chief-sign-in") && shown(cx, "chief-free-model"));
    // No model is said for a Chief that has none yet, and nothing can be written to him.
    assert!(!shown(cx, "composer-card") && !shown(cx, "model-chip-name-Claude Opus 5.5"));
    let composer = composer(&workspace, cx);
    composer.update(cx, |composer, cx| {
        composer.restore("hello", &[], cx);
        composer.send(cx);
    });
    cx.run_until_parked();
    assert!(sent(&stand_in).is_empty());
    // Sign In opens the plans over the app, which stays where it is.
    click(cx, "chief-sign-in");
    assert!(workspace.read_with(cx, |workspace, _| workspace.opening().is_some()));
    assert_eq!(chat(&workspace, cx).as_deref(), Some("bot_chief"));
    support::run_for(cx, 0.6);
    cx.simulate_keystrokes("escape");
    support::run_for(cx, 0.6);
    // Signed in, as his box says: he can be written to.
    stand_in.set_chief(|chief| chief.signed_in = true);
    read_bots(&workspace, cx);
    assert!(!shown(cx, "chief-needs-agent") && shown(cx, "composer-card"));
}

/// A model that needs no account, from asking for one to having it, and each way that can go: said in
/// the same place, with what can be done about it.
#[gpui::test]
fn a_free_model_is_asked_for_in_the_same_place(cx: &mut TestAppContext) {
    let stand_in = with_chief(false);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    let stands = |free: Free, cx: &mut VisualTestContext| {
        stand_in.set_chief(|chief| chief.free = free);
        read_bots(&workspace, cx);
        (shown(cx, "chief-needs-agent"), shown(cx, "chief-free-model"), shown(cx, "composer-card"))
    };
    click(cx, "chief-free-model");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/free-model"), [json!({ "learns": false })]);
    // On its way he can be written to already.
    read_bots(&workspace, cx);
    assert!(!shown(cx, "chief-needs-agent") && shown(cx, "composer-card"));
    // It couldn't be had: why, and Try Again; none that keeps what's sent to itself, only if wanted; none.
    assert_eq!(stands(Free::Failed, cx), (true, true, false));
    assert_eq!(stands(Free::None, cx), (true, false, false));
    assert_eq!(stands(Free::Learns, cx), (true, true, false));
    click(cx, "chief-free-model");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/free-model").last(), Some(&json!({ "learns": true })));
    read_bots(&workspace, cx);
    assert!(!shown(cx, "chief-needs-agent") && shown(cx, "composer-card"));
}

/// Sent while his agent is on its way, a message is in his conversation as sent, to change or take
/// back, and goes by itself once the agent is there.
#[gpui::test]
fn what_is_sent_before_his_agent_is_here_waits_for_it(cx: &mut TestAppContext) {
    let stand_in = with_chief(false);
    stand_in.set_chief(|chief| chief.comes = Some("Claude Code".into()));
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    assert!(!shown(cx, "chief-needs-agent") && shown(cx, "composer-card"));
    let composer = composer(&workspace, cx);
    let send = |words: &str, cx: &mut VisualTestContext| {
        composer.update(cx, |composer, cx| {
            composer.restore(words, &[], cx);
            composer.send(cx);
        });
        cx.run_until_parked();
        workspace.update(cx, |workspace, cx| workspace.read_open_at_once("ses_chief", cx));
        cx.run_until_parked();
        stand_in.queue_of("ses_chief").last().and_then(|item| item["id"].as_str().map(str::to_owned)).expect("it waits on the box")
    };
    let first = send("Tidy up the changelog", cx);
    // Nothing sends it sooner.
    assert!(shown(cx, &format!("edit-waiting-{first}")) && shown(cx, &format!("remove-waiting-{first}")) && !shown(cx, &format!("now-waiting-{first}")));
    click(cx, &format!("remove-waiting-{first}"));
    assert!(stand_in.queue_of("ses_chief").is_empty());
    let second = send("Look at the login page", cx);
    stand_in.set_chief(|chief| chief.signed_in = true);
    read_bots(&workspace, cx);
    workspace.update(cx, |workspace, cx| workspace.read_open_at_once("ses_chief", cx));
    cx.run_until_parked();
    assert!(!shown(cx, &format!("edit-waiting-{second}")) && shown(cx, "composer-card"));
    assert!(stand_in.messages_of("ses_chief").iter().any(|message| message["id"] == json!(second)));
}

/// He lives on another of their computers: only that one's sign-in helps him, in Settings › Accounts.
#[gpui::test]
fn a_chief_on_another_computer_is_signed_in_there(cx: &mut TestAppContext) {
    // (Settings reads its tabs on a thread of its own, as in the app.)
    cx.executor().allow_parking();
    let stand_in = with_chief(false);
    stand_in.set_chief(|chief| chief.computer = Some("key_studio-mini".into()));
    let (workspace, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    assert!(shown(cx, "chief-needs-agent") && !shown(cx, "chief-free-model"));
    click(cx, "chief-sign-in");
    assert_eq!(workspace.read_with(cx, |workspace, _| (workspace.area(), workspace.opening().is_none())), (Area::Settings, true));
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
    cx.simulate_keystrokes("secondary-shift-c");
    cx.run_until_parked();
    assert_eq!(chat(&workspace, cx).as_deref(), Some("bot_chief"));
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Bots);
    // Help › Keyboard Shortcuts lists it.
    let listed = cx.update(|_, cx| kuvo::settings::shortcuts::read(cx));
    let keys = if cfg!(target_os = "macos") { "⇧⌘C" } else { "⌃⇧C" };
    assert!(listed.iter().any(|shortcut| shortcut.title == "Show Chief" && shortcut.keys == keys), "{listed:?}");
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
    assert!(!shown(cx, "chief-needs-agent"));
}
