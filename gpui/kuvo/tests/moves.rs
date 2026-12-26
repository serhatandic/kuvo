use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, px, size};
use kuvo::{
    Workspace,
    area::Area,
    stand_in::{Replies, StandIn, moves::Scenario},
};
use kuvo_box::{
    BoxClient,
    moves::{Kind, Target},
};
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

fn open<'a>(
    cx: &'a mut TestAppContext,
    stand_in: &StandIn,
    scenario: Scenario,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    stand_in.set_move_scenario(scenario);
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1600.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.read_at_once(cx);
        workspace.show_area(Area::Bots, window, cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} isn’t drawn"))
        .center();
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
}

fn right_click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} isn’t drawn"))
        .center();
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
}

/// A bot's own menu, then its Move to….
fn move_menu(cx: &mut VisualTestContext, selector: &'static str) {
    right_click(cx, selector);
    click(cx, "menu-item-Move to…");
}

#[gpui::test]
fn bot_move_confirms_and_the_row_follows_the_receipt(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, 1_794_650_000_000.0);
    let (workspace, cx) = open(cx, &stand_in, Scenario::Ready);
    click(cx, "bot-bot_mira");

    move_menu(cx, "bot-bot_mira");
    click(cx, "menu-item-MacBook Air");
    assert!(cx.debug_bounds("move-confirm").is_none());
    click(cx, "menu-item-Studio");
    assert!(cx.debug_bounds("move-confirm").is_some());
    assert!(stand_in.seen_at("POST", "kuvo/moves").is_empty());
    click(cx, "move-cancel");

    move_menu(cx, "bot-bot_mira");
    click(cx, "menu-item-Studio");
    click(cx, "move-go");
    let sent = stand_in.seen_at("POST", "kuvo/moves");
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].body,
        Some(json!({"kind":"bot","id":"bot_mira","to":"key_studio","receipt":true}))
    );
    // It's said in the title bar's notifications (#339): a dot on the bell, the row inside.
    assert!(cx.debug_bounds("move-done").is_none(), "no card over the window");
    assert!(cx.debug_bounds("notifications-dot").is_some());
    click(cx, "notifications");
    assert!(cx.debug_bounds("move-done").is_some());
    assert!(cx.debug_bounds("bot-bot_mira").is_none());
    assert!(cx.debug_bounds("elsewhere-bot_mira").is_some());
    workspace.update_in(cx, |workspace, _, cx| {
        let bots = workspace.area_view(Area::Bots).unwrap();
        assert_eq!(bots.read(cx).selected(), Some("elsewhere:bot_mira"));
        assert!(workspace.bot_chat().is_none());
    });
}

/// The user's (11-25): with the bot busy, "Move to…" said the same reason under every computer.
/// A reason every computer shares is said once, over them; a reason one computer has of its own
/// stays under it.
#[gpui::test]
fn a_reason_every_computer_shares_is_said_once_over_them(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, 1_794_650_000_000.0);
    let (_, cx) = open(cx, &stand_in, Scenario::Busy);
    move_menu(cx, "bot-bot_mira");
    let why = "menu-failed-Mira has a command running. Wait for it to finish, or stop it, then move Mira.";
    let header = cx.debug_bounds(why).expect("the reason, once");
    let first = cx.debug_bounds("menu-item-Studio").expect("each computer, still listed");
    assert!(header.bottom() <= first.top(), "over the computers, not under the first of them");
    assert!(cx.debug_bounds("menu-item-MacBook Air").is_some() && cx.debug_bounds("menu-item-lab").is_some());
    click(cx, "menu-item-lab");
    assert!(cx.debug_bounds("move-confirm").is_none(), "none of them can be picked");
    assert!(stand_in.seen_at("POST", "kuvo/moves").is_empty());
}

/// The Move to… menu said "Reopen the menu to try again" when it couldn't read where it can go.
/// Its Try Again reads them again, the menu staying open.
#[gpui::test]
fn the_move_menu_reads_its_computers_again_from_its_try_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, 1_794_650_000_000.0);
    let (_, cx) = open(cx, &stand_in, Scenario::PlacesFailOnce);
    move_menu(cx, "bot-bot_mira");
    assert!(cx.debug_bounds("menu-failed-Couldn’t load your computers.").is_some(), "why there's nothing to pick");
    assert!(cx.debug_bounds("menu-item-Studio").is_none());
    click(cx, "menu-failed-Couldn’t load your computers.-retry");
    assert!(cx.debug_bounds("menu").is_some(), "the menu stays open");
    assert!(cx.debug_bounds("menu-item-Studio").is_some(), "the computers, read again");
    assert!(cx.debug_bounds("menu-failed-Couldn’t load your computers.").is_none());
    assert_eq!(stand_in.seen_at("GET", "kuvo/moves/places").len(), 2);
}

#[gpui::test]
fn a_reason_one_computer_has_stays_under_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, 1_794_650_000_000.0);
    let (_, cx) = open(cx, &stand_in, Scenario::Ready);
    move_menu(cx, "bot-bot_mira");
    let air = cx.debug_bounds("menu-item-MacBook Air").expect("MacBook Air");
    let why = cx.debug_bounds("menu-failed-MacBook Air isn’t connected. Connect to it, then try again.").expect("its own reason");
    assert!(why.top() >= air.bottom(), "under it");
    click(cx, "menu-failed-MacBook Air isn’t connected. Connect to it, then try again.-retry");
    assert_eq!(stand_in.seen_at("GET", "kuvo/moves/places").len(), 2);
    assert!(stand_in.seen_at("POST", "kuvo/moves").is_empty());
}

#[gpui::test]
fn bot_move_failure_can_retry_with_a_fresh_confirmation(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, 1_794_650_000_000.0);
    let (_, cx) = open(cx, &stand_in, Scenario::Failed);

    move_menu(cx, "bot-bot_mira");
    click(cx, "menu-item-Studio");
    click(cx, "move-go");
    click(cx, "notifications");
    assert!(cx.debug_bounds("move-failed").is_some());
    assert!(cx.debug_bounds("bot-bot_mira").is_some());
    click(cx, "move-again");
    assert!(cx.debug_bounds("move-confirm").is_some());
    assert_eq!(stand_in.seen_at("GET", "kuvo/moves/places").len(), 2);
    assert_eq!(stand_in.seen_at("POST", "kuvo/moves").len(), 1);
}

#[gpui::test]
fn bot_move_draws_the_sources_transfer_progress(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, 1_794_650_000_000.0);
    let (workspace, cx) = open(cx, &stand_in, Scenario::Copying);
    workspace.update_in(cx, |workspace, _, cx| {
        let target = Target::new(Kind::Bot, "bot_mira");
        let moving = workspace.moves().read(cx).moving(&target).unwrap();
        assert_eq!(moving.progress.as_deref(), Some("Moving to Studio…"));
        assert_eq!(moving.fraction(), Some(0.4375));
    });
    assert!(cx.debug_bounds("move-progress").is_some());
    let row = |cx: &mut VisualTestContext, row| cx.debug_bounds(row).unwrap().size;
    assert_eq!(row(cx, "bot-bot_mira"), row(cx, "bot-bot_inbox"), "as tall as the others");
}

#[gpui::test]
fn bot_move_controls_also_open_for_chats_and_group_chats(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, 1_794_650_000_000.0);
    let (workspace, cx) = open(cx, &stand_in, Scenario::Ready);
    let chat = "ses_recipes";
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.open_read_at_once(chat, window, cx)
    });
    cx.run_until_parked();
    click(cx, "session-more");
    assert!(cx.debug_bounds("menu-item-Move to…").is_none());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    right_click(cx, "session-chat-ses_recipes");
    click(cx, "menu-item-Move to…");
    assert!(cx.debug_bounds("menu-item-Studio").is_some());
    assert!(
        stand_in
            .seen_at("GET", "kuvo/moves/places")
            .iter()
            .any(|request| request.path == format!("kuvo/moves/places?kind=chat&id={chat}"))
    );
    cx.simulate_keystrokes("escape");

}

#[gpui::test]
fn bot_move_from_other_computers_uses_the_bots_source(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, 1_794_650_000_000.0);
    stand_in.move_bot("bot_mira", "devbox");
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    // The sidebar lists Mira here, but her page comes from the source computer.
    devbox.add_bot("bot_mira", "Mira", json!({"color":"sky","shape":"round","face":"calm"}));
    devbox.set_move_scenario(Scenario::Failed);
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let boxes = kuvo::home::stand_in_boxes(stand_in.clone());
    let first = boxes.nearest().unwrap();
    let window = cx.add_window(move |window, cx| kuvo::Home::new(boxes, first, false, window, cx));
    let home = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1600.)));
    home.update_in(cx, |home, window, cx| {
        home.read_at_once(cx);
        home.workspace().clone().update(cx, |workspace, cx| {
            workspace.show_area(Area::Bots, window, cx)
        });
    });
    cx.run_until_parked();

    click(cx, "elsewhere-bot_mira");
    click(cx, "bot-chat-settings");
    click(cx, "bot-tab-settings");
    assert!(cx.debug_bounds("bot-lives-menu").is_some());
    click(cx, "bot-lives-menu");
    assert!(cx.debug_bounds("menu-item-devbox").is_some());
    click(cx, "menu-item-Studio");
    click(cx, "move-go");
    click(cx, "notifications");
    assert!(cx.debug_bounds("move-failed").is_some());
    click(cx, "move-again");
    assert!(cx.debug_bounds("move-confirm").is_some());
    assert_eq!(devbox.seen_at("POST", "kuvo/moves").len(), 1);
    assert_eq!(devbox.seen_at("GET", "kuvo/moves/receipt").len(), 1);
    assert_eq!(devbox.seen_at("GET", "kuvo/moves/places").len(), 2);
    assert!(stand_in.seen_at("POST", "kuvo/moves").is_empty());
    assert!(stand_in.seen_at("GET", "kuvo/moves/places").is_empty());
}

#[gpui::test]
fn bot_move_settings_row_is_below_the_header(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, 1_794_650_000_000.0);
    let (_, cx) = open(cx, &stand_in, Scenario::Ready);
    cx.simulate_resize(size(px(1280.), px(1180.)));
    cx.run_until_parked();
    click(cx, "bot-bot_mira");
    assert!(cx.debug_bounds("bot-lives-menu").is_none());
    click(cx, "bot-chat-settings");
    click(cx, "bot-tab-settings");
    let chat = cx.debug_bounds("bot-chat").expect("Chat button");
    let row = cx
        .debug_bounds("bot-lives-menu")
        .expect("Computer settings row");
    assert!(row.center().y > chat.center().y);
    click(cx, "bot-lives-menu");
    assert!(cx.debug_bounds("menu-item-This Mac").is_some());
    click(cx, "menu-item-This Mac");
    assert!(cx.debug_bounds("move-confirm").is_none());
    click(cx, "bot-lives-menu");
    click(cx, "menu-item-MacBook Air");
    assert!(cx.debug_bounds("move-confirm").is_none());
    click(cx, "menu-item-Studio");
    assert!(cx.debug_bounds("move-confirm").is_some());
}

#[gpui::test]
fn bot_move_revoked_receipt_can_be_dismissed_without_a_failed_move(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, 1_794_650_000_000.0);
    let (_, cx) = open(cx, &stand_in, Scenario::ReceiptRevoked);
    move_menu(cx, "bot-bot_mira");
    click(cx, "menu-item-Studio");
    click(cx, "move-go");
    click(cx, "notifications");
    assert!(cx.debug_bounds("move-tracking").is_some());
    assert!(cx.debug_bounds("move-failed").is_none());
    assert!(cx.debug_bounds("move-again").is_none());
    click(cx, "move-dismiss");
    assert!(cx.debug_bounds("move-tracking").is_none());
    assert!(cx.debug_bounds("move-progress").is_none());
    assert!(cx.debug_bounds("bot-bot_mira").is_some());
    assert_eq!(stand_in.seen_at("GET", "kuvo/moves/receipt").len(), 1);
}

/// The title bar's notifications (#339): a move that went through is news, and goes once it's been
/// seen; one that failed waits there, with its one action, until it's tried again.
#[gpui::test]
fn a_moves_news_goes_once_seen_and_a_failure_waits_in_the_notifications(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, 1_794_650_000_000.0);
    let (_, cx) = open(cx, &stand_in, Scenario::Ready);
    assert!(cx.debug_bounds("notifications-dot").is_none(), "nothing waits yet");
    move_menu(cx, "bot-bot_mira");
    click(cx, "menu-item-Studio");
    click(cx, "move-go");
    assert!(cx.debug_bounds("notifications-dot").is_some());
    click(cx, "notifications");
    assert!(cx.debug_bounds("move-done-icon").is_some() && cx.debug_bounds("move-open").is_some());
    // Seen: closing them takes the news away, and the dot with it.
    click(cx, "notifications");
    assert!(cx.debug_bounds("notifications-dot").is_none());
    click(cx, "notifications");
    assert!(cx.debug_bounds("move-done").is_none());
    assert!(cx.debug_bounds("notifications-card").is_some(), "the notifications, empty");
}

#[gpui::test]
fn a_failed_move_stays_in_the_notifications_after_theyre_seen(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, 1_794_650_000_000.0);
    let (_, cx) = open(cx, &stand_in, Scenario::Failed);
    move_menu(cx, "bot-bot_mira");
    click(cx, "menu-item-Studio");
    click(cx, "move-go");
    click(cx, "notifications");
    click(cx, "notifications");
    assert!(cx.debug_bounds("notifications-dot").is_some(), "it still needs you");
    click(cx, "notifications");
    let row = cx.debug_bounds("move-failed").expect("still there");
    assert!(cx.debug_bounds("move-failed-icon").is_some_and(|icon| row.contains(&icon.center())));
    assert!(cx.debug_bounds("move-again").is_some_and(|again| row.contains(&again.center())));
}

/// A bot's row and the ones beside it, where they're drawn, and whether its chat's first message is.
fn frame(cx: &mut VisualTestContext) -> (Vec<Option<gpui::Bounds<gpui::Pixels>>>, bool, bool) {
    let mut row = |ours: &'static str, theirs: &'static str| cx.debug_bounds(ours).or_else(|| cx.debug_bounds(theirs));
    let rows = vec![row("bot-bot_mira", "elsewhere-bot_mira"), row("bot-bot_inbox", "elsewhere-bot_inbox"), row("bot-bot_scout", "elsewhere-bot_scout")];
    let twice = cx.debug_bounds("bot-bot_mira").is_some() && cx.debug_bounds("elsewhere-bot_mira").is_some();
    (rows, twice, cx.debug_bounds("entry-msg_m1").is_some())
}

/// Every frame drawn from before a move until its new computer's conversation is there: the bot's
/// row stays in its place, once, and its open chat stays on screen.
#[gpui::test]
fn a_bot_that_moves_keeps_its_row_and_its_open_chat_in_every_frame(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, 1_794_650_000_000.0);
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1600.)));
    workspace.update_in(cx, |workspace, window, cx| workspace.show_area(Area::Bots, window, cx));
    let until = |cx: &mut VisualTestContext, what: &str, done: &mut dyn FnMut(&mut VisualTestContext) -> bool| {
        for _ in 0..4000 {
            while cx.executor().tick() {
                if done(cx) {
                    return;
                }
            }
            if done(cx) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("waited for {what}");
    };
    until(cx, "the bots", &mut |cx| cx.debug_bounds("bot-bot_mira").is_some());
    click(cx, "bot-bot_mira");
    until(cx, "its conversation", &mut |cx| cx.debug_bounds("entry-msg_m1").is_some());
    cx.run_until_parked();
    let (before, _, _) = frame(cx);
    assert!(before[0].is_some() && before.iter().flatten().count() > 1, "{before:?}");

    devbox.add_bot("bot_mira", "Mira", json!({"color":"mint","shape":"round","face":"calm"}));
    stand_in.move_bot("bot_mira", "devbox");
    let (mut frames, mut settled) = (0, 0);
    until(cx, "its conversation on devbox", &mut |cx| {
        let (rows, twice, chat) = frame(cx);
        frames += 1;
        assert_eq!(rows, before, "frame {frames}");
        assert!(!twice && chat, "frame {frames}: twice {twice}, its chat {chat}");
        let there = cx.debug_bounds("elsewhere-bot_mira").is_some()
            && !devbox.seen_at("GET", "kuvo/agents/api/session/ses_mira").is_empty()
            || devbox.seen().iter().any(|seen| seen.path.contains("ses_mira"));
        settled += usize::from(there);
        settled > 200
    });
    workspace.update_in(cx, |workspace, _, cx| {
        assert_eq!(workspace.area_view(Area::Bots).unwrap().read(cx).selected(), Some("elsewhere:bot_mira"));
        assert_eq!(workspace.bot_chat().map(|(bot, _)| bot), Some("bot_mira"));
    });
}
