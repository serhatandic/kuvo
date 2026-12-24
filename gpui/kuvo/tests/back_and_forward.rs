//! Back and Forward return exactly where you were: the area, the conversation or the item, and
//! how far down it was read. Against the stand-in box; clicks and keys go through the window.

use gpui::{Bounds, Entity, Focusable, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::conversation::ConversationView;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;
const TEXT: &str = "Please check #234.";

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1600.)));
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

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

fn keys(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

/// A stand-in box whose `session` has a message naming item #234.
fn naming_234(session: &str) -> StandIn {
    let stand_in = StandIn::at(Replies::Never, NOW);
    names_234(&stand_in, session);
    stand_in
}

/// `session`, on `stand_in`, has a message naming item #234.
fn names_234(stand_in: &StandIn, session: &str) {
    stand_in.work_item_fixture("wqi_234", json!({ "owner": session }), None);
    stand_in.work_queue_mention_fixture(TEXT, json!([{ "start": 13, "end": 17, "number": 234 }]));
    stand_in.add_message(session, json!({ "type": "user", "id": "msg-names-234", "time": { "created": NOW }, "text": TEXT }));
}

/// The conversation open in Sessions.
fn conversation(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<ConversationView> {
    workspace.read_with(cx, |workspace, _| workspace.conversation().cloned()).expect("a conversation open")
}

/// The row at the top of the open conversation, and whether it follows the latest.
fn reading(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> (String, bool) {
    let view = conversation(workspace, cx);
    view.read_with(cx, |view, _| {
        let top = view.list().list_state().logical_scroll_top();
        (view.entries().get(top.item_ix).map(|entry| entry.key().to_owned()).unwrap_or_default(), view.list().is_following())
    })
}

/// The open conversation, read `up` pixels further up, with the wheel over it.
fn wheel(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, up: f32) {
    let view = conversation(workspace, cx);
    let keys: Vec<String> = view.read_with(cx, |view, _| view.entries().iter().map(|entry| entry.key().to_owned()).collect());
    let at = keys.iter().rev().find_map(|key| bounds(cx, &format!("entry-{key}"))).expect("a message on screen").center();
    cx.simulate_event(gpui::ScrollEvent { position: at, delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(up))), ..Default::default() });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

/// Where the window is: its area, the bot whose conversation shows, the conversation open in
/// Sessions, and the row picked in the Work Queue or Bots (an item, a group chat).
fn place(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> (Area, Option<String>, Option<String>, Option<String>) {
    workspace.read_with(cx, |workspace, cx| {
        let item = match workspace.area() {
            Area::Queue => workspace.area_view(Area::Queue).and_then(|view| view.read(cx).selected().map(str::to_owned)),
            Area::Bots if workspace.bot_chat().is_none() => workspace.area_view(Area::Bots).and_then(|view| view.read(cx).selected().map(str::to_owned)),
            _ => None,
        };
        (workspace.area(), workspace.bot_chat().map(|(bot, _)| bot.to_owned()), workspace.opened().filter(|_| workspace.area() == Area::Sessions).map(str::to_owned), item)
    })
}

fn item_234() -> (Area, Option<String>, Option<String>, Option<String>) {
    (Area::Queue, None, None, Some("item:wqi_234".into()))
}

#[gpui::test]
fn back_from_an_item_opened_in_a_bots_conversation_is_that_conversation(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, naming_234("ses_mira"));
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "bot-bot_mira");
    let chat = (Area::Bots, Some("bot_mira".to_owned()), None, None);
    assert_eq!(place(&workspace, cx), chat);
    click(cx, "item-chip-234");
    assert_eq!(place(&workspace, cx), item_234());
    keys(cx, "cmd-[");
    assert_eq!(place(&workspace, cx), chat);
    keys(cx, "cmd-]");
    assert_eq!(place(&workspace, cx), item_234());
}

/// The user's (11-27, #5082): a bot on another of your computers. Its conversation is no less
/// there for being listed under that computer: Back comes to it, not to Sessions.
#[gpui::test]
fn back_from_an_item_opened_in_another_computers_bots_conversation_is_that_conversation(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.move_bot("bot_mira", "devbox");
    let (workspace, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "elsewhere-bot_mira");
    let chat = (Area::Bots, Some("bot_mira".to_owned()), None, None);
    assert_eq!(place(&workspace, cx), chat);
    // (The item from the Work Queue's list: the stand-in draws no chips in another computer's chat.)
    click(cx, "column-queue");
    click(cx, "item-wqi_231");
    let item = (Area::Queue, None, None, Some("item:wqi_231".to_owned()));
    assert_eq!(place(&workspace, cx), item);
    // (The toolbar's buttons, as the user pressed them: ⌘] doesn't reach the window from another
    // computer's bot conversation in the stand-in.)
    click(cx, "back");
    click(cx, "back");
    assert_eq!(place(&workspace, cx), chat);
    click(cx, "forward");
    click(cx, "forward");
    assert_eq!(place(&workspace, cx), item);
}

#[gpui::test]
fn back_from_an_item_opened_in_a_session_is_that_session_and_forward_the_item(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, naming_234("ses_signup"));
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_signup", window, cx));
    cx.run_until_parked();
    let session = (Area::Sessions, None, Some("ses_signup".to_owned()), None);
    assert_eq!(place(&workspace, cx), session);
    click(cx, "item-chip-234");
    assert_eq!(place(&workspace, cx), item_234());
    keys(cx, "cmd-[");
    assert_eq!(place(&workspace, cx), session);
    keys(cx, "cmd-]");
    assert_eq!(place(&workspace, cx), item_234());
}

#[gpui::test]
fn back_from_an_item_opened_in_a_group_chat_is_that_chat(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.work_item_fixture("wqi_234", json!({ "owner": "grp_launch" }), None);
    stand_in.work_queue_mention_fixture(TEXT, json!([{ "start": 13, "end": 17, "number": 234 }]));
    stand_in.group_says("grp_launch", "bot_mira", TEXT);
    let (workspace, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "group-grp_launch");
    let chat = place(&workspace, cx);
    assert_eq!((chat.0, chat.1.as_deref()), (Area::Bots, None));
    assert!(chat.3.as_deref().is_some_and(|row| row.contains("grp_launch")), "{chat:?}");
    click(cx, "item-chip-234");
    assert_eq!(place(&workspace, cx), item_234());
    keys(cx, "cmd-[");
    assert_eq!(place(&workspace, cx), chat);
    keys(cx, "cmd-]");
    assert_eq!(place(&workspace, cx), item_234());
}

/// Back to a conversation left for another is back where it was read up to, not at its end; one
/// left at its end comes back at its end.
#[gpui::test]
fn back_to_a_conversation_is_back_where_it_was_read(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_lighthouse", window, cx));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    for _ in 0..6 {
        wheel(&workspace, cx, 400.);
    }
    let read_up = reading(&workspace, cx);
    assert!(!read_up.1, "read up from the end");
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_cms", window, cx));
    cx.run_until_parked();
    assert_eq!(place(&workspace, cx).2.as_deref(), Some("ses_cms"));
    assert!(reading(&workspace, cx).1, "another conversation opens at its latest");

    keys(cx, "cmd-[");
    // (Its rows, as the box hands them to the conversation opened again.)
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_lighthouse", window, cx));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert_eq!(place(&workspace, cx).2.as_deref(), Some("ses_lighthouse"));
    assert_eq!(reading(&workspace, cx), read_up, "where it was read, not its end");

    keys(cx, "cmd-]");
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_cms", window, cx));
    cx.run_until_parked();
    assert_eq!(place(&workspace, cx).2.as_deref(), Some("ses_cms"));
    assert!(reading(&workspace, cx).1, "left at its latest, back at its latest");
}
