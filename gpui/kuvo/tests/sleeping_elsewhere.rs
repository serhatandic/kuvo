//! A rented sandbox that sleeps, as the app on another computer meets it: two real boxes joined as
//! a rental joins (`kuvo_box/tests/two_computers/sleeping-sandbox.mjs`), with every start the
//! sandbox is asked for counted. What the user opens there that was never read here asks for one;
//! what a bot's page changes that can wait asks for none, and arrives once it's awake.
//!
//! Needs the box built (`scripts/cargo-box.sh build -p kuvo-box`) and `node` on the PATH.

#[path = "../../kuvo_box/tests/two_computers/harness.rs"]
mod harness;

use std::time::{Duration, Instant};

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use harness::TwoComputers;
use kuvo::area::Area;
use kuvo::bots::BotsView;
use kuvo::conversation::ConversationView;
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const SESSION: &str = "ses_neverread1";
const BOT: &str = "bot_sleeper1";
const WAIT: Duration = Duration::from_secs(60);

/// Lets the window go on until `check` gives something, failing after `WAIT`.
fn until<T>(cx: &mut VisualTestContext, what: &str, mut check: impl FnMut(&mut VisualTestContext) -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        if let Some(found) = check(cx) {
            return found;
        }
        assert!(Instant::now() < deadline, "waited {WAIT:?} for {what}");
        // Give the two resident processes time to answer between checks of the window.
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The app's window on `client`, once it has its sidebar.
fn window(cx: &mut TestAppContext, client: BoxClient) -> (Entity<Workspace>, &mut VisualTestContext) {
    client.set_welcomed(true).expect("A has finished setup");
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1000.)));
    until(cx, "A's workspace", |cx| workspace.read_with(cx, |workspace, _| workspace.sidebar_available().then_some(())));
    (workspace, cx)
}

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str())).is_some()
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = until(cx, selector, |cx| cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str())));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

/// A session on the sandbox that A lists and has never read, the sandbox asleep.
fn a_session_never_read(two: &TwoComputers) {
    two.agents("B", "agents.seed", json!([SESSION, { "title": "Never read here", "directory": two.b.home, "messages": [{ "type": "user", "text": "Kept on the sandbox" }] }]));
}

/// Opens it as its row does, and gives its view.
fn open_it(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<ConversationView> {
    until(cx, "A to list the sandbox's session", |cx| workspace.read_with(cx, |workspace, _| workspace.listing().facts(SESSION).map(|_| ())));
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session(SESSION, window, cx));
    workspace.read_with(cx, |workspace, _| workspace.conversation().cloned()).expect("its conversation")
}

/// The one start it asks for, and that it opens by itself once the sandbox is up.
fn opens_on_one_start(two: &TwoComputers, view: &Entity<ConversationView>, before: u64, cx: &mut VisualTestContext) {
    until(cx, "a start of the sandbox", |_| (two.starts() > before).then_some(()));
    two.start_sandbox();
    until(cx, "the conversation", |cx| view.read_with(cx, |view, _| (view.away().is_none() && !view.entries().is_empty()).then_some(())));
    assert_eq!(two.starts(), before + 1, "one start for all of it");
}

#[gpui::test]
fn a_conversation_never_read_here_opens_on_one_start(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let two = TwoComputers::with_sandbox();
    a_session_never_read(&two);
    let (workspace, cx) = window(cx, two.app());
    until(cx, "A to list the sandbox's session", |cx| workspace.read_with(cx, |workspace, _| workspace.listing().facts(SESSION).map(|_| ())));
    two.sleep(); // Stop the guest once its session is in the list.
    let before = two.starts();
    until(cx, "the app to know it sleeps", |_| two.b_from_a().asleep().then_some(()));
    assert_eq!(two.starts(), before, "looking at the list starts nothing");
    let view = open_it(&workspace, cx);
    opens_on_one_start(&two, &view, before, cx);
    cx.update(|window, _| window.remove_window());
}

/// The app was just opened: it hasn't read its list of computers, so only the box's answer about the
/// conversation says that its computer sleeps.
#[gpui::test]
fn one_opened_before_the_computers_are_listed_opens_too(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let two = TwoComputers::with_sandbox();
    a_session_never_read(&two);
    harness::until("A's box to know where the session is", WAIT, || matches!(two.app().where_is(SESSION), Ok(kuvo_box::messages::Location::Peer { .. })).then_some(()));
    two.sleep(); // Stop the guest before the new window reads the computer list.
    let before = two.starts();
    let again = two.app_again();
    let (workspace, cx) = window(cx, again.nearest().expect("A's box"));
    let view = open_it(&workspace, cx);
    assert!(again.rows().is_empty(), "no list of computers was read");
    opens_on_one_start(&two, &view, before, cx);
    cx.update(|window, _| window.remove_window());
}

/// The same for a bot's chat, whose page asks: the bots' list says it sleeps, the computers' hasn't
/// come.
#[gpui::test]
fn a_bots_chat_never_read_here_opens_on_one_start(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let two = TwoComputers::with_sandbox();
    harness::a_bot_on_b(&two, BOT, "ses_sleeper1");
    two.agents("B", "agents.seed", json!(["ses_sleeper1", {
        "title": "VPS Manager", "directory": two.b.home.join("bots").join(BOT), "metadata": { "kuvo": { "bot": BOT } },
        "messages": [{ "type": "user", "text": "Kept on the sandbox" }]
    }]));
    harness::until("A to list the bot with its conversation", WAIT, || two.app().bots_said().ok()?.elsewhere.iter().any(|bot| bot.id == BOT && !bot.session.is_empty()).then_some(()));
    two.sleep(); // Put the guest on standby with the bot already known to A.
    let before = two.starts();
    let again = two.app_again();
    let (workspace, cx) = window(cx, again.nearest().expect("A's box"));
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Bots, window, cx));
    until(cx, "the bot's row", |cx| shown(cx, &format!("elsewhere-{BOT}")).then_some(()));
    assert_eq!(two.starts(), before, "opening the app and its bots starts nothing");
    workspace.update_in(cx, |workspace, window, cx| workspace.open_bot_chat(BOT, "ses_sleeper1", None, window, cx));
    assert!(again.rows().is_empty(), "no list of computers was read");
    let view = workspace.read_with(cx, |workspace, _| workspace.bot_chat().expect("its chat").1.clone());
    opens_on_one_start(&two, &view, before, cx);
    cx.update(|window, _| window.remove_window());
}

fn saved(two: &TwoComputers) -> Value {
    serde_json::from_slice(&std::fs::read(two.b.home.join("bots").join(BOT).join("bot.json")).unwrap()).unwrap()
}

/// The bot's Settings, open and read while its sandbox is awake.
fn its_settings<'a>(cx: &'a mut TestAppContext, two: &TwoComputers) -> (Entity<BotsView>, &'a mut VisualTestContext) {
    harness::a_bot_on_b(two, BOT, "ses_sleeper1");
    let (workspace, cx) = window(cx, two.app());
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Bots, window, cx));
    click(cx, &format!("elsewhere-{BOT}"));
    click(cx, "bot-chat-settings");
    click(cx, "bot-tab-settings");
    until(cx, "its personalities and avatars", |cx| (shown(cx, "bot-personality-menu") && shown(cx, "bot-avatar-edit")).then_some(()));
    let page = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Bots).and_then(|view| view.read(cx).page().cloned()).expect("Bots"));
    (page, cx)
}

/// The app loses A during an update. Its first Computers and group chat
/// answers come from disk before the account can answer again.
#[test]
fn a_sleeping_sandbox_stays_asleep_through_an_update_here() {
    let two = TwoComputers::with_sandbox();
    two.sleep(); // Stop B and confirm its sleep with the account.
    let before = two.starts();
    let app = two.app();
    let sandbox = || app.computers().unwrap().into_iter().find(|row| row.key == two.b.key).unwrap().sandbox.unwrap();
    let status = sandbox().bot_status.unwrap();
    assert!(status.asleep);
    two.stop_box("A");
    assert!(app.computers().is_err());
    let first = two.command("A", "box.start", json!([]), WAIT);
    assert_eq!(first, json!({"asleep":true, "words":status.words}));
    let after = sandbox();
    assert!(after.standby.is_some());
    assert_eq!(after.bot_status, Some(status.clone()));
    let guest = app.group_chats().unwrap().computers.into_iter().find(|row| row.key == two.b.key).unwrap();
    assert_eq!(guest.notice, Some(status.words));
    assert_eq!(two.starts(), before);
    two.start_sandbox();
    assert!(sandbox().bot_status.is_none());
}

/// What A's box holds for the bot's computer.
fn held(two: &TwoComputers) -> Option<Value> {
    two.app().bots_said().ok()?.held.into_iter().find(|held| held.bot == BOT)?.change.map(Value::Object)
}

fn write_name(page: &Entity<BotsView>, name: &str, cx: &mut VisualTestContext) {
    page.update(cx, |page, cx| {
        page.name_field().clone().update(cx, |field, cx| field.set_text(name, cx));
        page.save_editor(cx);
    });
}

/// Nothing was started for what's held; it all arrives once the sandbox is up.
fn arrives_later(two: &TwoComputers, before: u64, cx: &mut VisualTestContext, arrived: impl Fn(&Value) -> bool) {
    assert_eq!(two.starts(), before, "a change that can wait starts nothing");
    two.start_sandbox();
    until(cx, "the changes on the sandbox", |_| arrived(&saved(two)).then_some(()));
    assert_eq!(two.starts(), before);
}

#[gpui::test]
fn a_bots_name_job_personality_and_look_wait_for_a_sleeping_sandbox(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let two = TwoComputers::with_sandbox();
    let (page, cx) = its_settings(cx, &two);
    let was = saved(&two);
    two.sleep(); // Put the guest on standby with its settings still open.
    let before = two.starts();
    until(cx, "the page to say it sleeps", |cx| (two.b_from_a().asleep() && page.read_with(cx, |page, _| page.asleep())).then_some(()));
    write_name(&page, "Night Watch", cx);
    until(cx, "its name held", |_| held(&two).filter(|held| held["name"] == "Night Watch"));
    page.update(cx, |page, cx| {
        page.job_fields().0.clone().update(cx, |field, cx| field.set_text("Watches the server at night", cx));
        page.save_editor(cx);
    });
    until(cx, "its job held", |_| held(&two).filter(|held| held["jobLine"] == "Watches the server at night"));
    click(cx, "bot-personality-menu");
    click(cx, "menu-item-Mentor");
    until(cx, "its personality held", |_| held(&two).filter(|held| held["personality"].is_string()));
    click(cx, "bot-avatar-edit");
    click(cx, "look-color-amber");
    click(cx, "sheet-save");
    until(cx, "its look held", |_| held(&two).filter(|held| held["look"]["color"] == "amber"));
    assert_eq!(saved(&two), was, "the sandbox has none of it yet");
    arrives_later(&two, before, cx, |bot| {
        bot["name"] == "Night Watch" && bot["job"] == "Watches the server at night" && bot["personality"].is_string() && bot["look"]["color"] == "amber"
    });
    cx.update(|window, _| window.remove_window());
}

/// The sandbox fell asleep a moment ago: the list of computers says so, the bots' list not yet.
#[gpui::test]
fn a_bot_renamed_as_its_sandbox_falls_asleep_starts_nothing(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let two = TwoComputers::with_sandbox();
    let (page, cx) = its_settings(cx, &two);
    two.sleep(); // Stop the guest before the window receives the new bot list.
    let before = two.starts();
    // (The window takes nothing in meanwhile.)
    harness::until("the app to know it sleeps", WAIT, || two.b_from_a().asleep().then_some(()));
    assert!(!page.read_with(cx, |page, _| page.asleep()), "the page doesn't know yet");
    write_name(&page, "Night Watch", cx);
    until(cx, "its name held", |_| held(&two).filter(|held| held["name"] == "Night Watch"));
    arrives_later(&two, before, cx, |bot| bot["name"] == "Night Watch");
    cx.update(|window, _| window.remove_window());
}
