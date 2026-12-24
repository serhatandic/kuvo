//! What a bot asks stays until it's answered, as someone finds it hours later: the bell lists a
//! request from the night as its box words it, through Seen, a click and Clear All, and never
//! posts it as news a second time; a group chat keeps each of its bots' cards after the turn that
//! asked has ended, told apart and answered on the bot's own computer; and a card beside the chat's
//! message box shows its numbers, and answers by them, only once it has the keyboard. Against the
//! stand-in box and its other computer (Devbox); clicks and keys go through the window.

use gpui::{AppContext as _, Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::Home;
use kuvo::area::Area;
use kuvo::groups::chat::GroupChatView;
use kuvo::notifications::{Effects, Notifier};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo::yours;
use kuvo_box::BoxClient;
use kuvo_box::notices::SetupTold;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const MINUTE: f64 = 60_000.0;
const HOUR: f64 = 60.0 * MINUTE;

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

// MARK: The bell

/// A request asked three hours ago, as the box keeps it (its notice, `request` named), beside a
/// limit's notice from two hours ago.
fn night_notices() -> Vec<Value> {
    vec![
        json!({ "id": "ntc_night", "at": NOW - 3.0 * HOUR, "computer": { "id": "key_devbox", "name": "Devbox" },
                "notice": { "title": "Mira needs the staging Redis password", "body": "To run the load test against staging.", "category": "question",
                            "data": { "session": "ses_mira", "request": "q_redis", "group": "grp_launch", "open": "group:grp_launch" } } }),
        json!({ "id": "ntc_limit", "at": NOW - 2.0 * HOUR, "computer": { "id": "here", "name": "This Mac" },
                "notice": { "title": "Claude is at 90% of its weekly limit", "body": "It resets Monday.", "category": "usage", "data": {} } }),
    ]
}

/// The same as the bell's own rows, worded by the box.
fn night_rows() -> Vec<Value> {
    vec![
        json!({ "id": "ntc_night", "at": NOW - 3.0 * HOUR, "computer": "key_devbox", "open": "group:grp_launch", "title": "Mira needs the staging Redis password", "detail": "To run the load test against staging.",
                "atWords": "3h ago", "seen": false, "action": { "id": "open", "title": "Open" } }),
        json!({ "id": "ntc_limit", "at": NOW - 2.0 * HOUR, "computer": "here", "title": "Claude is at 90% of its weekly limit", "detail": "It resets Monday.",
                "atWords": "2h ago", "seen": false, "action": { "id": "open", "title": "Open" } }),
    ]
}

fn frame(stand_in: &StandIn) -> SetupTold {
    let mut frame = stand_in.bell_frame();
    frame["origins"].as_array_mut().unwrap().push(json!({
        "computer": { "id": "key_devbox", "name": "Devbox" }, "telling": true, "away": false
    }));
    serde_json::from_value(frame).unwrap()
}

/// The window over the stand-in box, in front, with its bell's notifier.
fn home_over<'a>(cx: &'a mut TestAppContext, stand_in: StandIn) -> (Entity<Notifier>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        yours::init(None, cx);
        cx.set_app_identity("run.kuvo.code", "Kuvo");
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let boxes = kuvo::home::stand_in_boxes(stand_in);
    let first = boxes.nearest().expect("the nearest box");
    let window = cx.add_window(move |window, cx| Home::new(boxes, first, false, window, cx));
    let home = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1280.), px(1400.)));
    home.update_in(cx, |home, _, cx| {
        home.set_now(NOW, cx);
        home.read_at_once(cx);
    });
    cx.run_until_parked();
    let notifier = home.read_with(cx, |home, _| home.notifier().clone());
    (notifier, cx)
}

fn listed(notifier: &Entity<Notifier>, cx: &mut VisualTestContext) -> Vec<String> {
    notifier.read_with(cx, |notifier, _| notifier.in_kuvo().iter().map(|each| each.id.clone()).collect())
}

/// Opened in the morning: the request from the night is in the bell with when it came, as its box
/// says it; opening the bell, clicking it and Clear All leave it there until it's answered.
#[gpui::test]
fn a_request_from_the_night_stays_in_the_bell_through_seen_a_click_and_clear_all(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    launch_crew_still_asking(&stand_in);
    stand_in.tell_notices(night_notices());
    stand_in.list_bell(night_rows());
    let (notifier, cx) = home_over(cx, stand_in.clone());
    let keeper = BoxClient::new(stand_in.clone());
    let told = |notifier: &Entity<Notifier>, cx: &mut VisualTestContext| {
        notifier.update(cx, |notifier, cx| notifier.take_setup(frame(&stand_in), keeper.clone(), cx));
        cx.run_until_parked();
    };
    told(&notifier, cx);
    assert_eq!(listed(&notifier, cx), ["ntc_night", "ntc_limit"]);
    let target = notifier.read_with(cx, |notifier, _| notifier.in_kuvo()[0].open.clone());
    assert_eq!(target.computer, "key_devbox");
    assert_eq!(target.open.as_deref(), Some("group:grp_launch"));
    assert_eq!(notifier.read_with(cx, |notifier, _| notifier.bell_count()), 2);
    // Opened: seen, and still there.
    click(cx, "notifications");
    told(&notifier, cx);
    assert!(shown(cx, "notifications-notice-ntc_night"));
    assert_eq!(notifier.read_with(cx, |notifier, _| notifier.unseen()), 0);
    // Clicked: it opens the group, and the request stays listed until it's answered.
    click(cx, "notice-open-ntc_night");
    told(&notifier, cx);
    assert_eq!(listed(&notifier, cx), ["ntc_night", "ntc_limit"]);
    to_bot(cx, "bot_mira");
    // Clear All: the limit's notice goes; the request stays.
    if !shown(cx, "notifications-card") {
        click(cx, "notifications");
    }
    click(cx, "notifications-clear-all");
    told(&notifier, cx);
    assert_eq!(listed(&notifier, cx), ["ntc_night"]);
    assert!(shown(cx, "notifications-notice-ntc_night"));
    assert!(!notifier.read_with(cx, |notifier, _| notifier.clearable()));
    stand_in.tell_notices(vec![]);
    stand_in.list_bell(vec![]);
    told(&notifier, cx);
    assert!(listed(&notifier, cx).is_empty());
}

/// Kuvo in the background all night: the request was posted once as it came. Hours of other news
/// later, while it's still listed, it isn't posted again.
#[gpui::test]
fn a_request_still_listed_hours_later_is_never_news_again(cx: &mut TestAppContext) {
    cx.update(|cx| {
        yours::init(None, cx);
        cx.set_app_identity("run.kuvo.code", "Kuvo");
    });
    let notifier = cx.new(|cx| Notifier::new(Effects::none(), cx));
    let stand_in = StandIn::at(Replies::Never, NOW);
    let keeper = BoxClient::new(stand_in.clone());
    let at = |minutes: f64, id: &str| json!({ "id": id, "at": NOW - 3.0 * HOUR + minutes * MINUTE, "computer": { "id": "key_devbox", "name": "Devbox" },
        "notice": { "title": "Fixer", "body": "Done: the tests pass.", "category": "failed", "data": { "session": "ses_1" } } });
    let mut notices = vec![at(-1.0, "ntc_before")];
    let told = |notices: &[Value], cx: &mut TestAppContext| {
        stand_in.tell_notices(notices.to_vec());
        notifier.update(cx, |notifier, cx| notifier.take_setup(frame(&stand_in), keeper.clone(), cx));
        cx.run_until_parked();
    };
    told(&notices, cx);
    // The request comes, then news every half hour for three hours, the request listed all along.
    notices.push(night_notices().remove(0));
    for half_hour in 1..=6 {
        told(&notices, cx);
        notices.push(at(half_hour as f64 * 30.0, &format!("ntc_news{half_hour}")));
    }
    told(&notices, cx);
    let posted: Vec<String> = cx.shown_system_notifications().iter().map(|shown| shown.tag.split('|').next().unwrap_or_default().to_owned()).collect();
    assert_eq!(posted.iter().filter(|id| *id == "ntc_night").count(), 1, "posted once, as it came: {posted:?}");
    assert_eq!(posted.len(), 7, "each piece of news once: {posted:?}");
}

// MARK: A group chat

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

fn chat(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, id: &str) -> Entity<GroupChatView> {
    if workspace.read_with(cx, |workspace, _| workspace.area()) != Area::Bots {
        cx.dispatch_action(kuvo::area::ShowBots);
    }
    click(cx, &format!("group-{id}"));
    let groups = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Bots).and_then(|view| view.read(cx).groups().cloned()).expect("Bots"));
    groups.read_with(cx, |groups, _| groups.chat(id).cloned()).expect("its conversation")
}

/// Pages the chat's one card to what `bot` asks.
fn to_bot(cx: &mut VisualTestContext, bot: &str) {
    for card in ["bot_release", "bot_mira"] {
        if card != bot && shown(cx, &format!("group-ask-{card}-ask-card")) {
            click(cx, &format!("group-ask-{card}-ask-after"));
        }
    }
    assert!(shown(cx, &format!("group-ask-{bot}-ask-card")), "{bot}'s ask");
}

/// What `session` asked in Launch crew's turn.
fn of_launch(mut ask: Value, session: &str) -> Value {
    ask["group"] = json!("grp_launch");
    ask["session"] = json!(session);
    ask
}

/// Launch crew, its turns over (Docs Keeper had the last word): Mira, on Devbox, still needs the
/// staging Redis password, and Release Captain, here, still waits to run a command.
fn launch_crew_still_asking(stand_in: &StandIn) -> StandIn {
    stand_in.move_bot("bot_mira", "devbox");
    let devbox = stand_in.peer_box("key_devbox").expect("Devbox");
    devbox.set_asks("ses_mira", vec![of_launch(kuvo::stand_in::vault_ask(), "ses_mira")]);
    stand_in.set_asks("ses_release", vec![of_launch(kuvo::stand_in::redis_permission(), "ses_release")]);
    stand_in.group_says("grp_launch", "bot_docs", "That’s all from me for now.");
    stand_in.group_asking("grp_launch", true);
    devbox
}

/// The turns that asked are over; what both asked is in the chat as one card, never a pile: the one
/// a bot stands still for first, though the other is older. Each answer goes to the computer its
/// bot is on.
#[gpui::test]
fn two_bots_cards_stay_after_their_turns_and_each_is_answered_on_its_own_computer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = launch_crew_still_asking(&stand_in);
    let (workspace, cx) = open(cx, stand_in.clone());
    chat(&workspace, cx, "grp_launch");
    assert!(shown(cx, "group-ask-bot_release-ask-card"), "Release Captain waits: its card, from here");
    assert!(shown(cx, "group-ask-bot_release-ask-pager") && !shown(cx, "group-ask-bot_mira-ask-card"), "1 of 2");
    // Mira's answer goes to Devbox, Release Captain's stays here, and shows again meanwhile.
    to_bot(cx, "bot_mira");
    click(cx, "group-ask-bot_mira-ask-choice-once-itm_redis");
    assert_eq!(devbox.seen_at("POST", "kuvo/sessions/ses_mira/asks/q_redis").len(), 1);
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_mira/asks/q_redis").is_empty());
    assert!(!shown(cx, "group-ask-bot_release-ask-pager"), "the only one now");
    // (The second of two quick presses was Mira's.)
    click(cx, "group-ask-bot_release-ask-choice-reject");
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_release/asks/per_redis").is_empty());
    cx.executor().advance_clock(kuvo::ask_card::SETTLES);
    click(cx, "group-ask-bot_release-ask-choice-reject");
    assert_eq!(stand_in.seen_at("POST", "kuvo/sessions/ses_release/asks/per_redis").len(), 1);
    assert!(devbox.seen_at("POST", "kuvo/sessions/ses_release/asks/per_redis").is_empty());
}

/// Who does what is asked where everything is, over the message box, each part with its bot's face.
/// Started, it lands in the chat as it goes.
#[gpui::test]
fn a_split_is_asked_over_the_message_box_and_lands_in_the_chat(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_asks("ses_release", vec![of_launch(kuvo::stand_in::redis_permission(), "ses_release")]);
    stand_in.group_splits(true);
    let (workspace, cx) = open(cx, stand_in.clone());
    let chat = chat(&workspace, cx, "grp_launch");
    let started = || stand_in.seen_at("POST", "kuvo/groups/grp_launch/start").into_iter().map(|seen| seen.body.unwrap()).collect::<Vec<_>>();
    if !shown(cx, "group-ask-split-ask-card") {
        click(cx, "group-ask-bot_release-ask-after");
    }
    assert!(shown(cx, "group-ask-split-ask-card") && shown(cx, "group-ask-split-ask-pager"), "one card with what its bots ask");
    for part in ["tk_l1", "tk_l2", "tk_l3"] {
        assert!(shown(cx, &format!("group-ask-split-proposal-{part}")));
    }
    assert!(!shown(cx, "tasks") && !shown(cx, "group-ask-split-proposal-reject"));
    click(cx, "group-ask-split-proposal-accept");
    let message = chat.read_with(cx, |chat, _| chat.chat().messages.iter().flatten().rev().find(|said| !said.tasks.is_empty()).unwrap().id.clone());
    assert_eq!(started(), vec![json!({ "message": message })]);
    chat.update(cx, |chat, cx| chat.refresh(cx));
    cx.run_until_parked();
    assert!(!shown(cx, "group-ask-split-ask-card") && shown(cx, "tasks") && !shown(cx, "start-work"));
}

/// A chat on an older computer says no ask: its split asks where it stands.
#[gpui::test]
fn a_split_from_an_older_computer_asks_in_the_chat(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.group_splits(false);
    let (workspace, cx) = open(cx, stand_in.clone());
    chat(&workspace, cx, "grp_launch");
    assert!(shown(cx, "tasks") && !shown(cx, "group-ask-split-ask-card"));
    click(cx, "start-work");
    assert_eq!(stand_in.seen_at("POST", "kuvo/groups/grp_launch/start").len(), 1);
}

/// Older group lists give only the computer name. The bot list still names its key.
#[gpui::test]
fn a_group_member_with_only_a_computer_name_is_answered_there(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = launch_crew_still_asking(&stand_in);
    let client = BoxClient::new(stand_in.clone());
    let mut groups = client.groups().unwrap();
    let bots = client.bots_said().unwrap();
    for member in groups.iter_mut().flat_map(|group| &mut group.members) {
        member.key = None;
    }
    let (workspace, cx) = open(cx, stand_in.clone());
    chat(&workspace, cx, "grp_launch");
    let view = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Bots).unwrap().read(cx).groups().unwrap().clone());
    view.update(cx, |view, cx| view.set_listed(groups, bots.bots, &bots.elsewhere, cx));
    cx.run_until_parked();
    to_bot(cx, "bot_mira");
    click(cx, "group-ask-bot_mira-ask-choice-once-itm_redis");
    assert_eq!(devbox.seen_at("POST", "kuvo/sessions/ses_mira/asks/q_redis").len(), 1);
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_mira/asks/q_redis").is_empty());
}

/// In a chat the keyboard is the message box's: what's typed goes into the message and folds the
/// cards. Opened again, a card has the keyboard, and Return gives the answer its box marks.
#[gpui::test]
fn a_chats_cards_leave_the_message_box_the_keyboard_until_one_is_opened(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    launch_crew_still_asking(&stand_in);
    let (workspace, cx) = open(cx, stand_in.clone());
    let chat = chat(&workspace, cx, "grp_launch");
    let typed = |cx: &mut VisualTestContext| chat.read_with(cx, |chat, cx| chat.composer().read(cx).field().read(cx).text().to_owned());
    let answers = || stand_in.seen_at("POST", "kuvo/sessions/ses_release/asks/per_redis").into_iter().map(|seen| seen.body.unwrap_or(Value::Null)).collect::<Vec<_>>();
    assert!(shown(cx, "group-ask-bot_release-ask-choice-once"));
    cx.simulate_input("1");
    cx.run_until_parked();
    assert_eq!(typed(cx), "1", "the digit is the message's");
    assert!(shown(cx, "group-ask-bot_release-ask-stack") && !shown(cx, "group-ask-bot_mira-ask-stack"), "one line for both");
    assert!(!shown(cx, "group-ask-bot_release-ask-card"));
    click(cx, "group-ask-bot_release-ask-stack");
    assert!(!shown(cx, "group-ask-bot_mira-ask-card"));
    cx.executor().advance_clock(kuvo::ask_card::QUIET);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(answers(), vec![json!({ "answer": "once" })]);
    assert_eq!(typed(cx), "1", "the message is as it was");
}
