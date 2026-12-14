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
    assert!(shown(cx, "group-ask-bot_mira-ask-card"));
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
        click(cx, "rail-bots");
    }
    click(cx, &format!("group-{id}"));
    let groups = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Bots).and_then(|view| view.read(cx).groups().cloned()).expect("Bots"));
    groups.read_with(cx, |groups, _| groups.chat(id).cloned()).expect("its conversation")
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

/// The turns that asked are over; both cards are in the chat, each told apart by its bot, and each
/// answer goes to the computer its bot is on.
#[gpui::test]
fn two_bots_cards_stay_after_their_turns_and_each_is_answered_on_its_own_computer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let devbox = launch_crew_still_asking(&stand_in);
    let (workspace, cx) = open(cx, stand_in.clone());
    chat(&workspace, cx, "grp_launch");
    assert!(shown(cx, "group-ask-bot_mira-ask-card"), "Mira's card, from Devbox");
    assert!(shown(cx, "group-ask-bot_release-ask-card"), "Release Captain's card, from here");
    // Mira's answer goes to Devbox, Release Captain's stays here.
    click(cx, "group-ask-bot_mira-ask-choice-once-itm_redis");
    assert_eq!(devbox.seen_at("POST", "kuvo/sessions/ses_mira/asks/q_redis").len(), 1);
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_mira/asks/q_redis").is_empty());
    click(cx, "group-ask-bot_release-ask-choice-reject");
    assert_eq!(stand_in.seen_at("POST", "kuvo/sessions/ses_release/asks/per_redis").len(), 1);
    assert!(devbox.seen_at("POST", "kuvo/sessions/ses_release/asks/per_redis").is_empty());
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
    click(cx, "group-ask-bot_mira-ask-choice-once-itm_redis");
    assert_eq!(devbox.seen_at("POST", "kuvo/sessions/ses_mira/asks/q_redis").len(), 1);
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_mira/asks/q_redis").is_empty());
}

/// In a chat the keyboard is the message box's: a card beside it shows no numbers, and a digit
/// typed goes into the message. Clicked, the card has the keyboard: its numbers show, and answer.
#[gpui::test]
fn a_cards_numbers_show_and_answer_only_once_its_clicked(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    launch_crew_still_asking(&stand_in);
    let (workspace, cx) = open(cx, stand_in.clone());
    let chat = chat(&workspace, cx, "grp_launch");
    cx.executor().advance_clock(kuvo::ask_card::QUIET);
    cx.run_until_parked();
    assert!(shown(cx, "group-ask-bot_release-ask-choice-once"));
    assert!(!shown(cx, "group-ask-bot_release-ask-choice-once-key"), "no number while the keyboard is the message box's");
    cx.simulate_input("1");
    let typed = chat.read_with(cx, |chat, cx| chat.composer().read(cx).field().read(cx).text().to_owned());
    assert_eq!(typed, "1", "the digit is the message's");
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_release/asks/per_redis").is_empty(), "nothing answered");
    // Clicked (on its title, not an answer): its numbers show, and "1" answers Allow Once.
    let card = bounds(cx, "group-ask-bot_release-ask-card").expect("the card");
    cx.simulate_click(gpui::point(card.right() - px(40.), card.top() + px(4.)), Modifiers::default());
    cx.run_until_parked();
    assert!(shown(cx, "group-ask-bot_release-ask-choice-once-key"), "its numbers once it has the keyboard");
    assert!(!shown(cx, "group-ask-bot_mira-ask-choice-once-itm_redis-key"));
    cx.executor().advance_clock(kuvo::ask_card::QUIET);
    cx.simulate_keystrokes("1");
    cx.run_until_parked();
    let answers: Vec<Value> = stand_in.seen_at("POST", "kuvo/sessions/ses_release/asks/per_redis").into_iter().map(|seen| seen.body.unwrap_or(Value::Null)).collect();
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0]["answer"], json!("once"));
    let typed = chat.read_with(cx, |chat, cx| chat.composer().read(cx).field().read(cx).text().to_owned());
    assert_eq!(typed, "1", "the message is as it was");
}
