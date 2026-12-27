//! The bar at a message box while its agent isn't signed in, against the stand-in box: what it says
//! is missing, on which computer; signing in from it, with what that asks for in the small card at
//! the bar; what was sent meanwhile waits and goes by itself; and the same in New Bot, New Session
//! and a side chat. Clicks and keys go through the window; nothing real is signed in to.

use gpui::{Bounds, Entity, Focusable as _, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::composer::Composer;
use kuvo::settings::sign_in::POLL;
use kuvo::stand_in::settings::Ending;
use kuvo::stand_in::sign_in_waits::{Agent, CLAUDE, CLAUDE_AT_WORK, CODEX, OPENROUTER};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

#[allow(dead_code)]
mod support;

const NOW: f64 = 1_794_650_000_000.0;
/// This computer, as the bar names it.
const HERE: &str = kuvo::launch::HERE_IN_WORDS;
/// A conversation nothing else goes on in.
const CHAT: &str = "ses_recipes";

fn window<'a>(cx: &'a mut TestAppContext, stand_in: &StandIn) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(900.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        window.focus(&workspace.focus_handle(cx), cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

/// The chat, whose agent isn't signed in.
fn chat<'a>(cx: &'a mut TestAppContext, stand_in: &StandIn, agent: Agent) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    stand_in.waits_for(CHAT, agent);
    let (workspace, cx) = window(cx, stand_in);
    read(&workspace, cx);
    (workspace, cx)
}

/// The chat as its box says it now.
fn read(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once(CHAT, window, cx));
    cx.run_until_parked();
}

/// A box on which `signed_out` are installed and signed out, and the rest is as in the sample.
fn a_box(ready: &[&str], signed_out: &[&str]) -> StandIn {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.settings(|settings| settings.agents_stand(ready, signed_out));
    stand_in
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    bounds(cx, selector).is_some()
}

#[track_caller]
fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

fn press(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

/// The sign-ins' clock moves on: the box is asked how they go.
fn ask_how_it_goes(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(POLL);
    cx.run_until_parked();
}

fn composer(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<Composer> {
    workspace.read_with(cx, |workspace, cx| workspace.conversation().expect("a conversation").read(cx).composer().clone())
}

/// What the bar at `composer` says now, with the buttons on it; none where there's no bar.
#[track_caller]
fn bar(composer: &Entity<Composer>, cx: &mut VisualTestContext) -> Option<String> {
    let bar = composer.read_with(cx, |composer, _| composer.sign_in_bar_shown())?;
    assert!(shown(cx, "sign-in-bar"), "said and drawn");
    Some(bar.update(cx, |bar, cx| bar.said(cx)))
}

fn sends(stand_in: &StandIn, session: &str) -> usize {
    stand_in.seen_at("POST", &format!("kuvo/sessions/{session}/send")).len()
}

fn starts_of_sign_ins(stand_in: &StandIn) -> usize {
    stand_in.seen_at("POST", "kuvo/sign-in/start").len()
}

fn told(stand_in: &StandIn, session: &str) -> Vec<Value> {
    stand_in.messages_of(session).into_iter().filter(|message| message["type"] == "user").map(|message| message["text"].clone()).collect()
}

/// A bot's new message in New Bot, and where it was sent.
fn new_bot(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<Composer> {
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    let page = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Bots).and_then(|view| view.read(cx).page().cloned()).expect("Bots"));
    let new = page.update(cx, |page, cx| page.new_bot(cx));
    new.read_with(cx, |new, _| new.composer().clone())
}

// MARK: In a conversation

#[gpui::test]
fn the_bar_has_the_boxs_place_and_says_whats_missing(cx: &mut TestAppContext) {
    let stand_in = a_box(&["codex-cli"], &["claude-code"]);
    let (workspace, cx) = chat(cx, &stand_in, CLAUDE);
    let composer = composer(&workspace, cx);
    assert_eq!(bar(&composer, cx), Some(format!("Claude Code isn’t signed in on {HERE} yet. [Another Plan] [Sign In]")));
    // No box to write in, and nothing to add a file to; the model can be changed right there.
    assert!(!shown(cx, "composer-card") && !shown(cx, "composer-attach") && shown(cx, "model-chip"));
    assert_eq!(starts_of_sign_ins(&stand_in), 0, "nothing starts by itself");
}

/// Which of two accounts, and that it was signed in before.
#[gpui::test]
fn an_account_whose_sign_in_ended_is_named(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.settings(|settings| settings.sign_out("claude-code@w0rk1a2b"));
    let (workspace, cx) = chat(cx, &stand_in, CLAUDE_AT_WORK);
    let composer = composer(&workspace, cx);
    assert_eq!(bar(&composer, cx), Some(format!("Claude Code · Work is signed out on {HERE}. [Another Plan] [Sign In]")));
    // Sign In is for that account itself, never another one beside it.
    click(cx, "sign-in-bar-go");
    let started = stand_in.seen_at("POST", "kuvo/sign-in/start").pop().expect("started");
    assert!(started.path.contains("claude-code%40w0rk1a2b") || started.path.contains("claude-code@w0rk1a2b"), "{}", started.path);
}

/// Codex's happens in the browser alone: the bar follows it, and what was sent goes by itself.
#[gpui::test]
fn what_was_sent_goes_once_its_signed_in(cx: &mut TestAppContext) {
    let stand_in = a_box(&["claude-code"], &["codex-cli"]);
    stand_in.hold_in_queue(CHAT, "What about Sunday?");
    let (workspace, cx) = chat(cx, &stand_in, CODEX);
    let composer = composer(&workspace, cx);
    let before = told(&stand_in, CHAT).len();
    assert_eq!(bar(&composer, cx), Some(format!("Sign in to Codex on {HERE}, and it starts. [Another Plan] [Sign In]")));
    click(cx, "sign-in-bar-go");
    assert_eq!(bar(&composer, cx).as_deref(), Some("… Finish in your browser. It goes on here by itself. [Reopen Page] [Cancel]"));
    assert!(!shown(cx, "opening-card"), "nothing to do here for it");
    assert_eq!((starts_of_sign_ins(&stand_in), stand_in.signed_in_for().len()), (1, 0), "every conversation that waits for it goes on, none changes its plan");
    stand_in.end_sign_ins(Ending::Complete, None);
    ask_how_it_goes(cx);
    read(&workspace, cx);
    assert_eq!(bar(&composer, cx), None);
    assert!(shown(cx, "composer-card"));
    assert_eq!(told(&stand_in, CHAT)[before..], [json!("What about Sunday?")], "sent once, by its computer");
    assert_eq!(sends(&stand_in, CHAT), 0, "the app sends nothing again");
}

/// Stopped, what was sent waits for you and not for the sign-in: the bar doesn't say that it starts.
/// Resumed, it does again.
#[gpui::test]
fn a_stopped_message_isnt_said_to_start_with_the_sign_in(cx: &mut TestAppContext) {
    let stand_in = a_box(&["claude-code"], &["codex-cli"]);
    stand_in.hold_in_queue(CHAT, "What about Sunday?");
    let (workspace, cx) = chat(cx, &stand_in, CODEX);
    let composer = composer(&workspace, cx);
    let client = BoxClient::new(stand_in.clone());
    let conversation = workspace.read_with(cx, |workspace, _| workspace.conversation().expect("a conversation").clone());
    // (Only the queue is told of, as a box does.)
    let queue_is_told = |cx: &mut VisualTestContext| {
        let queue = client.queue(CHAT).expect("its queue");
        conversation.update(cx, |conversation, cx| conversation.take_queue(queue, cx));
        cx.run_until_parked();
    };
    let starts = format!("Sign in to Codex on {HERE}, and it starts. [Another Plan] [Sign In]");
    assert_eq!(bar(&composer, cx).as_ref(), Some(&starts));
    stand_in.pause_queue(CHAT, true);
    queue_is_told(cx);
    assert_eq!(bar(&composer, cx), Some(format!("Codex isn’t signed in on {HERE} yet. [Another Plan] [Sign In]")));
    stand_in.pause_queue(CHAT, false);
    queue_is_told(cx);
    assert_eq!(bar(&composer, cx).as_ref(), Some(&starts));
}

/// The same account refused twice in a row: it's tried by itself no more, so Resume is the bar's
/// one quiet choice beside Sign In. Pressed, what waits goes in its order.
#[gpui::test]
fn an_account_refused_again_is_tried_by_hand(cx: &mut TestAppContext) {
    let stand_in = a_box(&["claude-code", "codex-cli"], &[]);
    let waits = |id: &str, words: &str| json!({ "id": id, "words": words, "files": [], "from": null, "on": "engine", "delivery": "queue", "held": false });
    stand_in.set_queue(CHAT, vec![waits("msg_first", "What about Sunday?"), waits("msg_second", "And Monday?")]);
    stand_in.refuses_again(CHAT);
    let (workspace, cx) = chat(cx, &stand_in, Agent { ended: true, ..CLAUDE });
    let composer = composer(&workspace, cx);
    let before = told(&stand_in, CHAT).len();
    let resumes = |stand_in: &StandIn| stand_in.seen_at("POST", &format!("kuvo/sessions/{CHAT}/queue/resume")).len();
    assert_eq!(bar(&composer, cx), Some(format!("Claude Code is signed out on {HERE}. Your message is waiting. [Resume] [Sign In]")));
    assert!(!shown(cx, "queue"), "said once, in the bar");
    assert_eq!(resumes(&stand_in), 0, "nothing goes by itself");
    click(cx, "sign-in-bar-resume");
    assert_eq!((resumes(&stand_in), starts_of_sign_ins(&stand_in)), (1, 0));
    read(&workspace, cx);
    assert_eq!(told(&stand_in, CHAT)[before..], [json!("What about Sunday?"), json!("And Monday?")], "in their order");
    assert_eq!(bar(&composer, cx), None);
    assert!(shown(cx, "composer-card"));
}

/// The same with nothing of yours in the queue, only what others told it: Resume isn't there twice.
/// And while a sign-in goes on, the bar has that one's buttons alone.
#[gpui::test]
fn trying_by_hand_is_offered_once_and_not_during_a_sign_in(cx: &mut TestAppContext) {
    let stand_in = a_box(&["claude-code"], &["codex-cli"]);
    stand_in.queue_line(CHAT, Some("Queue paused"));
    stand_in.refuses_again(CHAT);
    let (workspace, cx) = chat(cx, &stand_in, Agent { ended: true, ..CODEX });
    let composer = composer(&workspace, cx);
    let offered = format!("Codex is signed out on {HERE}. Your message is waiting. [Resume] [Sign In]");
    assert_eq!(bar(&composer, cx).as_ref(), Some(&offered));
    assert!(!shown(cx, "queue") && !shown(cx, "queue-resume"));
    click(cx, "sign-in-bar-go");
    assert_eq!(bar(&composer, cx).as_deref(), Some("… Finish in your browser. It goes on here by itself. [Reopen Page] [Cancel]"));
    click(cx, "sign-in-bar-cancel");
    assert_eq!(bar(&composer, cx).as_ref(), Some(&offered));
}

/// Claude Code's page gives a code: it's asked for in the card at the bar. Put away, Continue
/// brings it back; Cancel ends it on its computer.
#[gpui::test]
fn what_a_sign_in_asks_for_opens_at_the_bar(cx: &mut TestAppContext) {
    let stand_in = a_box(&["codex-cli"], &["claude-code"]);
    let (workspace, cx) = chat(cx, &stand_in, CLAUDE);
    let composer = composer(&workspace, cx);
    let place = bounds(cx, "sign-in-bar");
    click(cx, "sign-in-bar-go");
    assert!(shown(cx, "opening-card") && shown(cx, "sign-in-code"));
    assert_eq!(bar(&composer, cx).as_deref(), Some("… Waiting for its code. [Cancel]"));
    assert_eq!(bounds(cx, "sign-in-bar"), place, "nothing moves");
    press(cx, "escape");
    assert!(!shown(cx, "opening-card"));
    assert_eq!(bar(&composer, cx).as_deref(), Some("Waiting for its code. [Cancel] [Continue]"));
    click(cx, "sign-in-bar-continue");
    assert!(shown(cx, "sign-in-code"));
    click(cx, "sign-in-bar-cancel");
    assert!(!shown(cx, "opening-card"));
    assert_eq!(bar(&composer, cx), Some(format!("Claude Code isn’t signed in on {HERE} yet. [Another Plan] [Sign In]")));
}

/// A key is typed in the same card.
#[gpui::test]
fn a_key_is_asked_for_at_the_bar(cx: &mut TestAppContext) {
    let stand_in = a_box(&["codex-cli"], &[]);
    let (workspace, cx) = chat(cx, &stand_in, OPENROUTER);
    let composer = composer(&workspace, cx);
    click(cx, "sign-in-bar-go");
    assert!(shown(cx, "opening-card") && shown(cx, "sign-in-key"));
    cx.simulate_input("sk-or-stand-in");
    press(cx, "enter");
    assert_eq!(bar(&composer, cx), None);
    assert!(shown(cx, "composer-card") && !shown(cx, "opening-card"));
}

/// One that isn't installed there: the same press installs it, then its sign-in opens.
#[gpui::test]
fn an_agent_that_isnt_there_is_installed_by_the_same_press(cx: &mut TestAppContext) {
    let stand_in = a_box(&["claude-code"], &[]);
    let (workspace, cx) = chat(cx, &stand_in, Agent { first: "install", ..CODEX });
    let composer = composer(&workspace, cx);
    stand_in.settings(|settings| settings.hold_installs = true);
    click(cx, "sign-in-bar-go");
    assert_eq!(bar(&composer, cx).as_deref(), Some("… Installing Codex… [Cancel]"));
    stand_in.settings(|settings| settings.end_install("codex-cli", None));
    composer.read_with(cx, |composer, cx| composer.sign_in_bar_shown().unwrap().read(cx).sign_ins().clone()).update(cx, |sign_ins, cx| sign_ins.read(cx));
    cx.run_until_parked();
    assert_eq!(starts_of_sign_ins(&stand_in), 1);
    assert!(bar(&composer, cx).unwrap().contains("in your browser"));
}

#[gpui::test]
fn a_sign_in_that_stops_says_why_and_that_the_message_waits(cx: &mut TestAppContext) {
    let stand_in = a_box(&["claude-code"], &["codex-cli"]);
    let (workspace, cx) = chat(cx, &stand_in, CODEX);
    let composer = composer(&workspace, cx);
    click(cx, "sign-in-bar-go");
    stand_in.end_sign_ins(Ending::Expired, None);
    ask_how_it_goes(cx);
    let says = bar(&composer, cx).unwrap();
    assert!(says.ends_with("[Another Plan] [Try Again]") && !says.contains("message"), "{says}");
    // With something sent, it says so too.
    stand_in.hold_in_queue(CHAT, "What about Sunday?");
    read(&workspace, cx);
    let says = bar(&composer, cx).unwrap();
    assert!(says.ends_with(" Your message is still waiting. [Another Plan] [Try Again]"), "{says}");
    click(cx, "sign-in-bar-again");
    assert_eq!(starts_of_sign_ins(&stand_in), 2);
}

/// Another Plan opens the list over the app; what's signed in to there is for this conversation.
#[gpui::test]
fn another_plan_opens_the_list(cx: &mut TestAppContext) {
    let stand_in = a_box(&["codex-cli"], &["claude-code"]);
    let (workspace, cx) = chat(cx, &stand_in, CLAUDE);
    click(cx, "sign-in-bar-other");
    assert!(workspace.read_with(cx, |workspace, _| workspace.opening().is_some()));
    click(cx, "opening-plan-agent-claude-code");
    assert_eq!(stand_in.signed_in_for().last().map(|asked| asked["for"].clone()), Some(json!(CHAT)));
}

/// Another plan asked for in one conversation and given up isn't that one's any more when it's
/// signed in to at the bar of another.
#[gpui::test]
fn a_plan_given_up_in_one_conversation_isnt_signed_in_to_for_it(cx: &mut TestAppContext) {
    const OTHER: &str = "ses_limits";
    let stand_in = a_box(&[], &["claude-code", "codex-cli"]);
    stand_in.waits_for(OTHER, CODEX);
    let (workspace, cx) = chat(cx, &stand_in, CLAUDE);
    click(cx, "sign-in-bar-other");
    click(cx, "opening-plan-agent-codex-cli");
    assert_eq!(stand_in.signed_in_for().len(), 1);
    click(cx, "opening-plan-agent-codex-cli-cancel");
    click(cx, "opening-go");
    support::run_for(cx, 1.);
    assert!(workspace.read_with(cx, |workspace, _| workspace.opening().is_none()), "back in the app");
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once(OTHER, window, cx));
    cx.run_until_parked();
    click(cx, "sign-in-bar-go");
    assert_eq!((starts_of_sign_ins(&stand_in), stand_in.signed_in_for().len()), (2, 1));
}

/// Signed in to somewhere else in the app, the bar goes too.
#[gpui::test]
fn it_goes_when_the_account_is_signed_in_to_elsewhere(cx: &mut TestAppContext) {
    let stand_in = a_box(&["claude-code"], &["codex-cli"]);
    let (workspace, cx) = chat(cx, &stand_in, CODEX);
    let composer = composer(&workspace, cx);
    click(cx, "sign-in-bar-other");
    click(cx, "opening-plan-agent-codex-cli");
    stand_in.end_sign_ins(Ending::Complete, None);
    ask_how_it_goes(cx);
    assert_eq!(composer.read_with(cx, |composer, _| composer.needed()), None);
}

/// COMPAT(2027-06-27): a computer from before `sign-in.waits` refuses what's sent; the bar says so
/// before anything is.
#[gpui::test]
fn an_older_computer_has_the_bar_in_the_apps_words(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_model_state(CHAT, json!({
        "model": { "providerID": "claude-code", "id": "opus", "variant": "high" }, "runs": false, "missing": "signIn",
        "account": { "id": "claude-code", "name": "Claude Code" }, "refusal": "opus needs a sign-in to Claude Code: sign in, or choose another model.",
    }));
    let (workspace, cx) = window(cx, &stand_in);
    read(&workspace, cx);
    let composer = composer(&workspace, cx);
    assert_eq!(bar(&composer, cx), Some(format!("Claude Code isn’t signed in on {HERE}. [Another Plan] [Sign In]")));
    click(cx, "sign-in-bar-go");
    assert!(stand_in.seen_at("POST", "kuvo/sign-in/start").pop().unwrap().body.unwrap().get("for").is_none(), "nothing it doesn't know");
}

// MARK: Something new

#[gpui::test]
fn a_new_bot_is_made_and_its_message_waits(cx: &mut TestAppContext) {
    let stand_in = a_box(&[], &["claude-code"]);
    stand_in.agents_to_sign_in(&[CLAUDE]);
    let (workspace, cx) = window(cx, &stand_in);
    let composer = new_bot(&workspace, cx);
    assert_eq!(bar(&composer, cx), Some(format!("Claude Code isn’t signed in on {HERE} yet. [Another Plan] [Sign In]")));
    assert!(shown(cx, "composer-card"), "under the box, which can be written in");
    cx.simulate_input("Tell me what changed");
    press(cx, "enter");
    let sent = stand_in.seen_at("POST", "kuvo/bots").pop().expect("made").body.unwrap();
    assert_eq!((&sent["waits"], &sent["model"]["providerID"]), (&json!(true), &json!("claude-code")), "{sent}");
    // Its chat is open, with the message waiting in it and the bar in the box's place.
    let session = workspace.read_with(cx, |workspace, cx| workspace.bot_chat().expect("its chat").1.read(cx).session().to_owned());
    workspace.update(cx, |workspace, cx| workspace.read_open_at_once(&session, cx));
    cx.run_until_parked();
    let composer = workspace.read_with(cx, |workspace, cx| workspace.bot_chat().expect("its chat").1.read(cx).composer().clone());
    assert_eq!(bar(&composer, cx), Some(format!("Sign in to Claude Code on {HERE}, and it starts. [Another Plan] [Sign In]")));
}

#[gpui::test]
fn a_new_session_starts_and_its_message_waits(cx: &mut TestAppContext) {
    let stand_in = a_box(&[], &["codex-cli"]);
    stand_in.agents_to_sign_in(&[CODEX]);
    let (workspace, cx) = window(cx, &stand_in);
    workspace.update_in(cx, |workspace, window, cx| workspace.new_session(None, window, cx));
    cx.run_until_parked();
    let landing = workspace.read_with(cx, |workspace, _| workspace.landing().clone());
    assert_eq!(bar(&landing, cx), Some(format!("Codex isn’t signed in on {HERE} yet. [Another Plan] [Sign In]")));
    cx.simulate_input("Look at the logs");
    press(cx, "enter");
    let sent = stand_in.seen_at("POST", "kuvo/sessions").pop().expect("started").body.unwrap();
    assert_eq!(sent["waits"], json!(true));
    let session = workspace.read_with(cx, |workspace, _| workspace.opened().unwrap().to_owned());
    workspace.update(cx, |workspace, cx| workspace.read_open_at_once(&session, cx));
    cx.run_until_parked();
    let composer = composer(&workspace, cx);
    assert_eq!(bar(&composer, cx), Some(format!("Sign in to Codex on {HERE}, and it starts. [Another Plan] [Sign In]")));
}

/// Nobody uses any agent on any computer: there's no account to name, only the list.
#[gpui::test]
fn with_no_agent_anywhere_it_leads_to_the_list(cx: &mut TestAppContext) {
    let stand_in = a_box(&[], &[]);
    stand_in.agents_to_sign_in(&[]);
    let (workspace, cx) = window(cx, &stand_in);
    let composer = new_bot(&workspace, cx);
    assert_eq!(bar(&composer, cx), Some(format!("No agent is signed in on {HERE} yet. [Sign In]")));
    click(cx, "sign-in-bar-go");
    assert!(workspace.read_with(cx, |workspace, _| workspace.opening().is_some()));
}

/// Signed in to another one from the list, a new one starts on that.
#[gpui::test]
fn a_new_one_starts_on_the_plan_just_signed_in_to(cx: &mut TestAppContext) {
    let stand_in = a_box(&[], &["claude-code", "codex-cli"]);
    stand_in.agents_to_sign_in(&[CLAUDE, CODEX]);
    let (workspace, cx) = window(cx, &stand_in);
    let composer = new_bot(&workspace, cx);
    click(cx, "sign-in-bar-other");
    click(cx, "opening-plan-agent-codex-cli");
    stand_in.end_sign_ins(Ending::Complete, None);
    ask_how_it_goes(cx);
    assert_eq!(composer.read_with(cx, |composer, _| composer.needed()), None);
    assert_eq!(composer.read_with(cx, |composer, _| composer.model()).map(|model| model.provider_id), Some("codex-cli".into()));
}

/// Any model can be picked: the bar follows it.
#[gpui::test]
fn a_model_thats_picked_brings_its_own_sign_in(cx: &mut TestAppContext) {
    let stand_in = a_box(&["claude-code"], &["codex-cli"]);
    stand_in.agent_to_sign_in(CODEX);
    let (workspace, cx) = window(cx, &stand_in);
    let composer = new_bot(&workspace, cx);
    assert_eq!(bar(&composer, cx), None);
    click(cx, "model-chip");
    click(cx, "model-rail-codex");
    click(cx, "model-row-codex-cli/gpt-6.2-sol");
    press(cx, "escape");
    assert_eq!(bar(&composer, cx), Some(format!("Codex isn’t signed in on {HERE} yet. [Another Plan] [Sign In]")));
}

/// On another computer, its bar signs in there and says which.
#[gpui::test]
fn another_computers_bar_signs_in_there(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    devbox.settings(|settings| settings.agents_stand(&[], &["codex-cli"]));
    devbox.agents_to_sign_in(&[CODEX]);
    let (workspace, cx) = window(cx, &stand_in);
    let composer = new_bot(&workspace, cx);
    click(cx, "runs-on-chip");
    click(cx, "menu-item-devbox");
    assert_eq!(bar(&composer, cx).as_deref(), Some("Codex isn’t signed in on devbox yet. [Another Plan] [Sign In]"));
    click(cx, "sign-in-bar-go");
    assert_eq!((starts_of_sign_ins(&devbox), starts_of_sign_ins(&stand_in)), (1, 0));
}

/// A side chat not started yet: under its box.
#[gpui::test]
fn a_side_chat_waits_too(cx: &mut TestAppContext) {
    let stand_in = a_box(&[], &["codex-cli"]);
    stand_in.agents_to_sign_in(&[CODEX]);
    let (workspace, cx) = chat(cx, &stand_in, CODEX);
    press(cx, "secondary-alt-0");
    click(cx, "tile-side-chat");
    let side = workspace.read_with(cx, |workspace, cx| workspace.panel().read(cx).side_chat()).unwrap();
    let composer = side.read_with(cx, |side, cx| side.composer(cx));
    assert_eq!(bar(&composer, cx), Some(format!("Codex isn’t signed in on {HERE} yet. [Another Plan] [Sign In]")));
}
