//! Group chats as someone uses them, against the stand-in box (nothing real is reached): opening
//! one from the sidebar, who wrote each message (a bot of the chat, one that left it, one that's
//! gone), writing to it and naming a bot with "@", Stop and Keep Going, an empty chat's welcome,
//! a chat's editor with the box's answer drawn after (the chat as it is now, or why
//! not in its words), and Delete asked first. Clicks and keys go through the window as AppKit hands
//! them on.

use gpui::{Bounds, ClipboardItem, Entity, Focusable, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::groups::chat::{Author, GroupChatView};
use kuvo::groups::GroupsView;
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
    cx.simulate_resize(size(px(1280.), px(1400.)));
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

fn groups(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<GroupsView> {
    workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Bots).and_then(|view| view.read(cx).groups().cloned()).expect("Bots"))
}

/// Bots, with group chat `id`'s row picked: its conversation.
fn chat(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, id: &str) -> Entity<GroupChatView> {
    if workspace.read_with(cx, |workspace, _| workspace.area()) != Area::Bots {
        cx.dispatch_action(kuvo::area::ShowBots);
    }
    click(cx, &format!("group-{id}"));
    groups(workspace, cx).read_with(cx, |groups, _| groups.chat(id).cloned()).expect("its conversation")
}

fn title(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, cx| workspace.title(cx).0.map(|title| title.to_string()))
}

fn bodies(stand_in: &StandIn, method: &str, route: &str) -> Vec<Value> {
    stand_in.seen_at(method, route).into_iter().map(|seen| seen.body.unwrap_or(Value::Null)).collect()
}

fn typed(chat: &Entity<GroupChatView>, cx: &mut VisualTestContext) -> String {
    let composer = chat.read_with(cx, |chat, _| chat.composer().clone());
    composer.read_with(cx, |composer, cx| composer.field().read(cx).text().to_owned())
}

#[gpui::test]
fn a_chat_shows_who_wrote_each_message_and_whos_talking_now(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    // The sidebar: each chat with when it last spoke (the box's seconds), one with something unread.
    assert!(shown(cx, "group-grp_launch-at-work"), "a bot is talking");
    assert!(shown(cx, "group-grp_launch-when-12m"));
    let chat = chat(&workspace, cx, "grp_launch");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Launch crew"));
    assert!(shown(cx, "group-strip"));
    // Your message in your bubble; each bot's under its face and name.
    assert!(shown(cx, "entry-gm_l1"));
    assert!(shown(cx, "author-gm_l2-Release Captain"));
    assert!(shown(cx, "author-gm_l5-Mira"));
    // A bot that's gone since: the chat keeps what it said, and says so.
    assert!(shown(cx, "author-gm_l3-A bot that left"));
    assert_eq!(chat.read_with(cx, |chat, _| chat.author("bot_quill")), Author::Gone);
    // Who's talking now, and what it's doing.
    assert!(shown(cx, "talking"));
    let talking = chat.read_with(cx, |chat, _| chat.chat().speaking.clone());
    assert_eq!(talking.as_deref(), Some("bot_docs"));
    // Opened, it's read: the box is told, and the sidebar's dot goes.
    assert_eq!(stand_in.seen_at("POST", "kuvo/groups/grp_launch/viewed").len(), 1);
    assert!(!shown(cx, "group-grp_launch-unread"));
}

#[gpui::test]
fn a_bots_steps_open_and_close_with_their_count_kept_under_the_pointer(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    let chat = chat(&workspace, cx, "grp_launch");
    cx.simulate_resize(size(px(1080.), px(520.)));
    cx.run_until_parked();
    chat.update(cx, |chat, cx| {
        chat.list().scroll_by(px(-60.));
        // (Clear of the composer.)
        chat.list().scroll_by(px(90.));
        cx.notify();
    });
    cx.run_until_parked();
    assert!(!chat.read_with(cx, |chat, _| chat.list().is_following()));
    let before = bounds(cx, "steps-gm_l5").expect("Mira's count");
    let height = |cx: &mut VisualTestContext| bounds(cx, "entry-gm_l5").expect("its message").size.height;
    let closed = height(cx);
    for opened in [true, false] {
        cx.simulate_click(before.center(), Modifiers::default());
        cx.run_until_parked();
        assert_eq!(height(cx) > closed, opened);
        assert_eq!(bounds(cx, "steps-gm_l5").map(|count| count.origin), Some(before.origin));
    }
}

#[gpui::test]
fn a_bot_that_left_the_chat_is_still_named_and_its_wrap_up_shows_the_parts(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    let chat = chat(&workspace, cx, "grp_design");
    // Docs Keeper is still a bot here, but not in the chat any more.
    assert!(matches!(chat.read_with(cx, |chat, _| chat.author("bot_docs")), Author::Left { name, .. } if name == "Docs Keeper"));
    assert!(shown(cx, "author-gm_d3-Docs Keeper"));
    // The wrap-up: who does what, and how it's going.
    assert!(shown(cx, "task-tk_1") && shown(cx, "task-tk_2"));
    assert!(!shown(cx, "start-work"), "nothing waits to be handed out");
    // Paused after its turns: Keep Going carries on, through the box.
    assert!(shown(cx, "paused-bar"));
    click(cx, "keep-going");
    assert!(!shown(cx, "paused-bar"));
    assert!(shown(cx, "talking"), "the box says who talks now");
}

#[test]
fn a_bot_has_the_same_face_and_address_in_group_and_session_mentions() {
    let client = BoxClient::new(StandIn::at(Replies::Never, NOW));
    let group = client.group_mentions("grp_planning", "Docs Keeper").unwrap();
    let session = client.mentions(None, "Docs Keeper").unwrap();
    for rows in [&group, &session] {
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].session.as_deref(), Some("ses_docs"));
        assert_eq!(rows[0].bot.as_ref().unwrap().id, "bot_docs");
    }
    assert_eq!(group[0].bot, session[0].bot);
}

#[gpui::test]
fn writing_names_a_bot_with_and_its_list_offers_the_chats_bots(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let chat = chat(&workspace, cx, "grp_planning");
    // An empty chat: who's here, and how it goes.
    assert!(shown(cx, "group-intro"));
    // The keyboard is in its composer. "@" offers what the chat's box offers there: its bots first,
    // then the guests a message can name.
    let offers = |cx: &mut VisualTestContext| chat.read_with(cx, |chat, cx| chat.composer().read(cx).shown_offers(cx).into_iter().map(|offer| (offer.name, offer.summary)).collect::<Vec<_>>());
    cx.simulate_input("&Ke");
    assert!(offers(cx).is_empty());
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("@Ke");
    assert!(shown(cx, "mention-face-bot_docs"));
    let listed = offers(cx);
    assert_eq!(listed.first(), Some(&("Docs Keeper".to_owned(), "In this chat".to_owned())), "the chat's own bot first");
    assert!(listed.iter().any(|(name, _)| name == "Rate limits per API key"), "a guest after it: {listed:?}");
    assert!(stand_in.seen_at("GET", "kuvo/groups/grp_planning/mentions").iter().any(|seen| seen.path.ends_with("?q=Ke")), "asked of the box");
    cx.simulate_keystrokes("cmd-a backspace");
    // Return puts one in.
    cx.simulate_input("What's on this week? @Do");
    assert_eq!(offers(cx).into_iter().map(|(name, _)| name).collect::<Vec<_>>(), vec!["Docs Keeper".to_owned()]);
    cx.simulate_keystrokes("enter");
    assert_eq!(typed(&chat, cx), "What's on this week? @Docs Keeper ");
    // A face under the field asks that bot by name.
    click(cx, "ask-bot_release");
    assert_eq!(typed(&chat, cx), "What's on this week? @Docs Keeper @Release Captain ");
    cx.simulate_input("go first.");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    // Only the words go: the box names who they name.
    assert_eq!(bodies(&stand_in, "POST", "kuvo/groups/grp_planning"), vec![json!({ "text": "What's on this week? @Docs Keeper @Release Captain go first." })]);
    assert_eq!(typed(&chat, cx), "");
    assert!(!shown(cx, "group-intro"));
    assert!(shown(cx, "talking"));
    // While they talk, Escape in the empty field stops the discussion.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(stand_in.seen_at("POST", "kuvo/groups/grp_planning/stop").len(), 1);
    assert!(!shown(cx, "talking"));
}

/// A log `count` lines long.
fn log(count: usize) -> String {
    (0..count).map(|n| format!("2026-11-30 03:{:02}:00 +0300 Wake Requests [process=mDNSResponder]", n % 60)).collect::<Vec<_>>().join("\n")
}

fn height(cx: &mut VisualTestContext, selector: &str) -> f32 {
    f32::from(bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen")).size.height)
}

/// The row of chat message `id`.
fn row_of(chat: &Entity<GroupChatView>, id: &str, cx: &mut VisualTestContext) -> usize {
    chat.read_with(cx, |chat, _| chat.rows().iter().position(|row| row.key() == id)).unwrap_or_else(|| panic!("{id} isn't in the chat"))
}

#[gpui::test]
fn what_you_paste_long_in_a_chat_goes_marked_and_shows_in_a_box_of_its_own(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let chat = chat(&workspace, cx, "grp_planning");
    let pasted = log(30);
    cx.simulate_input("Here's the log: ");
    cx.write_to_clipboard(ClipboardItem::new_string(pasted.clone()));
    cx.simulate_keystrokes("cmd-v");
    cx.run_until_parked();
    cx.simulate_input(" Why?");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    // Its words, and where in them what was pasted is.
    let words = format!("Here's the log: {pasted} Why?");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/groups/grp_planning"), vec![json!({ "text": words, "pasted": [{ "start": 16, "end": 16 + pasted.len() }] })]);
    // As the box lists it, drawn as a session's message is: its first lines in a monospaced box,
    // "Show all 30 lines" along its foot, and Show less after.
    let id = chat.read_with(cx, |chat, _| chat.rows().iter().find(|row| row.key().starts_with("gm_new")).map(|row| row.key().to_owned())).expect("its message");
    let ix = row_of(&chat, &id, cx);
    assert!(shown(cx, &format!("said-{ix}-0")) && shown(cx, &format!("said-{ix}-2")), "what was typed, before and after it, as words");
    assert!(!shown(cx, &format!("long-{ix}")), "its words don't fold: its paste does");
    let folded = height(cx, &format!("pasted-{ix}-0"));
    assert!(folded < 300., "12 lines and its foot, not 30: {folded}");
    click(cx, &format!("pasted-{ix}-0-fold"));
    assert!(height(cx, &format!("pasted-{ix}-0")) > 500., "all 30 lines");
    click(cx, &format!("pasted-{ix}-0-fold"));
    assert_eq!(height(cx, &format!("pasted-{ix}-0")), folded, "Show less folds it again");
}

#[gpui::test]
fn a_paste_after_a_quote_is_marked_where_it_is_in_the_words_sent(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let chat = chat(&workspace, cx, "grp_launch");
    // A quote of what Mira said goes ahead of what's written.
    assert!(chat.update_in(cx, |chat, window, cx| chat.select_text("a taken email", "an account", window, cx)), "something to quote");
    chat.update_in(cx, |chat, window, cx| chat.quote_selection(window, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let pasted = log(20);
    cx.simulate_input("Here's the log: ");
    cx.write_to_clipboard(ClipboardItem::new_string(pasted.clone()));
    cx.simulate_keystrokes("cmd-v");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let body = bodies(&stand_in, "POST", "kuvo/groups/grp_launch").pop().expect("sent");
    let words = body["text"].as_str().expect("its words");
    let at = words.find(pasted.as_str()).expect("the paste is in the words sent");
    assert!(at > "Here's the log: ".len(), "the quote goes ahead of it: {words}");
    assert_eq!(body["pasted"], json!([{ "start": at, "end": at + pasted.len() }]));
}

#[gpui::test]
fn long_words_sent_to_a_chat_with_no_marks_fold_as_words(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let chat = chat(&workspace, cx, "grp_planning");
    let long = (1..=20).map(|n| format!("Day {n}: something with lentils")).collect::<Vec<_>>().join("\n");
    // (Written in the words, not pasted: nothing is sent marked, as an older app sends it.)
    let composer = chat.read_with(cx, |chat, _| chat.composer().clone());
    composer.read_with(cx, |composer, _| composer.field().clone()).update(cx, |field, cx| field.set_text(long.clone(), cx));
    composer.update(cx, |composer, cx| composer.send(cx));
    cx.run_until_parked();
    assert_eq!(bodies(&stand_in, "POST", "kuvo/groups/grp_planning"), vec![json!({ "text": long })]);
    let id = chat.read_with(cx, |chat, _| chat.rows().iter().find(|row| row.key().starts_with("gm_new")).map(|row| row.key().to_owned())).expect("its message");
    let ix = row_of(&chat, &id, cx);
    assert!(shown(cx, &format!("long-{ix}")) && shown(cx, &format!("long-{ix}-toggle")), "fade and Show more");
    assert!(!shown(cx, &format!("pasted-{ix}-0")));
}

#[gpui::test]
fn a_reply_that_comes_in_shows_under_its_bots_name(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let chat = chat(&workspace, cx, "grp_launch");
    stand_in.group_says("grp_launch", "bot_docs", "The notes are drafted.");
    // (The app follows the chat; here it's read as it would be told.)
    chat.update(cx, |chat, cx| chat.take(kuvo_box::follow::Followed::Now(BoxClient::new(stand_in.clone()).group_chat("grp_launch").unwrap()), cx));
    cx.run_until_parked();
    let last = chat.read_with(cx, |chat, _| chat.rows().last().map(|row| row.key().to_owned())).unwrap();
    assert!(shown(cx, &format!("author-{last}-Docs Keeper")));
    assert!(!shown(cx, "talking"), "its turn ended");
}

/// A group chat's reply reads as written round the items it names, as a conversation's does.
#[gpui::test]
fn an_item_named_in_bold_in_a_chat_leaves_it_bold(cx: &mut TestAppContext) {
    const SAID: &str = "**Bot page (#234)** is next.";
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.work_item_fixture("wqi_234", json!({ "owner": "grp_launch", "title": "Dark mode", "status": "todo" }), None);
    stand_in.work_queue_mention_fixture(SAID, json!([{ "start": 12, "end": 16, "number": 234 }]));
    stand_in.group_says("grp_launch", "bot_docs", SAID);
    let (workspace, cx) = open(cx, stand_in);
    let chat = chat(&workspace, cx, "grp_launch");
    assert!(shown(cx, "item-chip-234"), "the item's chip");
    chat.update_in(cx, |chat, window, cx| assert!(chat.select_text("Bot page", "next.", window, cx)));
    assert_eq!(chat.read_with(cx, |chat, _| chat.selected_text()), "Bot page #234 Dark mode is next.");
}

#[gpui::test]
fn a_bot_finishing_its_own_task_says_it_answers_after_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let chat = chat(&workspace, cx, "grp_launch");
    let line = |cx: &mut VisualTestContext| chat.read_with(cx, |chat, _| chat.talking_line("Docs Keeper"));
    assert_eq!(line(cx), "Docs Keeper · Reading CHANGELOG.md");
    let follow = |cx: &mut VisualTestContext| {
        chat.update(cx, |chat, cx| chat.take(kuvo_box::follow::Followed::Now(BoxClient::new(stand_in.clone()).group_chat("grp_launch").unwrap()), cx));
        cx.run_until_parked();
    };
    stand_in.group_busy("grp_launch", "bot_docs", false);
    follow(cx);
    assert!(shown(cx, "talking"));
    assert_eq!(line(cx), "Docs Keeper is busy · answers after its current task");
    // Its own conversation stopped: it waits on that, as its work would.
    stand_in.group_busy("grp_launch", "bot_docs", true);
    follow(cx);
    assert_eq!(line(cx), "Waiting: Docs Keeper’s conversation is stopped");
    stand_in.group_says("grp_launch", "bot_docs", "Done with that: the notes are drafted.");
    follow(cx);
    assert!(!shown(cx, "talking"), "its turn ended");
}

/// Who speaks is drawn as its own conversation draws it: what it last did stays while it thinks,
/// with how long, and it nods for a step that finished.
#[gpui::test]
fn a_bot_speaking_in_a_chat_has_its_own_conversations_line(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let chat = chat(&workspace, cx, "grp_launch");
    let said = |cx: &mut VisualTestContext| {
        let (words, look, nods) = chat.read_with(cx, |chat, _| chat.said()).expect("its line");
        (format!("{} {}", words.verb, words.object), words.running, look, nods)
    };
    assert_eq!(said(cx), ("Reading CHANGELOG.md".into(), true, kuvo_ui::bot::Look::Work, 2));
    assert!(shown(cx, "talking") && !shown(cx, "working-after"));
    let before = bounds(cx, "talking").unwrap();
    stand_in.group_line("grp_launch", &json!({ "step": "st_l6", "verb": "Read", "object": "CHANGELOG.md", "look": "think", "nods": 3, "timed": "thinking {}", "from": 10_000, "elapsed": 24_000 }));
    let now = BoxClient::new(stand_in.clone()).group_chat("grp_launch").unwrap();
    chat.update(cx, |chat, cx| chat.take(kuvo_box::follow::Followed::Now(now), cx));
    cx.run_until_parked();
    assert_eq!(said(cx), ("Read CHANGELOG.md".into(), false, kuvo_ui::bot::Look::Think, 3));
    assert!(shown(cx, "working-after"), "how long it has been thinking");
    assert_eq!(bounds(cx, "talking"), Some(before), "the same line, where it was");
}

#[gpui::test]
fn old_creation_key_cannot_start_a_chat_without_a_leader(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    assert!(!shown(cx, "new-group"));
    let bots = workspace.read_with(cx, |workspace, _| workspace.area_view(Area::Bots).cloned()).expect("Bots");
    bots.update(cx, |bots, cx| bots.select(Some("new-group".into()), cx));
    cx.run_until_parked();
    assert!(!shown(cx, "group-form"));
    assert!(stand_in.seen_at("POST", "kuvo/groups").is_empty());
    click(cx, "group-grp_launch");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Launch crew"));
    assert!(shown(cx, "group-chat"));
}

/// The page scrolls under the mouse: a wheel's turn over `selector`.
fn scroll(cx: &mut VisualTestContext, selector: &str, by: f32) {
    let position = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen")).center();
    cx.simulate_mouse_move(position, None, Modifiers::default());
    cx.simulate_event(gpui::ScrollEvent { position, delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-by))), ..Default::default() });
    cx.run_until_parked();
}

#[gpui::test]
fn editing_a_large_group_scrolls_to_the_last_bot_and_its_save_button(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    for n in 0..24 {
        stand_in.add_bot(&format!("bot_many{n:02}"), &format!("Helper {n:02}"), json!({ "color": "sky", "shape": "round", "face": "calm" }));
    }
    stand_in.add_bot("bot_vps", "VPS Manager", json!({ "color": "graphite", "shape": "capsule", "face": "calm" }));
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.simulate_resize(size(px(1280.), px(720.)));
    cx.dispatch_action(kuvo::area::ShowBots);
    let bots = workspace.read_with(cx, |workspace, _| workspace.area_view(Area::Bots).cloned()).expect("Bots");
    bots.update(cx, |bots, cx| bots.select(Some("edit-group:grp_launch".into()), cx));
    cx.run_until_parked();
    assert!(shown(cx, "group-form"));
    let window = px(720.);
    let below = |cx: &mut VisualTestContext, selector: &str| bounds(cx, selector).is_some_and(|at| at.bottom() > window);
    assert!(below(cx, "pick-bot_vps") && below(cx, "group-save"), "the last bot and Save start below the window: {:?} {:?} {:?}", bounds(cx, "pick-bot_vps"), bounds(cx, "group-save"), bounds(cx, "group-form"));
    for _ in 0..12 {
        scroll(cx, "group-form", 400.);
    }
    assert!(!below(cx, "pick-bot_vps") && !below(cx, "group-save"), "scrolled into the window");
    click(cx, "pick-bot_vps");
    click(cx, "group-save");
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/groups/grp_launch"),
        vec![json!({ "members": ["bot_mira", "bot_release", "bot_docs", "bot_vps"] })]);
    assert_eq!(title(&workspace, cx).as_deref(), Some("Launch crew"));
}

#[gpui::test]
fn editing_a_chat_sends_only_what_changed_and_delete_is_asked_first(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    chat(&workspace, cx, "grp_launch");
    click(cx, "group-edit");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Edit Launch crew"));
    let view = groups(&workspace, cx);
    assert_eq!(view.read_with(cx, |view, _| view.picked().to_vec()), vec!["bot_mira", "bot_release", "bot_docs"]);
    // Docs Keeper out: only the bots go.
    click(cx, "pick-bot_docs");
    click(cx, "group-save");
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/groups/grp_launch"), vec![json!({ "members": ["bot_mira", "bot_release"] })]);
    // Back in the chat, as the box has it now.
    assert!(shown(cx, "group-chat"));
    let members = workspace.read_with(cx, |workspace, cx| match workspace.area_view(Area::Bots).unwrap().read(cx).bots() {
        kuvo::areas::Reading::Ready(bots) => bots.groups.iter().find(|group| group.id == "grp_launch").map(|group| group.members.len()),
        _ => None,
    });
    assert_eq!(members, Some(2));

    // Delete: asked first, then gone, and the chat below it in the sidebar picked (or the one
    // above where it was the last; #5335).
    let listed: Vec<String> = workspace.read_with(cx, |workspace, cx| match workspace.area_view(Area::Bots).unwrap().read(cx).bots() {
        kuvo::areas::Reading::Ready(bots) => bots.groups.iter().map(|group| group.id.clone()).collect(),
        _ => Vec::new(),
    });
    let at = listed.iter().position(|id| id == "grp_launch").expect("listed");
    let next = listed.get(at + 1).or_else(|| at.checked_sub(1).and_then(|above| listed.get(above))).cloned().expect("another chat");
    click(cx, "group-edit");
    click(cx, "group-delete");
    assert!(shown(cx, "group-delete-ask"));
    click(cx, "group-delete-confirm");
    assert_eq!(stand_in.seen_at("DELETE", "kuvo/groups/grp_launch").len(), 1);
    assert!(!shown(cx, "group-grp_launch"), "gone from the sidebar");
    let selected = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Bots).unwrap().read(cx).selected().map(str::to_owned));
    assert_eq!(selected, Some(format!("group:{next}")), "the next chat picked");
    assert!(shown(cx, "group-chat"));
}

#[gpui::test]
fn a_change_the_box_cant_take_says_why_and_nothing_changed_asks_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    chat(&workspace, cx, "grp_launch");
    stand_in.groups_readable(false);
    click(cx, "group-edit");
    click(cx, "group-save");
    // Nothing changed: back to the chat without asking the box.
    assert!(stand_in.seen_at("PATCH", "kuvo/groups/grp_launch").is_empty());
    click(cx, "group-edit");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("Crew");
    click(cx, "group-save");
    assert_eq!(groups(&workspace, cx).read_with(cx, |view, _| view.error().map(str::to_owned)).as_deref(), Some("This Mac’s coding agents aren’t running."));
}

#[gpui::test]
fn a_chat_off_screen_isnt_marked_read(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let chat = chat(&workspace, cx, "grp_launch");
    assert_eq!(stand_in.seen_at("POST", "kuvo/groups/grp_launch/viewed").len(), 1);
    // Away in Sessions, a reply comes: it waits unread for you.
    cx.dispatch_action(kuvo::area::ShowSessions);
    stand_in.group_says("grp_launch", "bot_docs", "The notes are drafted.");
    chat.update(cx, |chat, cx| chat.take(kuvo_box::follow::Followed::Now(BoxClient::new(stand_in.clone()).group_chat("grp_launch").unwrap()), cx));
    cx.run_until_parked();
    assert_eq!(stand_in.seen_at("POST", "kuvo/groups/grp_launch/viewed").len(), 1, "not read while you're elsewhere");
    // Back in Bots, it's read.
    cx.dispatch_action(kuvo::area::ShowBots);
    assert_eq!(stand_in.seen_at("POST", "kuvo/groups/grp_launch/viewed").len(), 2);
}

#[gpui::test]
fn chats_that_cant_be_read_just_now_stay_as_they_were(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let chat = chat(&workspace, cx, "grp_launch");
    stand_in.groups_readable(false);
    cx.dispatch_action(kuvo::area::ShowSessions);
    cx.dispatch_action(kuvo::area::ShowBots);
    // The list as it was, and the chat's bots still its own (not "Left the chat").
    assert!(shown(cx, "group-grp_launch") && !shown(cx, "groups-none"));
    assert!(matches!(chat.read_with(cx, |chat, _| chat.author("bot_mira")), Author::Member { .. }));
    assert!(shown(cx, "group-strip") && !shown(cx, "group-gone"));
}

#[gpui::test]
fn a_part_waiting_on_a_stopped_conversation_resumes_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    chat(&workspace, cx, "grp_design");
    click(cx, "resume-tk_2");
    // The bot's own conversation, resumed where it lives; the part goes on.
    assert_eq!(stand_in.seen_at("POST", "kuvo/sessions/ses_inbox/queue/resume").len(), 1);
    assert!(!shown(cx, "resume-tk_2"));
}

#[gpui::test]
fn a_chat_deleted_elsewhere_says_its_gone(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    chat(&workspace, cx, "grp_design");
    // The phone deletes it; the list is read again.
    BoxClient::new(stand_in.clone()).delete_group("grp_design").unwrap();
    cx.dispatch_action(kuvo::area::ShowSessions);
    cx.dispatch_action(kuvo::area::ShowBots);
    assert!(shown(cx, "group-gone"));
    assert!(!shown(cx, "group-grp_design"));
}

#[gpui::test]
fn a_bot_taken_out_and_put_back_is_no_change(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    chat(&workspace, cx, "grp_launch");
    click(cx, "group-edit");
    click(cx, "pick-bot_mira");
    click(cx, "pick-bot_mira");
    click(cx, "group-save");
    assert!(stand_in.seen_at("PATCH", "kuvo/groups/grp_launch").is_empty());
    assert!(shown(cx, "group-chat"));
}

#[gpui::test]
fn a_chat_listed_again_opens_its_conversation_and_a_failed_first_read_isnt_gone(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    // The chats can't be read as Bots first opens: a chat picked isn't said to be gone.
    stand_in.groups_readable(false);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    assert!(shown(cx, "groups-failed"));
    let view = groups(&workspace, cx);
    let area = workspace.read_with(cx, |workspace, _| workspace.area_view(Area::Bots).cloned().unwrap());
    area.update(cx, |area, cx| area.select(Some("group:grp_launch".into()), cx));
    cx.run_until_parked();
    assert!(!shown(cx, "group-gone"));
    // Readable again: the list comes, and the chat shown opens its conversation.
    stand_in.groups_readable(true);
    click(cx, "groups-failed-retry");
    assert!(view.read_with(cx, |view, _| view.chat("grp_launch").is_some()));
    assert!(shown(cx, "group-chat") && shown(cx, "author-gm_l5-Mira"));
}

/// The members drawn on a chat's row, and the room they take.
fn faces_drawn(cx: &mut VisualTestContext, group: &str, members: &[&str]) -> (Bounds<Pixels>, Vec<String>) {
    let slot = bounds(cx, &format!("group-{group}-faces")).unwrap_or_else(|| panic!("{group}'s faces"));
    let mut drawn: Vec<(Pixels, String)> = members.iter().filter_map(|bot| bounds(cx, &format!("group-{group}-face-{bot}")).map(|at| (at.left(), bot.to_string()))).collect();
    drawn.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    (slot, drawn.into_iter().map(|(_, what)| what).collect())
}

#[gpui::test]
fn a_chats_row_is_a_bots_row_with_its_first_two_faces(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let five = ["bot_release", "bot_docs", "bot_mira", "bot_inbox", "bot_wren"];
    stand_in.set_group_members("grp_planning", &five);
    stand_in.set_group_members("grp_design", &["bot_inbox"]);
    let (_workspace, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    let bot = bounds(cx, "bot-bot_mira").expect("a bot's row");
    let face = bounds(cx, "bot-bot_mira-avatar").expect("its face");
    for (group, members, faces) in [
        ("grp_launch", &["bot_mira", "bot_release", "bot_docs"][..], &["bot_mira", "bot_release"][..]),
        ("grp_planning", &five[..], &["bot_release", "bot_docs"][..]),
        ("grp_design", &["bot_inbox"][..], &["bot_inbox"][..]),
    ] {
        let (slot, drawn) = faces_drawn(cx, group, members);
        assert_eq!(drawn, faces, "{group}: its first two, in its order");
        assert_eq!((slot.left(), slot.size), (face.left(), face.size), "{group}: in the room a bot's face has");
        let row = bounds(cx, &format!("group-{group}")).unwrap();
        assert_eq!((row.left(), row.size), (bot.left(), bot.size), "{group}: the same row");
    }
    // Nothing said yet: what it's for.
    assert!(shown(cx, "group-line-grp_planning-Plan the week on Monday mornings"));
}

/// A chat at work, waiting on you and with something new, in the wide sidebar and the compact one:
/// the bots' marks, where a bot's are, and nothing moves when one comes or goes.
#[gpui::test]
fn a_chat_has_the_bots_marks_wide_and_compact(cx: &mut TestAppContext) {
    // (Launch crew has a bot talking, with something new in it: at work comes first, as on a bot.)
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    let quiet = |cx: &mut VisualTestContext| (bounds(cx, "group-grp_planning"), bounds(cx, "group-grp_planning-faces"), bounds(cx, "group-grp_design"));
    let before = quiet(cx);
    let at_rest = ["needs-you", "unread", "at-work"].map(|mark| shown(cx, &format!("group-grp_design-{mark}")));
    assert_eq!(at_rest, [false; 3], "nothing to say of it: no mark");

    stand_in.group_asking("grp_design", true);
    stand_in.group_says("grp_planning", "bot_release", "The **week** is planned.");
    // (The list is read again as its area opens.)
    cx.dispatch_action(kuvo::area::ShowSessions);
    cx.dispatch_action(kuvo::area::ShowBots);
    let marks = ["group-grp_launch-at-work", "group-grp_design-needs-you", "group-grp_planning-unread"];
    for mark in marks {
        assert!(shown(cx, mark), "{mark}, wide");
    }
    assert!(shown(cx, "group-line-grp_planning-Release Captain: The week is planned."), "what was said last, after who said it");
    assert_eq!(quiet(cx), before, "a mark moves nothing");
    let end = bounds(cx, marks[0]).unwrap().right();
    assert!(marks.iter().all(|mark| bounds(cx, mark).unwrap().right() == end), "the marks line up");

    // Compact: the same marks at the faces' corner, in a bot's place.
    cx.update(|_, cx| kuvo::yours::change(kuvo::yours::Change::SidebarWidth(kuvo::sidebar::COMPACT_WIDTH), cx));
    cx.run_until_parked();
    assert!(!shown(cx, "group-grp_launch-when-12m"), "compact has no words");
    for mark in marks {
        assert!(shown(cx, mark), "{mark}, compact");
    }
    let (bot, chat) = (bounds(cx, "bot-avatar-bot:bot_mira").unwrap(), bounds(cx, "bot-avatar-group:grp_launch").unwrap());
    assert_eq!((chat.left(), chat.size), (bot.left(), bot.size), "the same tile");
    let faces = bounds(cx, "group-grp_launch-faces").unwrap();
    let mark = bounds(cx, marks[0]).unwrap();
    assert!(mark.center().x > faces.center().x && mark.center().y > faces.center().y, "at the faces' lower right corner");
    assert!(mark.right() <= chat.right() && mark.bottom() <= chat.bottom(), "and inside the tile");
}

/// Deleting the last group chat in the sidebar picks the row above it: another chat, and with none
/// left the last bot (#5335).
#[gpui::test]
fn deleting_the_last_chat_picks_the_row_above_a_bot_once_none_is_left(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    let listed = |cx: &mut VisualTestContext| -> Vec<String> {
        workspace.read_with(cx, |workspace, cx| match workspace.area_view(Area::Bots).unwrap().read(cx).bots() {
            kuvo::areas::Reading::Ready(bots) => bots.groups.iter().map(|group| group.id.clone()).collect(),
            _ => panic!("the chats have not loaded"),
        })
    };
    let selected = |cx: &mut VisualTestContext| workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Bots).unwrap().read(cx).selected().map(str::to_owned));
    let mut chats = listed(cx);
    assert!(chats.len() >= 2, "the stand-in has chats: {chats:?}");
    while let Some(last) = chats.last().cloned() {
        chat(&workspace, cx, &last);
        click(cx, "group-edit");
        click(cx, "group-delete");
        click(cx, "group-delete-confirm");
        assert!(!shown(cx, &format!("group-{last}")), "{last} gone");
        let above = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Bots).unwrap().read(cx).listed_keys(cx).last().cloned());
        assert_eq!(selected(cx), above, "after {last}");
        chats = listed(cx);
    }
    assert!(selected(cx).is_some_and(|key| !key.starts_with("group")), "the last bot is picked");
    assert!(!shown(cx, "group-chat"), "no chat's page left");
}
