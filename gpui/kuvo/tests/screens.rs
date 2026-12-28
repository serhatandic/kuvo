//! Kuvo's screens as someone uses them, against the stand-in box (nothing real is reached): the
//! sidebar listing the box's sessions and opening one, a conversation following a run and paging
//! back, the composer sending through the box (and putting back what the box says to), and a new
//! conversation started from the landing view.
//!
//! The follows that run on threads of their own in the app are left off here: what they'd hand
//! the screens is read at once from the stand-in and handed over the same way, so nothing waits on
//! a clock or another thread.

use gpui::{AppContext as _, Bounds, Entity, Focusable as _, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::composer::Composer;
use kuvo::conversation::read_now;
use kuvo::entries::Entry;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::models::{ModelState, StartIn};
use kuvo_box::messages::{Content, Message};
use kuvo_box::{BoxClient, ConversationUpdate, Where};
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

mod support;
use support::until;

const NOW: f64 = 1_794_650_000_000.0;
/// What a box says turning a message down (a 4xx), as it words it.
const REFUSED: &str = "Open the conversation on its current computer.";

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    // (Tall enough for the column to show every bot and session.)
    cx.simulate_resize(size(px(1200.), px(1600.)));
    workspace.update_in(cx, |workspace, _, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn’t visible"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

/// The moment after an answer in which the next card takes no press (`ask_card::SETTLES`), over.
fn settled(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(kuvo::ask_card::SETTLES);
    cx.run_until_parked();
}

/// Opens `session` and hands it what its follow would.
fn open_session(workspace: &Entity<Workspace>, session: &str, cx: &mut VisualTestContext) -> Entity<Composer> {
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once(session, window, cx));
    cx.run_until_parked();
    let composer = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).composer().clone());
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    composer
}

fn typed(composer: &Entity<Composer>, cx: &mut VisualTestContext) -> (String, Option<String>) {
    composer.read_with(cx, |composer, cx| {
        let field = composer.field().read(cx);
        (field.text().to_owned(), field.error().map(|error| error.to_string()))
    })
}

#[gpui::test]
fn the_sidebar_shows_the_boxs_sessions_by_project_and_opens_one(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in);

    // Projects newest first, each session under its own; chats after; a subagent's nowhere.
    let website = bounds(cx, "project-Website").expect("Website");
    let api = bounds(cx, "project-API").expect("API");
    let signup = bounds(cx, "session-project-ses_signup").expect("the session at work");
    let limits = bounds(cx, "session-project-ses_limits").expect("the session asking");
    let recipes = bounds(cx, "session-chat-ses_recipes").expect("a chat");
    assert!(website.top() < signup.top() && signup.top() < api.top() && api.top() < limits.top() && limits.top() < recipes.top());
    assert!(bounds(cx, "session-project-ses_sub").is_none());
    assert!(bounds(cx, "project-Infra").is_some(), "a project with no sessions still shows");

    // The landing view shows until one's opened; a click opens it.
    assert!(workspace.read_with(cx, |workspace, _| workspace.is_landing()));
    cx.simulate_click(limits.center(), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)), Some("ses_limits".to_owned()));

    // Its conversation shows what its follow hands it.
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    let conversation = read_now(&client, "ses_limits").unwrap();
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation), cx));
    cx.run_until_parked();
    let asked = bounds(cx, "entry-msg_l1").expect("your message");
    let answered = bounds(cx, "entry-msg_l2").expect("its answer");
    assert!(asked.top() < answered.top());
}

#[gpui::test]
fn a_collapsed_project_hides_its_sessions(cx: &mut TestAppContext) {
    let (_workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    let website = bounds(cx, "project-Website").unwrap();
    cx.simulate_click(website.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(bounds(cx, "session-project-ses_signup").is_none());
    assert!(bounds(cx, "session-project-ses_limits").is_some());
    cx.simulate_click(website.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(bounds(cx, "session-project-ses_signup").is_some());
}

#[gpui::test]
fn a_message_written_goes_to_the_box_as_its_fields(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let composer = open_session(&workspace, "ses_limits", cx);

    cx.simulate_input("Yes, use Redis");
    cx.simulate_keystrokes("shift-enter");
    cx.simulate_input("Keep the window at one minute.");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    let sent = stand_in.seen_at("POST", "kuvo/sessions/ses_limits/send");
    assert_eq!(sent.len(), 1);
    let body = sent[0].body.clone().unwrap();
    assert_eq!(body["words"], json!("Yes, use Redis\nKeep the window at one minute."));
    assert!(body["id"].as_str().is_some_and(|id| id.starts_with("msg_")));
    assert_eq!(typed(&composer, cx), (String::new(), None));
}

#[gpui::test]
fn slash_and_bang_are_just_words_for_the_agent(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let composer = open_session(&workspace, "ses_limits", cx);

    // No list opens over the field for "/", and what's typed goes as written, as a message.
    cx.simulate_input("/");
    assert!(bounds(cx, "mention-list").is_none());
    cx.simulate_keystrokes("backspace");
    for text in ["/plan sketch it", "!ls -la"] {
        cx.simulate_input(text);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(typed(&composer, cx), (String::new(), None));
    }
    let sent: Vec<_> = stand_in.seen_at("POST", "kuvo/sessions/ses_limits/send").into_iter().map(|seen| seen.body.unwrap()).collect();
    assert_eq!(sent.iter().map(|body| body["words"].clone()).collect::<Vec<_>>(), [json!("/plan sketch it"), json!("!ls -la")]);
    assert!(sent.iter().all(|body| body.get("keyword").is_none() && body.get("command").is_none()));
    assert!(stand_in.seen().iter().all(|seen| !seen.path.contains("/typed") && !seen.path.ends_with("/shell")), "nothing asked of the box first, nothing run");
}

#[gpui::test]
fn a_model_that_cant_run_keeps_the_message_saying_why(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let composer = open_session(&workspace, "ses_limits", cx);
    stand_in.set_model_state("ses_limits", json!({ "model": { "providerID": "anthropic", "id": "claude-opus-5-5" }, "name": "Claude Opus 5.5", "runs": false, "missing": "gone", "choose": true, "account": { "id": "anthropic", "name": "Anthropic" }, "refusal": "Claude Opus 5.5 is no longer among Anthropic’s models: choose another model.", "action": { "do": "choose", "label": "Choose a Model", "help": "Choose another model" } }));
    composer.update(cx, |composer, cx| composer.read_at_once(cx));
    cx.run_until_parked();
    cx.simulate_input("Use Redis");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_limits/send").is_empty());
    assert!(composer.read_with(cx, |composer, _| composer.outgoing().iter().any(|message|
        message.words == "Use Redis" && message.failed.as_deref() == Some("Claude Opus 5.5 is no longer among Anthropic’s models: choose another model."))));
}

#[gpui::test]
fn a_new_session_starts_in_the_project_picked_and_opens(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    // It starts in the newest project until another's picked.
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.landing_place()), StartIn::Project("/Users/sam/Projects/website".into()));
    workspace.update(cx, |workspace, cx| workspace.pick_place(StartIn::Project("/Users/sam/Projects/api".into()), cx));
    let field = workspace.read_with(cx, |workspace, cx| workspace.landing().read(cx).field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_input("Add a health check route");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    let started = stand_in.seen_at("POST", "kuvo/sessions");
    assert_eq!(started.len(), 1);
    let body = started[0].body.clone().unwrap();
    assert_eq!(body["project"], json!("/Users/sam/Projects/api"));
    assert_eq!(body["model"], json!({ "providerID": "anthropic", "id": "claude-opus-5-5", "variant": "high" }), "on the model the box starts new ones on");
    let opened = workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)).expect("the new session opens");
    let sent = stand_in.seen_at("POST", &format!("kuvo/sessions/{opened}/send"));
    assert_eq!(sent[0].body.as_ref().unwrap()["words"], json!("Add a health check route"));
}

#[gpui::test]
fn earlier_messages_go_above_without_moving_what_youre_reading(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    open_session(&workspace, "ses_lighthouse", cx);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let entries = view.read_with(cx, |view, _| view.entries().to_vec());
    assert!(matches!(entries[0], Entry::Earlier), "more than a page: the way back is first");

    // Scrolled back to the top: the way back shows, with the oldest read under it.
    for _ in 0..200 {
        if view.read_with(cx, |view, _| view.list().list_state().logical_scroll_top().item_ix) == 0 {
            break;
        }
        view.read_with(cx, |view, _| view.list().scroll_by(px(-600.)));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    let first = entries[1].key().to_owned();
    let before = bounds(cx, &format!("entry-{first}")).expect("the oldest read shows");
    assert!(bounds(cx, "entry-earlier").is_some());

    // The page before comes, as the follow hands it: put above, and what was read stays put.
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    let mut conversation = read_now(&client, "ses_lighthouse").unwrap();
    let cursor = conversation.earlier.clone().unwrap();
    let (older, earlier) = client.earlier_messages("ses_lighthouse", Where::Engine, &cursor, 100).unwrap();
    conversation.take_earlier(older, earlier);
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation.clone()), cx));
    cx.run_until_parked();
    // Not pushed a page down, nor jumped to the newest: where it was, give or take the way back's row.
    let after = bounds(cx, &format!("entry-{first}")).expect("still shows");
    // (GPUI's list keeps its place by an item, and the rows put above aren't measured yet, so what
    // was under the way back moves up by that row's height.)
    // (The way back is a compact loading line, 24 px, in its entry's padding.)
    let way_back = px(72.);
    assert!(after.top() <= before.top() && after.top() >= before.top() - way_back, "{before:?} → {after:?}");
    let (entries, items) = view.read_with(cx, |view, _| (view.entries().to_vec(), view.list().item_count()));
    assert_eq!(entries.len(), items);
    // A page more, and still more before it (the way back stays first).
    assert!(entries.iter().any(|entry| entry.key() == "msg_h010a"));
    assert!(matches!(entries[0], Entry::Earlier));
}

/// A long conversation opens at its newest page, asked for once; scrolled up to its top, the page
/// before is asked for by itself as the way back comes into view, and goes above what was read, on
/// back to its first message. Followed live, as the app follows it.
#[gpui::test]
fn scrolling_up_a_long_conversation_reads_the_pages_before_as_they_come_into_view(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(800.)));
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session("ses_lighthouse", window, cx));
    until(cx, &workspace, |cx| workspace.read_with(cx, |workspace, _| workspace.conversation().is_some()));
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    until(cx, &view, |cx| view.read_with(cx, |view, _| !view.entries().is_empty()));
    let pages = || stand_in.seen_at("GET", "api/session/ses_lighthouse/message").into_iter().map(|seen| seen.path).collect::<Vec<_>>();
    let shown = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.entries().iter().map(|entry| entry.key().to_owned()).collect::<Vec<_>>());
    // Its newest page, and nothing before it.
    assert!(pages().iter().all(|path| !path.contains("cursor=")), "{:?}", pages());
    assert!(!shown(cx).iter().any(|key| key == "msg_h010a"));
    assert!(matches!(view.read_with(cx, |view, _| view.entries()[0].clone()), Entry::Earlier));

    // Scrolled up as you'd read back: each page before comes as the top comes into view.
    for oldest in ["msg_h010a", "msg_h000a"] {
        for _ in 0..200 {
            if view.read_with(cx, |view, _| view.list().list_state().logical_scroll_top().item_ix) == 0 {
                break;
            }
            view.read_with(cx, |view, _| view.list().scroll_by(px(-600.)));
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        until(cx, &view, |cx| shown(cx).iter().any(|key| key == oldest));
    }
    let earlier: Vec<_> = pages().into_iter().filter(|path| path.contains("cursor=")).collect();
    assert_eq!(earlier.len(), 2, "each page before asked for once: {earlier:?}");
    // Back to its first message, and no way back past it.
    let keys = shown(cx);
    assert_eq!(keys.iter().filter(|key| key.starts_with("msg_h") && key.ends_with('a')).count(), 70);
    assert!(!view.read_with(cx, |view, _| view.entries().iter().any(|entry| matches!(entry, Entry::Earlier))));
}

/// The composer floats over the conversation, as the user asked (11-23): at the end, the last
/// message ends above it; scrolled up a little, what's read goes on under it instead of being cut
/// off at its top.
#[gpui::test]
fn the_conversation_scrolls_under_the_floating_composer(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    open_session(&workspace, "ses_lighthouse", cx);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let keys: Vec<String> = view.read_with(cx, |view, _| view.entries().iter().map(|entry| entry.key().to_owned()).collect());
    // (Drawn twice: the composer's height is measured as it's laid out.)
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let composer = bounds(cx, "composer-card").expect("the composer");
    let last = bounds(cx, &format!("entry-{}", keys.last().unwrap())).expect("the last message shows at the end");
    assert!(last.bottom() <= composer.top(), "the last message ends above the composer: {last:?}, {composer:?}");

    // A little up: the messages go on under the composer.
    view.read_with(cx, |view, _| view.list().scroll_by(px(-120.)));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let under = keys.iter().filter_map(|key| bounds(cx, &format!("entry-{key}"))).any(|entry| entry.bottom() > composer.top() + px(40.) && entry.top() < composer.bottom());
    assert!(under, "what's read is drawn under the composer, not cut off at its top");
}

/// An earlier page that ends in the middle of what the agent did: the steps at the top of what was
/// shown go into the group the page started, and the reader stays where they were reading.
#[gpui::test]
fn an_earlier_page_that_starts_a_group_keeps_the_readers_place(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    open_session(&workspace, "ses_signup", cx);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let step = |id: &str, at: f64, content: serde_json::Value| {
        let mut row = json!({ "type": "assistant", "id": id, "time": { "created": at, "completed": at + 1.0 }, "content": content });
        if id != "c" {
            let parts = if id == "a" { vec![1] } else { vec![0, 1] };
            row["metadata"]["kuvo"]["stepGroups"] = json!([{ "key": "a#1", "parts": parts, "line": "Read 3 files" }]);
        }
        row
    };
    let read = |id: &str, file: &str| json!({ "type": "tool", "id": id, "name": "read", "state": { "status": "completed", "input": { "filePath": file } } });
    let words: String = (0..40).map(|n| format!("Line {n} of what it found.\n\n")).collect();
    let messages = |list: serde_json::Value| -> Vec<Message> {
        let mut newest_first: Vec<Message> = serde_json::from_value(list).unwrap();
        newest_first.reverse();
        newest_first
    };
    let mut conversation = kuvo_box::Conversation::new("ses_signup", Where::Engine);
    conversation.catch_up(messages(json!([step("b", 20.0, json!([read("c2", "/p/b.ts"), read("c3", "/p/c.ts")])), step("c", 30.0, json!([{ "type": "text", "text": words }]))])), Some("cursor".into()), &[], Some(false));
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation.clone()), cx));
    cx.run_until_parked();
    // Reading up, at the top.
    view.read_with(cx, |view, _| view.list().list_state().scroll_to(gpui::ListOffset { item_ix: 1, offset_in_item: px(0.) }));
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert!(!view.read_with(cx, |view, _| view.list().is_following()));
    // The page before: its step's tool goes on with the ones shown, as one group.
    conversation.take_earlier(messages(json!([step("a", 10.0, json!([{ "type": "text", "text": "Looking." }, read("c1", "/p/a.ts")]))])), None);
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation), cx));
    cx.run_until_parked();
    let (keys, items) = view.read_with(cx, |view, _| (view.entries().iter().map(|entry| entry.key().to_owned()).collect::<Vec<_>>(), view.list().item_count()));
    assert_eq!(keys, ["a", "a#1", "c", "count-a#1"]);
    assert_eq!(items, 4);
    assert!(!view.read_with(cx, |view, _| view.list().is_following()), "not thrown to the end");
}

/// One sign of work, in one place: a command that starts or ends draws no row of its own and moves
/// nothing.
#[gpui::test]
fn one_line_says_its_at_work_while_commands_come_and_go(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    open_session(&workspace, "ses_signup", cx);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let shell = |id: &str, status: &str| json!({ "type": "tool", "id": id, "name": "bash", "state": { "status": status, "input": { "command": "npm test" } } });
    let show = |content: serde_json::Value, cx: &mut VisualTestContext| {
        let step = json!({ "type": "assistant", "id": "s1", "time": { "created": 10.0 }, "content": content });
        let mut page = json!({ "data": [step] });
        kuvo_box::queue::word_turns(&mut page);
        let messages: Vec<Message> = serde_json::from_value(page["data"].take()).unwrap();
        let mut conversation = kuvo_box::Conversation::new("ses_signup", Where::Engine);
        conversation.working_title = Some("Working…".into());
        conversation.catch_up(messages, None, &[], Some(true));
        view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation), cx));
        cx.run_until_parked();
    };

    show(json!([shell("c1", "completed"), shell("c2", "running")]), cx);
    let line = bounds(cx, "working-row").expect("it says it's at work");
    assert!(bounds(cx, "tool-s1:1").is_none(), "no row for the command");

    show(json!([shell("c1", "completed"), shell("c2", "completed")]), cx);
    assert_eq!(bounds(cx, "working-row"), Some(line), "the same line, where it was");
}

#[gpui::test]
fn a_run_streams_into_the_conversation_and_its_end_shows(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    open_session(&workspace, "ses_signup", cx);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    // At work on a command: the one line at the end says so.
    assert!(bounds(cx, "working-row").is_some(), "at work: it says so at the end");

    // Words stream in: the step grows, and the list keeps following it.
    let mut conversation = read_now(&client, "ses_signup").unwrap();
    conversation.apply(&json!({ "type": "session.text.delta", "data": { "sessionID": "ses_signup", "assistantMessageID": "msg_s5", "ordinal": 0, "delta": " now. All 14 pass." } }));
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation.clone()), cx));
    cx.run_until_parked();
    let streamed = view.read_with(cx, |view, _| {
        view.entries().iter().find_map(|entry| match entry {
            Entry::Words { step, parts, .. } if step.id == "msg_s5" => parts.iter().find_map(|n| match &step.content[*n] {
                Content::Text(text) => Some(text.clone()),
                _ => None,
            }),
            _ => None,
        })
    });
    assert!(streamed.unwrap().ends_with("checking the lint now. All 14 pass."));
    assert!(view.read_with(cx, |view, _| view.list().is_following()));
    let step = bounds(cx, "entry-msg_s5#5").unwrap();
    let running = bounds(cx, "working-row").unwrap();
    assert!(step.bottom() <= running.top());

    // The run ends: Working goes, and the composer's Send is back.
    conversation.apply(&json!({ "type": "session.execution.succeeded", "data": { "sessionID": "ses_signup" } }));
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation), cx));
    cx.run_until_parked();
    assert!(bounds(cx, "entry-working").is_none());
    let items = view.read_with(cx, |view, _| (view.entries().len(), view.list().item_count()));
    assert_eq!(items.0, items.1);
}

#[gpui::test]
fn a_conversation_that_isnt_there_says_so(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_missing", window, cx));
    cx.run_until_parked();
    let problem = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).problem().cloned());
    // In the box's words, as it says it.
    assert_eq!(problem, Some(kuvo::conversation::Problem::Gone("That conversation isn’t there any more.".into())));
}


/// A conversation of the coding agents' while they're down says the box's sentence as it is, with
/// its Try Again; while they restart, nothing (what's shown stays, and it's read again).
#[gpui::test]
fn the_coding_agents_down_are_said_over_the_composer_and_restarting_isnt(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let problem = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).problem().cloned());
    // One the coding agents have (its box's list says so), asked of them while they restart: no error.
    stand_in.add_agent_session("ses_agent");
    stand_in.agents_restarting();
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_agent", window, cx));
    cx.run_until_parked();
    assert_eq!(problem(&workspace, cx), None);
    assert!(bounds(cx, "conversation-problem-action").is_none());

    // Down: the box's sentence, as it is, with Try Again, which posts the box's route.
    stand_in.agents_running(false);
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_agent", window, cx));
    cx.run_until_parked();
    let Some(kuvo::conversation::Problem::Failed(words, Some(action))) = problem(&workspace, cx) else { panic!("{:?}", problem(&workspace, cx)) };
    assert_eq!((words.as_str(), action.label.as_str()), ("The coding agents haven't started.", "Try Again"));
    let again = bounds(cx, "conversation-problem-action").expect("Try Again");
    cx.simulate_click(again.center(), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(stand_in.seen_at("POST", "kuvo/agents/start").len(), 1);
    assert_eq!(problem(&workspace, cx), None, "running: the line goes, and it's read again");

    // Over a conversation already shown: the line above the composer, then gone as they restart.
    open_session(&workspace, "ses_limits", cx);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let down = br#"{"message":"The coding agents didn't finish starting.","reason":"agentsDown","action":{"label":"Try Again","route":"kuvo/agents/start"}}"#;
    view.update(cx, |view, cx| view.take(ConversationUpdate::Failed(kuvo_box::Error::Refused(kuvo_box::Refusal::from_answer(503, down))), cx));
    cx.run_until_parked();
    assert!(bounds(cx, "conversation-problem").is_some() && bounds(cx, "conversation-problem-action").is_some());
    // The one notice over the composer (#339), its glyph and its Try Again in it.
    let notice = bounds(cx, "conversation-problem").unwrap();
    assert!(bounds(cx, "conversation-problem-icon").is_some_and(|icon| notice.contains(&icon.center())));
    assert!(bounds(cx, "conversation-problem-action").is_some_and(|action| notice.contains(&action.center())));
    let restarting = br#"{"message":"The coding agents are restarting. This takes a few seconds.","reason":"agentsRestarting"}"#;
    view.update(cx, |view, cx| view.take(ConversationUpdate::Failed(kuvo_box::Error::Refused(kuvo_box::Refusal::from_answer(503, restarting))), cx));
    cx.run_until_parked();
    assert!(bounds(cx, "conversation-problem").is_none());
    assert!(!view.read_with(cx, |view, _| view.entries().is_empty()), "what was shown stays");
}

#[gpui::test]
fn a_draft_stays_with_its_conversation(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    let limits = open_session(&workspace, "ses_limits", cx);
    cx.simulate_input("Half a thought");
    open_session(&workspace, "ses_recipes", cx);
    let again = open_session(&workspace, "ses_limits", cx);
    assert_eq!(again, limits);
    assert_eq!(typed(&again, cx).0, "Half a thought");
}

#[gpui::test]
fn a_new_session_whose_message_didnt_go_opens_with_it_and_why(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    stand_in.refuse_sends("The engine refused this message.");
    let field = workspace.read_with(cx, |workspace, cx| workspace.landing().read(cx).field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_input("Add a health check route");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let opened = workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)).expect("the new session opens");
    assert!(opened.starts_with("ses_new"));
    let composer = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).composer().clone());
    assert!(composer.read_with(cx, |composer, _| composer.outgoing().iter().any(|message|
        message.words == "Add a health check route" && message.failed.as_deref() == Some("The engine refused this message."))));
}

#[gpui::test]
fn with_no_model_to_run_a_new_session_waits_for_one(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.nothing_runs();
    let (workspace, cx) = open(cx, stand_in.clone());
    let landing = workspace.read_with(cx, |workspace, _| workspace.landing().clone());
    assert!(landing.read_with(cx, |composer, _| composer.needs_model()));
    let field = landing.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_input("Anything");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(stand_in.seen_at("POST", "kuvo/sessions").is_empty(), "nothing started");
    assert_eq!(typed(&landing, cx).0, "Anything");
}

#[gpui::test]
fn a_conversations_model_menu_offers_its_own_sides_models(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    // An engine conversation: the coding agents' models (another side) aren't offered in place.
    let composer = open_session(&workspace, "ses_limits", cx);
    let (offered, left_out, efforts) = composer.read_with(cx, |composer, _| {
        (composer.menu_models().iter().map(|model| model.id.clone()).collect::<Vec<_>>(), composer.left_out(), composer.efforts())
    });
    assert_eq!(offered, ["claude-opus-5-5", "claude-sonnet-5-5", "gpt-6", "gemini-3-pro"]);
    assert!(left_out);
    // Its efforts, as the box offers them with it.
    assert_eq!(efforts, ["low", "medium", "high", "max"]);
    // A new one may start on any, the agents' too.
    let landing = workspace.read_with(cx, |workspace, _| workspace.landing().clone());
    assert!(landing.read_with(cx, |composer, _| composer.menu_models().iter().any(|model| model.provider_id == "claude-code")));
}

#[gpui::test]
fn an_unverified_agent_catalog_is_left_out_and_the_conversation_chip_stays(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let composer = open_session(&workspace, "ses_limits", cx);
    let landing = workspace.read_with(cx, |workspace, _| workspace.landing().clone());
    assert!(landing.read_with(cx, |composer, _| composer.menu_models().iter().any(|model| model.provider_id == "claude-code")));
    // The bridge starts again without confirming which accounts are in use.
    stand_in.agents_known(false);
    stand_in.models_readable(false);
    composer.update(cx, |composer, cx| composer.read_models(cx));
    landing.update(cx, |composer, cx| composer.read_models(cx));
    cx.run_until_parked();
    // The picker leaves out the unverified catalog, while the conversation keeps its model chip.
    assert!(landing.read_with(cx, |composer, _| composer.menu_models().iter().all(|model| model.provider_id != "claude-code")));
    assert_eq!(composer.read_with(cx, |composer, _| composer.chip_label()), Some("Claude Opus 5.5".to_owned()));
    assert_eq!(composer.read_with(cx, |composer, _| composer.efforts()).len(), 4);
}

#[gpui::test]
fn a_model_that_changed_elsewhere_is_read_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let composer = open_session(&workspace, "ses_limits", cx);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    // Its account has other models since another computer signed in: the box hears its accounts changed.
    stand_in.set_model_state("ses_limits", json!({ "model": { "providerID": "anthropic", "id": "claude-opus-5-5" }, "name": "Claude Opus 5.5", "runs": false, "missing": "gone", "choose": true, "account": { "id": "anthropic", "name": "Anthropic" }, "refusal": "Claude Opus 5.5 is no longer among Anthropic’s models: choose another model.", "action": { "do": "choose", "label": "Choose a Model", "help": "Choose another model" } }));
    let mut conversation = read_now(&client, "ses_limits").unwrap();
    conversation.apply(&json!({ "type": "integration.updated", "data": {} }));
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation), cx));
    cx.run_until_parked();
    // Read again: a message on it is kept, saying what to do.
    cx.simulate_input("Use Redis");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_limits/send").is_empty());
    assert!(composer.read_with(cx, |composer, _| composer.outgoing().iter().any(|message|
        message.words == "Use Redis" && message.failed.as_deref() == Some("Claude Opus 5.5 is no longer among Anthropic’s models: choose another model."))));
}

#[gpui::test]
fn a_landing_send_starting_with_slash_goes_to_the_new_conversation_as_written(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let landing = workspace.read_with(cx, |workspace, _| workspace.landing().clone());
    let field = landing.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_input("/loop now and then");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    // The session started, with the words as its first message; both composers are empty.
    let composer = workspace.read_with(cx, |workspace, cx| workspace.conversation().expect("opened").read(cx).composer().clone());
    assert_eq!(typed(&composer, cx), (String::new(), None));
    assert_eq!(typed(&landing, cx), (String::new(), None));
    let sent = stand_in.seen().into_iter().filter(|seen| seen.method == "POST" && seen.path.ends_with("/send")).filter_map(|seen| seen.body).collect::<Vec<_>>();
    assert_eq!(sent.last().map(|body| body["words"].clone()), Some(json!("/loop now and then")));
}

#[gpui::test]
fn the_landing_project_doesnt_move_while_you_write(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let website = StartIn::Project("/Users/sam/Projects/website".into());
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.landing_place()), website);
    // A session in API works on: API is now the newest project.
    stand_in.set_facts("ses_webhook", |facts| facts["updated"] = json!(NOW + 60_000.0));
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    let mut listing = kuvo_box::Listing::new();
    listing.take(client.session_list(None).unwrap());
    workspace.update(cx, |workspace, cx| workspace.take_list(kuvo_box::ListUpdate::Listing(listing), cx));
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.landing_place()), website, "it stays while you write");
    // Opened again, it starts in the newest.
    workspace.update_in(cx, |workspace, window, cx| workspace.new_session(None, window, cx));
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.landing_place()), StartIn::Project("/Users/sam/Projects/api".into()));
}

/// Opens `session`, which waits on you, as you'd come to it: the keyboard goes where it's drawn.
fn open_asking(workspace: &Entity<Workspace>, session: &str, cx: &mut VisualTestContext) -> (Entity<kuvo::conversation::ConversationView>, Entity<kuvo::ask_card::AskCard>) {
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once(session, window, cx));
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let card = view.read_with(cx, |view, _| view.asks().clone());
    (view, card)
}

/// What waits in `ses_limits` is `asks` now, and its card hears so, as its follow says it.
fn tell_asks(stand_in: &StandIn, card: &Entity<kuvo::ask_card::AskCard>, asks: Vec<serde_json::Value>, cx: &mut VisualTestContext) {
    stand_in.set_asks("ses_limits", asks);
    let asks = BoxClient::new(stand_in.clone()).asks("ses_limits").unwrap();
    card.update(cx, |card, cx| card.take(asks, cx));
    cx.run_until_parked();
}

/// Whether the keyboard is on the card (or its line).
fn card_has_keys(card: &Entity<kuvo::ask_card::AskCard>, cx: &mut VisualTestContext) -> bool {
    let focus = card.read_with(cx, |card, cx| gpui::Focusable::focus_handle(card, cx));
    cx.update(|window, cx| focus.contains_focused(window, cx))
}

/// Whether the keyboard is in the message box.
fn box_has_keys(view: &Entity<kuvo::conversation::ConversationView>, cx: &mut VisualTestContext) -> bool {
    let field = view.read_with(cx, |view, cx| view.composer().read(cx).field().clone());
    cx.update(|window, cx| field.focus_handle(cx).is_focused(window))
}

/// From the message box to the card, and the moment it waits before its keys answer.
fn to_card(cx: &mut VisualTestContext) {
    cx.simulate_keystrokes("shift-tab");
    cx.run_until_parked();
    quiet(cx);
}

/// The moment a card waits, still, before its keys answer.
fn quiet(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(kuvo::ask_card::QUIET);
    cx.run_until_parked();
}

#[gpui::test]
fn integration_form_sends_typed_answers_and_returns_the_keyboard(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_asks("ses_limits", vec![json!({
        "session":"ses_limits", "id":"ticket", "kind":"elicitation", "mode":"form",
        "server":"tickets", "title":"tickets", "message":"assign", "dismiss":true,
        "fields":[
            {"key":"number","type":"integer","minimum":1,"required":true},
            {"key":"urgent","type":"boolean","default":false,"required":false},
            {"key":"team","type":"enum","required":true,"default":"ops",
             "options":[{"value":"eng","label":"T1"},{"value":"ops","label":"T2"}]},
            {"key":"note","type":"string","format":"password","required":false},
            {"key":"rate","type":"number","default":1.5,"required":false}
        ]
    })]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, _) = open_asking(&workspace, "ses_limits", cx);
    let replies = || stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/ticket");
    click(cx, "integration-send");
    assert!(replies().is_empty());
    click(cx, "integration-field-0");
    cx.simulate_input("0");
    cx.run_until_parked();
    assert!(bounds(cx, "integration-error-0").is_some());
    click(cx, "integration-send");
    assert!(replies().is_empty());
    click(cx, "integration-field-0");
    cx.simulate_keystrokes("backspace 4 2");
    cx.run_until_parked();
    assert!(bounds(cx, "integration-error-0").is_none());
    click(cx, "integration-field-1");
    click(cx, "integration-field-2");
    click(cx, "menu-item-T1");
    click(cx, "integration-field-3");
    cx.simulate_input("sample");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("sentinel".into()));
    cx.simulate_keystrokes("secondary-a secondary-c");
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("sentinel"));
    click(cx, "integration-send");
    assert_eq!(replies().len(), 1);
    assert_eq!(replies()[0].body, Some(json!({"answer":"accept","answers":{
        "number":42,"urgent":true,"team":"eng","note":"sample","rate":1.5
    }})));
    assert!(bounds(cx, "ask-card").is_none());
    assert!(bounds(cx, "composer-card").is_some());
    let field = view.read_with(cx, |view, cx| view.composer().read(cx).field().clone());
    assert!(cx.update(|window, cx| field.focus_handle(cx).is_focused(window)));
}

#[gpui::test]
fn integration_links_can_open_or_decline_and_other_requests_only_dismiss(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let link = |id| json!({"session":"ses_limits","kind":"elicitation","mode":"url","id":id,
        "server":"tickets","message":"login","title":"tickets","url":"https://tickets.example/login","dismiss":true});
    stand_in.set_asks("ses_limits", vec![link("a"),link("b"),link("c"),
        json!({"session":"ses_limits","kind":"other","id":"d","message":"login","title":"tickets","dismiss":true})]);
    let (workspace, cx) = open(cx, stand_in.clone());
    open_asking(&workspace, "ses_limits", cx);
    let reply = |id| stand_in.seen_at("POST", &format!("kuvo/sessions/ses_limits/asks/{id}"))[0].body.clone();
    assert!(bounds(cx, "integration-url").is_some());
    click(cx, "integration-open");
    assert_eq!(cx.opened_url().as_deref(), Some("https://tickets.example/login"));
    assert_eq!(reply("a"), Some(json!({"answer":"accept"})));
    settled(cx);
    click(cx, "integration-decline");
    assert_eq!(reply("b"), Some(json!({"answer":"decline"})));
    settled(cx);
    click(cx, "integration-decline");
    assert_eq!(reply("c"), Some(json!({"answer":"decline"})));
    settled(cx);
    for id in ["integration-url","integration-open","integration-decline","integration-send"] {
        assert!(bounds(cx, id).is_none());
    }
    click(cx, "ask-dismiss");
    assert_eq!(reply("d"), Some(json!({"dismiss":true})));
}

#[gpui::test]
fn a_permission_shows_over_the_message_box_and_is_answered_through_the_box(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::redis_permission()]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, card) = open_asking(&workspace, "ses_limits", cx);
    let answers = || stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/per_redis");

    // The card is over the message box, which keeps its place and the keyboard.
    let (at, composer) = (bounds(cx, "ask-card").expect("the card"), bounds(cx, "composer-card").expect("the message box"));
    assert!(at.bottom() <= composer.top(), "{at:?} {composer:?}");
    assert!(bounds(cx, "ask-waits").is_some(), "something stands still for it");
    assert!(box_has_keys(&view, cx));

    // Shift+Tab goes to it, Escape folds it to its line and answers nothing, and the keyboard is
    // the message box's again.
    to_card(cx);
    assert!(card_has_keys(&card, cx));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(bounds(cx, "ask-card").is_none() && bounds(cx, "ask-stack").is_some());
    assert!(box_has_keys(&view, cx));
    assert!(answers().is_empty());

    // From the line and back into the card, to its line for your words.
    to_card(cx);
    click(cx, "ask-choice-instead");
    assert!(bounds(cx, "ask-instead").is_some());
    // A number typed there is words, never an answer (pressed as keys, as the keyboard sends them).
    cx.simulate_keystrokes("1 2 space");
    cx.run_until_parked();
    assert!(answers().is_empty(), "nothing was answered");
    cx.simulate_input("Use the redis package we already have");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(answers().last().and_then(|seen| seen.body.clone()), Some(json!({ "answer": "instead", "message": "12 Use the redis package we already have" })));

    // Answered: the keyboard is back in the message box.
    assert!(bounds(cx, "ask-card").is_none());
    assert!(box_has_keys(&view, cx));
}

/// On the message box stands one block, as wide as the box: the folded question first, then what
/// waits, each a row of the same height with its last icon in one column. Open, the question is a
/// card above that block.
#[gpui::test]
fn a_folded_question_and_what_waits_are_rows_of_one_block(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::redis_permission()]);
    stand_in.set_queue("ses_limits", (0..6).map(|n| json!({ "id": format!("q{n}"), "words": "Then the docs", "files": [], "from": null, "on": "engine", "delivery": "queue", "held": false })).collect());
    let (workspace, cx) = open(cx, stand_in.clone());
    let (_, card) = open_asking(&workspace, "ses_limits", cx);
    let at = |cx: &mut VisualTestContext, name: &str| bounds(cx, name).unwrap_or_else(|| panic!("{name}"));

    let (question, block) = (at(cx, "ask-card"), at(cx, "on-box"));
    assert!(question.bottom() < block.top(), "a card, apart from the block: {question:?} {block:?}");
    assert!(bounds(cx, "ask-stack").is_none());

    card.update(cx, |card, cx| card.fold(cx));
    cx.run_until_parked();
    assert!(bounds(cx, "ask-card").is_none());
    let (block, line, first, second, composer) = (at(cx, "on-box"), at(cx, "ask-stack"), at(cx, "queued-q0"), at(cx, "queued-q1"), at(cx, "composer-card"));
    assert_eq!((block.left(), block.right()), (composer.left(), composer.right()), "as wide as the box");
    assert!(block.top() < composer.top() && block.bottom() > composer.top(), "it stands on the box: {block:?} {composer:?}");
    for row in [first, second] {
        assert_eq!((row.left(), row.right(), row.size.height), (line.left(), line.right(), line.size.height));
    }
    assert_eq!((line.bottom(), first.bottom()), (first.top(), second.top()), "one under the other");

    // The messages scroll under the question's row, which stays.
    let queue = at(cx, "queue");
    assert!(queue.size.height < line.size.height * 5., "not all six at once: {queue:?}");
    cx.simulate_event(gpui::ScrollWheelEvent { position: second.center(), delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-64.))), ..Default::default() });
    cx.run_until_parked();
    assert!(at(cx, "queued-q1").top() < second.top(), "they scrolled");
    assert_eq!(at(cx, "ask-stack"), line);
}

/// However long a question's text is, its card takes about half the chat: the text scrolls, and
/// what answers it stays in sight. A short one is as tall as it needs.
#[gpui::test]
fn a_long_question_scrolls_inside_its_card_and_keeps_its_choices_in_sight(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, card) = open_asking(&workspace, "ses_cms", cx);
    let long = "Each of the 214 posts gets a new address, and other sites still link to the old ones. ".repeat(40);
    let ask = |words: &str, count: usize| {
        let mut form = kuvo::stand_in::cms_question();
        form["questions"][0]["question"] = json!(words);
        for n in 1..count {
            let mut next = form["questions"][0].clone();
            next["key"] = json!(format!("q{n}"));
            form["questions"].as_array_mut().unwrap().push(next);
        }
        form
    };
    let mut as_short = None;
    for (height, count) in [(1100., 1), (600., 1), (1100., 3), (600., 3)] {
        cx.simulate_resize(size(px(1200.), px(height)));
        let mut show = |asks: Vec<serde_json::Value>, cx: &mut VisualTestContext| {
            let asks: kuvo_box::asks::Asks = serde_json::from_value(json!({ "asks": asks })).unwrap();
            view.update(cx, |view, cx| view.take_asks(asks, cx));
            card.update_in(cx, |card, window, cx| card.open(window, cx));
            cx.run_until_parked();
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        };
        show(vec![], cx);
        show(vec![ask(&long, count)], cx);
        let shown = bounds(cx, "ask-card").expect("the card");
        assert!(shown.size.height <= px(height / 2.), "{count} at {height}: {shown:?}");
        for name in ["ask-option-0", "ask-option-2", "ask-dismiss"] {
            let answer = bounds(cx, name).unwrap_or_else(|| panic!("{name}"));
            assert!(answer.top() >= shown.top() && answer.bottom() <= shown.bottom(), "{name}, {count} at {height}: {answer:?} in {shown:?}");
        }
        show(vec![], cx);
        show(vec![ask("Keep the old URLs?", 1)], cx);
        let short = bounds(cx, "ask-card").unwrap().size.height;
        assert_eq!(short, *as_short.get_or_insert(short), "a short one is as tall as its words, whatever the window");
        assert!(short < px(300.), "{short:?}");
    }
}

/// What's written in the message box is a message: a card that comes meanwhile is one line, and
/// writing folds one that's open.
#[gpui::test]
fn an_ask_never_takes_the_keyboard_and_folds_while_you_write(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, _) = open_asking(&workspace, "ses_limits", cx);
    let ask = |id: &str| {
        let mut ask = kuvo::stand_in::redis_permission();
        ask["id"] = json!(id);
        ask
    };
    let take = |asks: Vec<serde_json::Value>, cx: &mut VisualTestContext| {
        let asks: kuvo_box::asks::Asks = serde_json::from_value(json!({ "asks": asks })).unwrap();
        view.update(cx, |view, cx| view.take_asks(asks, cx));
        cx.run_until_parked();
    };
    assert!(box_has_keys(&view, cx));
    cx.simulate_input("And write a test");
    cx.run_until_parked();
    take(vec![ask("one")], cx);
    assert!(bounds(cx, "ask-card").is_none() && bounds(cx, "ask-stack").is_some(), "it comes as its line");
    assert!(box_has_keys(&view, cx));
    cx.simulate_keystrokes("1 enter");
    cx.run_until_parked();
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/one").is_empty());

    // Nothing being written, one more opens the card, and the first letter folds it.
    take(vec![ask("one"), ask("two")], cx);
    assert!(bounds(cx, "ask-card").is_some());
    assert!(box_has_keys(&view, cx));
    cx.simulate_input("y");
    cx.run_until_parked();
    assert!(bounds(cx, "ask-card").is_none() && bounds(cx, "ask-stack").is_some());

    // It opens itself only once: neither the same asks again nor the conversation opened again do.
    cx.simulate_keystrokes("backspace");
    take(vec![ask("one"), ask("two")], cx);
    assert!(bounds(cx, "ask-card").is_none());
    click(cx, "ask-stack");
    assert!(bounds(cx, "ask-card").is_some());
}

/// Every answer is a button Tab comes to.
#[gpui::test]
fn a_cards_answers_are_reached_with_tab_and_pressed_with_return(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::redis_permission()]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (_, card) = open_asking(&workspace, "ses_limits", cx);
    let answers = || stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/per_redis");
    to_card(cx);
    let press = |cx: &mut VisualTestContext| {
        cx.simulate_keystrokes("enter");
        cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
        cx.run_until_parked();
    };
    // The first of its buttons: the fold.
    cx.simulate_keystrokes("tab");
    assert!(card_has_keys(&card, cx));
    press(cx);
    assert!(answers().is_empty(), "Return is the button's, not the card's");
    assert!(bounds(cx, "ask-stack").is_some());
    to_card(cx);
    // Fold, Instead, Don't Allow.
    cx.simulate_keystrokes("tab tab tab");
    press(cx);
    assert_eq!(answers().last().and_then(|seen| seen.body.clone()), Some(json!({ "answer": "reject" })));
}

/// Return gives the answer the box marks it with, Escape none, and the card says where it is in
/// the box's words (#5617): the app picks no default of its own.
#[gpui::test]
fn a_cards_keys_give_the_answers_its_box_marks(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut marked = kuvo::stand_in::redis_permission();
    marked["keys"] = json!({ "return": "reject", "escape": "once" });
    marked["of"] = json!("First of two");
    let mut second = kuvo::stand_in::redis_permission();
    second["id"] = json!("per_push");
    stand_in.set_asks("ses_limits", vec![marked, second]);
    let (workspace, cx) = open(cx, stand_in.clone());
    open_asking(&workspace, "ses_limits", cx);
    assert!(bounds(cx, "ask-pager").is_some());
    to_card(cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/per_redis").is_empty(), "Escape only folds");
    to_card(cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let answered = stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/per_redis");
    assert_eq!(answered.last().and_then(|seen| seen.body.clone()), Some(json!({ "answer": "reject" })));
}

#[gpui::test]
fn a_cards_keys_wait_until_its_been_still_a_moment_and_a_held_key_answers_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut second = kuvo::stand_in::redis_permission();
    second["id"] = json!("per_push");
    second["command"] = json!("git push origin rate-limits");
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::redis_permission(), second]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (_, card) = open_asking(&workspace, "ses_limits", cx);
    assert_eq!(card.read_with(cx, |card, _| card.place().words()), Some("1 of 2".into()));

    // As the keyboard comes to it, a key (a Return meant for the message box) answers nothing.
    cx.simulate_keystrokes("shift-tab enter");
    cx.run_until_parked();
    assert!(card_has_keys(&card, cx));
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/per_redis").is_empty());

    // Typing keeps it waiting, and a number is no answer to a permission.
    quiet(cx);
    cx.simulate_keystrokes("1 s t e p");
    cx.executor().advance_clock(kuvo::ask_card::QUIET / 2);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/per_redis").is_empty());

    // Still a moment: Return, Allow Once, for the first; the second shows next.
    quiet(cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let answered = stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/per_redis");
    assert_eq!(answered.last().and_then(|seen| seen.body.clone()), Some(json!({ "answer": "once" })));
    assert_eq!(card.read_with(cx, |card, _| card.place().shown().map(str::to_owned)), Some("per_push".into()));

    // Return held down, repeating, doesn't answer the one that took its place: neither at once, nor
    // after a moment.
    let held = gpui::KeyDownEvent { keystroke: gpui::Keystroke::parse("enter").unwrap(), is_held: true, prefer_character_input: false };
    cx.simulate_event(held.clone());
    quiet(cx);
    cx.simulate_event(held);
    cx.run_until_parked();
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/per_push").is_empty());
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let answered = stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/per_push");
    assert_eq!(answered.last().and_then(|seen| seen.body.clone()), Some(json!({ "answer": "once" })));
}

#[gpui::test]
fn a_key_meant_for_an_ask_answered_elsewhere_doesnt_answer_the_one_that_takes_its_place(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut second = kuvo::stand_in::redis_permission();
    second["id"] = json!("per_push");
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::redis_permission(), second.clone()]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, card) = open_asking(&workspace, "ses_limits", cx);
    to_card(cx);

    // The first is answered on the phone while the keyboard is in it: it stays where it is, says
    // so, and a Return meant for it answers nothing.
    stand_in.set_asks("ses_limits", vec![second]);
    let asks = workspace.read_with(cx, |workspace, _| workspace.client().asks("ses_limits").unwrap());
    view.update(cx, |view, cx| view.take_asks(asks, cx));
    cx.run_until_parked();
    assert_eq!(card.read_with(cx, |card, _| card.place().shown().map(str::to_owned)).as_deref(), Some("per_redis"));
    assert!(bounds(cx, "ask-said").is_some() && bounds(cx, "ask-choice-once").is_none());
    quiet(cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/per_redis").is_empty());
    // Closed, the second takes its place, and a Return pressed as it does answers nothing.
    click(cx, "ask-close");
    assert!(!card.read_with(cx, |card, cx| card.takes_keys(cx)));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/per_push").is_empty());
    // Once it's been there a moment, Return answers it.
    quiet(cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let answered = stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/per_push");
    assert_eq!(answered.last().and_then(|seen| seen.body.clone()), Some(json!({ "answer": "once" })));
}

/// Answers the first of two asks, the box's word that it's gone coming `before` its own reply or
/// after it; either way the second shows, and takes no key until it's been there a moment.
fn answer_racing_the_boxs_word(before: bool, cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut second = kuvo::stand_in::redis_permission();
    second["id"] = json!("per_push");
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::redis_permission(), second.clone()]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, card) = open_asking(&workspace, "ses_limits", cx);
    to_card(cx);
    let gone: kuvo_box::asks::Asks = serde_json::from_value(json!({ "asks": [second] })).unwrap();
    // Allow Once, pressed: its reply is on its way until the window runs on.
    card.update_in(cx, |card, window, cx| card.choose(0, window, cx));
    if before {
        view.update(cx, |view, cx| view.take_asks(gone.clone(), cx));
    }
    cx.run_until_parked();
    if !before {
        view.update(cx, |view, cx| view.take_asks(gone, cx));
        cx.run_until_parked();
    }
    assert_eq!(stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/per_redis").len(), 1);
    assert_eq!(card.read_with(cx, |card, _| card.place().shown().map(str::to_owned)), Some("per_push".into()));
    assert!(card.read_with(cx, |card, _| card.failed().is_none()), "nothing said of the next one");
    // Its keys wait (whichever came first), then the first key pressed answers it: none is
    // swallowed by what became of the one before.
    assert!(!card.read_with(cx, |card, cx| card.takes_keys(cx)));
    quiet(cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/per_push").len(), 1);
}

#[gpui::test]
fn your_answer_whose_reply_comes_after_the_boxs_word_leaves_the_next_ask_as_it_should_be(cx: &mut TestAppContext) {
    answer_racing_the_boxs_word(true, cx);
}

#[gpui::test]
fn your_answer_whose_reply_comes_before_the_boxs_word_leaves_the_next_ask_as_it_should_be(cx: &mut TestAppContext) {
    answer_racing_the_boxs_word(false, cx);
}

#[gpui::test]
fn after_an_answer_in_your_own_words_the_next_card_has_the_keyboard(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut second = kuvo::stand_in::redis_permission();
    second["id"] = json!("per_push");
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::redis_permission(), second]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (_, card) = open_asking(&workspace, "ses_limits", cx);
    to_card(cx);
    // Something Else…, in your words.
    click(cx, "ask-choice-instead");
    cx.simulate_input("Not yet");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(card.read_with(cx, |card, _| card.place().shown().map(str::to_owned)), Some("per_push".into()));
    // The next card has the keyboard: its Return, once it's been still, answers it.
    assert!(card_has_keys(&card, cx));
    quiet(cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let answered = stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/per_push");
    assert_eq!(answered.last().and_then(|seen| seen.body.clone()), Some(json!({ "answer": "once" })));
}

/// An ask nobody's at just goes as it's answered elsewhere: there's nothing to close.
#[gpui::test]
fn an_ask_answered_elsewhere_goes_by_itself_unless_someone_is_at_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::redis_permission()]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, card) = open_asking(&workspace, "ses_limits", cx);
    let none = || serde_json::from_value::<kuvo_box::asks::Asks>(json!({ "asks": [] })).unwrap();
    view.update(cx, |view, cx| view.take_asks(none(), cx));
    cx.run_until_parked();
    assert!(!card.read_with(cx, |card, _| card.is_asking()));

    // Under the pointer it stays, and folding it lets it go too.
    let asks = workspace.read_with(cx, |workspace, _| workspace.client().asks("ses_limits").unwrap());
    view.update(cx, |view, cx| view.take_asks(asks, cx));
    cx.run_until_parked();
    let at = bounds(cx, "ask-line").expect("who asks").center();
    cx.simulate_mouse_move(at, None, Modifiers::default());
    view.update(cx, |view, cx| view.take_asks(none(), cx));
    cx.run_until_parked();
    assert!(bounds(cx, "ask-close").is_some());
    click(cx, "ask-collapse");
    assert!(!card.read_with(cx, |card, _| card.is_asking()), "folded, it goes");
}

/// While the computer that asks is away, its card can be read, and nothing on it can be pressed;
/// back again, it's answered as before.
#[gpui::test]
fn a_card_rests_while_its_computer_is_away(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let devbox = stand_in.peer_box("key_devbox").unwrap();
    let mut ask = kuvo::stand_in::redis_permission();
    ask["session"] = json!("ses_releases");
    devbox.set_asks("ses_releases", vec![ask]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, _) = open_asking(&workspace, "ses_releases", cx);
    devbox.set_down(true);
    stand_in.setup_away("key_devbox", NOW - 5. * 60_000., false);
    let nearest = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    view.update(cx, |view, cx| view.read_again_now(&nearest, cx));
    cx.run_until_parked();
    let answers = || devbox.seen_at("POST", "kuvo/sessions/ses_releases/asks/per_redis").len() + stand_in.seen_at("POST", "kuvo/sessions/ses_releases/asks/per_redis").len();
    assert!(bounds(cx, "ask-said").is_some(), "it says why");
    click(cx, "ask-choice-once");
    to_card(cx);
    quiet(cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(answers(), 0);

    devbox.set_down(false);
    stand_in.set_away("key_devbox", false);
    let nearest = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    view.update(cx, |view, cx| view.read_again_now(&nearest, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "ask-said").is_none());
    click(cx, "ask-choice-once");
    assert_eq!(answers(), 1);
}

/// A computer whose Kuvo is from before every ask said the same things is asked and answered as
/// ever.
#[gpui::test]
fn asks_of_a_computer_from_before_the_one_shape_show_and_are_answered(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut code = json!({ "kind": "browser", "id": "browser_x", "title": "Sign in to x.com",
        "questions": [{ "key": "password", "question": "Password", "masked": true, "multiple": false, "required": true, "custom": true }] });
    let mut form = json!({ "id": "ticket", "kind": "elicitation", "mode": "form", "server": "tickets", "title": "Tickets", "message": "Which project?", "fields": [], "dismiss": true });
    code["session"] = json!("ses_limits");
    form["session"] = json!("ses_limits");
    let cards = [
        (kuvo::stand_in::redis_permission(), "per_redis", "ask-choice-once"),
        (kuvo::stand_in::vault_ask(), "q_redis", "ask-choice-once-itm_redis"),
        (code, "browser_x", "ask-dismiss"),
        (form, "ticket", "integration-send"),
    ];
    let cards = cards.map(|(mut ask, id, press)| {
        ask.as_object_mut().unwrap().remove("shown");
        (ask, id, press)
    });
    stand_in.set_asks_before_shown("ses_limits", cards.iter().map(|(ask, ..)| ask.clone()).collect());
    let (workspace, cx) = open(cx, stand_in.clone());
    let (_, card) = open_asking(&workspace, "ses_limits", cx);
    for (_, id, press) in &cards {
        assert_eq!(card.read_with(cx, |card, _| card.place().shown().map(str::to_owned)).as_deref(), Some(*id));
        click(cx, press);
        assert_eq!(stand_in.seen_at("POST", &format!("kuvo/sessions/ses_limits/asks/{id}")).len(), 1, "{id}");
        settled(cx);
    }
}

fn three_questions() -> StandIn {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut form = kuvo::stand_in::cms_question();
    for (key, question, multiple) in [("q1", "Which drafts?", true), ("q2", "When?", false)] {
        let mut next = form["questions"][0].clone();
        next["key"] = json!(key);
        next["question"] = json!(question);
        next["multiple"] = json!(multiple);
        next["required"] = json!(!multiple);
        form["questions"].as_array_mut().unwrap().push(next);
    }
    stand_in.set_asks("ses_cms", vec![form]);
    stand_in
}

/// A window tall enough for all of a long card, whose middle scrolls in a lower one.
fn tall(cx: &mut VisualTestContext) {
    cx.simulate_resize(size(px(1200.), px(1800.)));
    cx.run_until_parked();
}

/// Writes `words` for the question at `at`, in its own line.
fn own_words(at: usize, words: &str, cx: &mut VisualTestContext) {
    let name = |part: &str| if at == 0 { format!("ask-{part}") } else { format!("ask-{at}-{part}") };
    if bounds(cx, &name("other")).is_some() {
        click(cx, &name("other"));
    } else {
        click(cx, &name("words"));
    }
    cx.simulate_input(words);
    cx.run_until_parked();
}

/// A fresh conversation and draft store on each open. Only the computer's replies are scripted.
fn open_question<'a>(cx: &'a mut TestAppContext, folder: &std::path::Path, stand_in: &StandIn, computer: Option<&'static str>) -> (Entity<kuvo::conversation::ConversationView>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
        kuvo::unsent::init(folder.to_owned(), None, cx);
    });
    let client = BoxClient::new(stand_in.clone());
    let asks = client.asks("ses_cms").unwrap();
    let window = cx.add_window(move |_, cx| {
        let target = kuvo::composer::Target::Session { id: "ses_cms".into(), place: Where::Engine };
        let composer = cx.new(|cx| Composer::new(client.clone(), target, false, cx));
        kuvo::conversation::ConversationView::new(client.clone(), &client, computer, "ses_cms".into(), composer, false, cx)
    });
    let view = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(800.)));
    view.update(cx, |view, cx| view.take_asks(asks, cx));
    cx.run_until_parked();
    (view, cx)
}

fn close_question(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        kuvo::unsent::write_now(cx).unwrap();
        window.remove_window();
    });
    cx.run_until_parked();
}

#[gpui::test]
fn browser_sign_in_on_another_computer_never_restores_private_answers(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let viewer = StandIn::at(Replies::Never, NOW);
    let stand_in = viewer.peer_box("key_devbox").unwrap();
    stand_in.set_asks("ses_cms", vec![json!({
        "kind":"browser","id":"browser_x","session":"ses_cms","title":"x.com",
        "questions":[{"key":"password","question":"Password","masked":true,
            "multiple":false,"required":true,"custom":true}]
    })]);
    let follow = BoxClient::new(viewer.clone()).follow_peer_asks("ses_cms", "key_devbox");
    let Some(kuvo_box::follow::Followed::Now(shown)) = follow.next_blocking() else { panic!() };
    assert_eq!(shown.asks[0].id(), "browser_x");
    let answers = || stand_in.seen_at("POST", "kuvo/sessions/ses_cms/asks/browser_x");
    let (_, first) = open_question(cx, folder.path(), &stand_in, Some("key_devbox"));
    assert!(bounds(first, "ask-card").is_some());
    click(first, "ask-words");
    first.simulate_input("discard");
    close_question(first);
    let (_, again) = open_question(cx, folder.path(), &stand_in, Some("key_devbox"));
    click(again, "ask-answer");
    assert!(answers().is_empty());
    click(again, "ask-words");
    again.simulate_input("fixture");
    click(again, "ask-answer");
    assert_eq!(answers()[0].body, Some(json!({"answers":{"password":"fixture"}})));
    assert!(viewer.seen_at("POST", "kuvo/sessions/ses_cms/asks/browser_x").is_empty());
    let Some(kuvo_box::follow::Followed::Now(done)) = follow.next_blocking() else { panic!() };
    assert!(done.asks.is_empty());
}

#[gpui::test]
fn question_drafts_restore_editable_words_but_never_send_or_reuse_an_answer(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stand_in = StandIn::at(Replies::Never, NOW);
    let answers = || stand_in.seen_at("POST", "kuvo/sessions/ses_cms/asks/frm_cms");
    let (_, first) = open_question(cx, folder.path(), &stand_in, Some("one"));
    own_words(0, "keep", first);
    close_question(first);

    let (_, other) = open_question(cx, folder.path(), &stand_in, Some("two"));
    assert!(bounds(other, "ask-words").is_none(), "another computer's question has no words of this one's");
    close_question(other);

    let (_, again) = open_question(cx, folder.path(), &stand_in, Some("one"));
    quiet(again);
    assert!(answers().is_empty());
    click(again, "ask-words");
    again.simulate_keystrokes("end space a l l");
    click(again, "ask-answer");
    assert_eq!(answers().len(), 1);
    assert_eq!(answers()[0].body, Some(json!({ "answers": { "q0": "keep all" } })));
    close_question(again);

    stand_in.set_asks("ses_cms", vec![kuvo::stand_in::cms_question()]);
    let (_, fresh) = open_question(cx, folder.path(), &stand_in, Some("one"));
    assert!(bounds(fresh, "ask-words").is_none());
    assert_eq!(answers().len(), 1);
}

#[gpui::test]
fn what_was_written_and_picked_is_there_after_a_restart_and_one_left_open_is_left_out(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stand_in = three_questions();
    let (_, first) = open_question(cx, folder.path(), &stand_in, None);
    tall(first);
    own_words(0, "all", first);
    click(first, "ask-2-option-1");
    close_question(first);
    let saved = std::fs::read_to_string(folder.path().join("unsent.json")).unwrap();
    assert!(saved.contains("all") && !saved.contains("keep"), "a pick by its place, not its words: {saved}");

    let (_, again) = open_question(cx, folder.path(), &stand_in, None);
    tall(again);
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_cms/asks/frm_cms").is_empty(), "nothing is sent by itself");
    click(again, "ask-answer");
    let sent = stand_in.seen_at("POST", "kuvo/sessions/ses_cms/asks/frm_cms");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].body, Some(json!({ "answers": { "q0": "all", "q2": "keep" } })));
}

#[gpui::test]
fn question_drafts_expire_when_the_question_changes_or_disappears(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (view, first) = open_question(cx, folder.path(), &stand_in, None);
    own_words(0, "original", first);
    let mut changed = kuvo::stand_in::cms_question();
    changed["questions"][0]["question"] = json!("Where should new posts go?");
    let asks = serde_json::from_value(json!({ "asks": [changed] })).unwrap();
    view.update(first, |view, cx| view.take_asks(asks, cx));
    first.run_until_parked();
    assert!(bounds(first, "ask-words").is_none());
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_cms/asks/frm_cms").is_empty());
    close_question(first);

    let (view, again) = open_question(cx, folder.path(), &stand_in, None);
    assert!(bounds(again, "ask-words").is_none());
    own_words(0, "answered elsewhere", again);
    view.update(again, |view, cx| view.take_asks(Default::default(), cx));
    close_question(again);
    let (_, fresh) = open_question(cx, folder.path(), &stand_in, None);
    assert!(bounds(fresh, "ask-words").is_none());
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_cms/asks/frm_cms").is_empty());
}

/// The box couldn't read all of what's asked: what's missing from the list may still wait, so an
/// answer begun is kept, and the conversation says why. Only a whole list without it ends it.
#[gpui::test]
fn question_drafts_stay_while_some_asks_couldnt_be_read(cx: &mut TestAppContext) {
    const WHY: &str = "Couldn't read the vault's requests.";
    let folder = tempfile::tempdir().unwrap();
    let stand_in = StandIn::at(Replies::Never, NOW);
    let answers = || stand_in.seen_at("POST", "kuvo/sessions/ses_cms/asks/frm_cms");
    let (view, first) = open_question(cx, folder.path(), &stand_in, None);
    assert!(bounds(first, "asks-failed").is_none());
    own_words(0, "keep both", first);
    // Said with the question still there: its card and its words stay as they are.
    let some = serde_json::from_value(json!({ "asks": [kuvo::stand_in::cms_question()], "unreadable": WHY })).unwrap();
    view.update(first, |view, cx| view.take_asks(some, cx));
    first.run_until_parked();
    assert!(bounds(first, "asks-failed").is_some() && bounds(first, "ask-words").is_some());
    // And with it missing.
    let none = serde_json::from_value(json!({ "asks": [], "unreadable": WHY })).unwrap();
    view.update(first, |view, cx| view.take_asks(none, cx));
    first.run_until_parked();
    assert!(bounds(first, "asks-failed").is_some() && bounds(first, "ask-words").is_none());
    close_question(first);
    let saved = std::fs::read_to_string(folder.path().join("unsent.json")).unwrap();
    assert!(saved.contains("keep both") && !saved.contains("vault"), "only the words typed: {saved}");

    let (view, again) = open_question(cx, folder.path(), &stand_in, None);
    assert!(bounds(again, "asks-failed").is_none(), "read whole again");
    assert!(answers().is_empty(), "nothing is sent by itself");
    view.update(again, |view, cx| view.take_asks(Default::default(), cx));
    close_question(again);
    assert_eq!(std::fs::read_to_string(folder.path().join("unsent.json")).unwrap(), "{}");
}

#[gpui::test]
fn question_drafts_exclude_permission_words_and_vault_cards(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::redis_permission(), kuvo::stand_in::vault_ask()]);
    let (workspace, cx) = open(cx, stand_in);
    cx.update(|_, cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
    let (_, card) = open_asking(&workspace, "ses_limits", cx);
    click(cx, "ask-choice-instead");
    assert!(bounds(cx, "ask-instead").is_some());
    cx.simulate_input("private instructions");
    cx.run_until_parked();
    let check = || {
        let file = folder.path().join("unsent.json");
        if file.exists() {
            assert_eq!(std::fs::read_to_string(file).unwrap(), "{}");
        }
    };
    cx.update(|_, cx| kuvo::unsent::write_now(cx).unwrap());
    check();
    // (Kept in memory while another shows.)
    card.update(cx, |card, cx| card.show(1, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "ask-instead").is_none());
    card.update(cx, |card, cx| card.show(0, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "ask-instead").is_some());
    close_question(cx);
    check();
}

#[gpui::test]
fn several_questions_show_together_and_a_required_one_holds_the_answer(cx: &mut TestAppContext) {
    let stand_in = three_questions();
    let (workspace, cx) = open(cx, stand_in.clone());
    open_asking(&workspace, "ses_cms", cx);
    tall(cx);
    let answers = || stand_in.seen_at("POST", "kuvo/sessions/ses_cms/asks/frm_cms");
    click(cx, "ask-2-option-0");
    click(cx, "ask-answer");
    assert!(answers().is_empty(), "the first needs an answer");
    own_words(0, "all", cx);
    click(cx, "ask-answer");
    let sent = answers();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].body, Some(json!({ "answers": { "q0": "all", "q2": "redirect" } })));
}

#[gpui::test]
fn an_answer_to_one_of_several_questions_can_be_changed_until_all_are_sent_once(cx: &mut TestAppContext) {
    let stand_in = three_questions();
    let (workspace, cx) = open(cx, stand_in.clone());
    open_asking(&workspace, "ses_cms", cx);
    tall(cx);
    let answers = || stand_in.seen_at("POST", "kuvo/sessions/ses_cms/asks/frm_cms");

    click(cx, "ask-option-0");
    click(cx, "ask-1-option-1");
    own_words(1, "more", cx);
    own_words(2, "may", cx);
    click(cx, "ask-option-1");
    assert!(answers().is_empty());
    click(cx, "ask-answer");
    let sent = answers();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].body, Some(json!({ "answers": { "q0": "keep", "q1": ["keep", "more"], "q2": "may" } })));
}

#[gpui::test]
fn after_a_question_answered_in_your_own_words_the_next_one_takes_its_keys(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut two = kuvo::stand_in::cms_question();
    let mut next = two["questions"][0].clone();
    next["key"] = json!("q1");
    next["question"] = json!("And the drafts?");
    two["questions"].as_array_mut().unwrap().push(next);
    stand_in.set_asks("ses_cms", vec![two]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (_, card) = open_asking(&workspace, "ses_cms", cx);
    quiet(cx);
    // The first in your words, in its line.
    own_words(0, "keep", cx);
    quiet(cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    // The second: the card has the keyboard (not the line), so its 2 is a pick, once it's still.
    assert!(card_has_keys(&card, cx));
    cx.simulate_keystrokes("2");
    cx.run_until_parked();
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_cms/asks/frm_cms").is_empty(), "too soon: nothing, and nothing typed in its line");
    quiet(cx);
    cx.simulate_keystrokes("2 enter");
    cx.run_until_parked();
    let answered = stand_in.seen_at("POST", "kuvo/sessions/ses_cms/asks/frm_cms");
    assert_eq!(answered.last().and_then(|seen| seen.body.clone()), Some(json!({ "answers": { "q0": "keep", "q1": "keep" } })));
}


#[gpui::test]
fn the_agents_question_takes_a_choice_or_your_own_words(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (_, card) = open_asking(&workspace, "ses_cms", cx);
    assert!(bounds(cx, "ask-option-0").is_some());
    assert!(bounds(cx, "ask-other").is_some(), "it takes words of your own too");
    assert!(bounds(cx, "ask-answer").is_none(), "a press on one answers it");
    assert!(!card_has_keys(&card, cx));

    // A Return meant for the message box answers nothing.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let answers = || stand_in.seen_at("POST", "kuvo/sessions/ses_cms/asks/frm_cms");
    assert!(answers().is_empty());

    // Its number opens its line, as a press on it does; Return with nothing written sends nothing.
    to_card(cx);
    cx.simulate_keystrokes("4");
    cx.run_until_parked();
    assert!(bounds(cx, "ask-words").is_some() && bounds(cx, "ask-other").is_none());
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(answers().is_empty());
    // Written in its line, Return answers in your words, and a number there is one of them.
    cx.simulate_input("keep 2");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(answers().last().and_then(|seen| seen.body.clone()), Some(json!({ "answers": { "q0": "keep 2" } })));
    assert!(bounds(cx, "ask-card").is_none());
}

#[gpui::test]
fn a_click_on_a_choice_answers_the_question(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    open_asking(&workspace, "ses_cms", cx);
    let redirect = bounds(cx, "ask-option-0").unwrap();
    cx.simulate_click(redirect.center(), Modifiers::default());
    cx.run_until_parked();
    let answered = stand_in.seen_at("POST", "kuvo/sessions/ses_cms/asks/frm_cms");
    assert_eq!(answered.last().and_then(|seen| seen.body.clone()), Some(json!({ "answers": { "q0": "redirect" } })));
    assert!(bounds(cx, "ask-card").is_none());
}

#[gpui::test]
fn a_large_vault_fits_above_the_composer_and_folds_like_a_question(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut ask = kuvo::stand_in::vault_ask_for_key(false);
    ask["note"] = json!(null);
    let choices = ask["choices"].as_array_mut().unwrap();
    for n in 0..25 {
        for mut choice in kuvo::stand_in::vault_ask()["choices"].as_array().unwrap()[..2].iter().cloned() {
            choice["item"] = json!(format!("itm_{n}"));
            choice["named"] = json!(format!("Service {n}"));
            choices.insert(choices.len() - 1, choice);
        }
    }
    stand_in.set_asks("ses_limits", vec![ask]);
    let (workspace, cx) = open(cx, stand_in.clone());
    open_asking(&workspace, "ses_limits", cx);
    cx.simulate_resize(size(px(1000.), px(540.)));
    let scroll = |cx: &mut VisualTestContext, at: Bounds<Pixels>| {
        cx.simulate_event(gpui::ScrollEvent {
            position: at.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-1200.))),
            ..Default::default()
        });
        cx.run_until_parked();
    };
    for appearance in [Appearance::Light, Appearance::Dark] {
        cx.update(|_, cx| Theme::set_appearance(appearance, cx));
        cx.run_until_parked();
        let card = bounds(cx, "ask-card").unwrap();
        assert!(card.top() >= px(0.), "{card:?}");
        assert!(card.bottom() <= bounds(cx, "composer-card").unwrap().top());
        let saved = bounds(cx, "ask-saved").unwrap();
        scroll(cx, saved);
        assert_eq!(bounds(cx, "ask-saved"), Some(saved), "a short form stays still");
        assert!(bounds(cx, "ask-key-value").is_some());
        click(cx, "ask-collapse");
        assert!(bounds(cx, "ask-card").is_none());
        assert!(bounds(cx, "composer-card").is_some());
        click(cx, "ask-stack");
        click(cx, "ask-saved");
        let card = bounds(cx, "ask-card").unwrap();
        let composer = bounds(cx, "composer-card").unwrap();
        assert!(card.top() >= px(0.) && card.bottom() <= composer.top() && composer.bottom() <= px(540.), "{card:?} {composer:?}");
        let header = bounds(cx, "ask-collapse").unwrap();
        let last = bounds(cx, "ask-item-itm_24").unwrap();
        let first = bounds(cx, "ask-item-itm_0").unwrap();
        scroll(cx, first);
        let scrolled = bounds(cx, "ask-item-itm_24").unwrap();
        assert!(scrolled.top() < last.top() && scrolled.bottom() <= card.bottom(), "{card:?} {first:?} {last:?} {scrolled:?}");
        assert_eq!(bounds(cx, "ask-collapse"), Some(header));
        if appearance == Appearance::Light { click(cx, "ask-cancel"); }
    }
    cx.simulate_input("Service 24");
    cx.run_until_parked();
    assert!(bounds(cx, "ask-item-itm_0").is_none());
    click(cx, "ask-item-itm_24");
    assert!(bounds(cx, "ask-choice-always-itm_24").is_some());
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/q_openai").is_empty());
    click(cx, "ask-choice-once-itm_24");
    let replies = stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/q_openai");
    assert_eq!(replies[0].body, Some(json!({"answer":"once","item":"itm_24"})));
}

#[gpui::test]
fn vault_requests_share_one_line_and_no_key_answers_them(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut second = kuvo::stand_in::vault_ask();
    second["id"] = json!("q_again");
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::vault_ask(), second]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, card) = open_asking(&workspace, "ses_limits", cx);

    assert!(bounds(cx, "ask-pager").is_some());
    assert!(bounds(cx, "composer-card").is_some());
    assert!(!card_has_keys(&card, cx));
    cx.simulate_input("continue");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(stand_in.seen_at("POST", "kuvo/sessions/ses_limits/send").len(), 1);
    assert!(bounds(cx, "ask-card").is_none(), "writing folded them to one line");
    click(cx, "ask-stack");
    assert!(card_has_keys(&card, cx));

    // Neither Return, a number nor Escape answers for the Vault: only a press on an answer.
    quiet(cx);
    cx.simulate_keystrokes("enter 1 2 3 escape");
    cx.run_until_parked();
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/q_redis").is_empty());
    assert!(bounds(cx, "ask-stack").is_some());
    click(cx, "ask-stack");
    click(cx, "ask-choice-reject");
    let answered = stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/q_redis");
    assert_eq!(answered.last().and_then(|seen| seen.body.clone()), Some(json!({ "answer": "reject" })));
    assert_eq!(card.read_with(cx, |card, _| card.place().shown().map(str::to_owned)), Some("q_again".to_owned()));
    settled(cx);
    click(cx, "ask-choice-reject");
    let answered = stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/q_again");
    assert_eq!(answered.last().and_then(|seen| seen.body.clone()), Some(json!({ "answer": "reject" })));
    assert!(box_has_keys(&view, cx), "the message box has the keyboard once none wait");
}

#[gpui::test]
fn an_item_the_vault_is_asked_for_is_given_by_name_and_always_given_once_its_you(cx: &mut TestAppContext) {
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let answer = std::sync::Arc::new(std::sync::Mutex::new(kuvo::confirm_you::Answer::No));
    let (kept, said) = (asked.clone(), answer.clone());
    cx.update(|cx| {
        cx.set_global(kuvo::confirm_you::SeeValues::new(move |reason: &str| {
            kept.lock().unwrap().push(reason.to_owned());
            *said.lock().unwrap()
        }, std::time::Instant::now))
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::vault_ask()]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let _ = open_asking(&workspace, "ses_limits", cx);

    // Only the suggested item is actionable before opening the picker.
    click(cx, "ask-collapse");
    click(cx, "ask-stack");
    assert!(bounds(cx, "ask-choice-once-itm_redis").is_some());
    assert!(bounds(cx, "ask-choice-once-itm_cloud").is_none());
    assert!(bounds(cx, "ask-choice-always-itm_redis").is_some());
    assert!(bounds(cx, "ask-grants-elsewhere").is_none());
    let sent = |stand_in: &StandIn| stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/q_redis").last().and_then(|seen| seen.body.clone());

    // Always Give makes sure it's you first: not you, nothing is sent.
    click(cx, "ask-choice-always-itm_redis");
    assert_eq!(asked.lock().unwrap().clone(), vec!["always give Staging Redis".to_owned()]);
    assert_eq!(sent(&stand_in), None);

    // It's you: the grant is sent with its item.
    *answer.lock().unwrap() = kuvo::confirm_you::Answer::Yes;
    click(cx, "ask-choice-always-itm_redis");
    assert_eq!(sent(&stand_in), Some(json!({ "answer": "always", "item": "itm_redis" })));
}

/// A project a bot asked to make and went on from: its card is over a composer that still takes
/// messages, with the folder new projects go in filled in, changed, and sent with the answer.
#[gpui::test]
fn a_project_asked_for_leaves_the_composer_and_sends_the_folder_picked(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::project_ask(true)]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, card) = open_asking(&workspace, "ses_limits", cx);
    assert!(bounds(cx, "ask-waits").is_none(), "it went on");
    assert!(bounds(cx, "composer-card").is_some(), "the message box stays");
    let sent = |stand_in: &StandIn| stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/wak_tidepool").last().and_then(|seen| seen.body.clone());

    // Digits and Return in the folder's line are its words, never an answer; emptied, nothing goes.
    click(cx, "ask-folder");
    quiet(cx);
    cx.simulate_keystrokes("secondary-a backspace");
    click(cx, "ask-choice-once");
    cx.run_until_parked();
    assert_eq!(sent(&stand_in), None);
    assert!(card.read_with(cx, |card, _| card.failed().is_some()));
    click(cx, "ask-folder");
    cx.simulate_input("/Users/sam/Work1");
    cx.run_until_parked();
    assert_eq!(sent(&stand_in), None);
    click(cx, "ask-choice-once");
    cx.run_until_parked();
    assert_eq!(sent(&stand_in), Some(json!({ "answer": "once", "folder": "/Users/sam/Work1" })));
    assert!(!card.read_with(cx, |card, _| card.is_asking()));

    // Once a folder is picked there's none to ask for, and a no sends none.
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::project_ask(false)]);
    let asks = workspace.read_with(cx, |workspace, _| workspace.client().asks("ses_limits").unwrap());
    view.update(cx, |view, cx| view.take_asks(asks, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "ask-folder").is_none());
    settled(cx);
    click(cx, "ask-choice-reject");
    cx.run_until_parked();
    assert_eq!(sent(&stand_in), Some(json!({ "answer": "reject" })));
}

#[gpui::test]
fn an_item_given_once_is_given_without_making_sure_its_you(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::vault_ask()]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let _ = open_asking(&workspace, "ses_limits", cx);

    click(cx, "ask-saved");
    click(cx, "ask-item-itm_cloud");
    click(cx, "ask-choice-once-itm_cloud");
    let answered = stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/q_redis");
    assert_eq!(answered.last().and_then(|seen| seen.body.clone()), Some(json!({ "answer": "once", "item": "itm_cloud" })));
}

/// #5655: where only the conversation's mode asks about a command, its card has no Always Allow
/// and no note.
#[gpui::test]
fn a_command_only_the_mode_asks_about_has_no_always_allow(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::vault_run_ask(false, false)]);
    let (workspace, cx) = open(cx, stand_in);
    let _ = open_asking(&workspace, "ses_limits", cx);
    assert!(bounds(cx, "ask-choice-once").is_some());
    assert!(bounds(cx, "ask-choice-always").is_none());
    assert!(bounds(cx, "ask-grants-elsewhere").is_none());
    // One long line wraps rather than fold: nothing to show all of.
    assert!(bounds(cx, "ask-command-q_run-fold").is_none());
}

/// #5655: a command a bot would run with vault items shows on its card, folded to its first lines
/// with a button that shows it whole, and back.
#[gpui::test]
fn a_vault_card_for_a_command_shows_the_command_and_unfolds_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::vault_run_ask(true, true)]);
    let (workspace, cx) = open(cx, stand_in);
    let _ = open_asking(&workspace, "ses_limits", cx);
    tall(cx);
    let folded = bounds(cx, "ask-command-q_run").expect("the command, on the card");
    click(cx, "ask-command-q_run-fold");
    cx.run_until_parked();
    let whole = bounds(cx, "ask-command-q_run").expect("the command, whole");
    assert!(whole.size.height > folded.size.height, "{whole:?} vs {folded:?}");
    click(cx, "ask-command-q_run-fold");
    cx.run_until_parked();
    assert_eq!(bounds(cx, "ask-command-q_run").map(|at| at.size.height), Some(folded.size.height));
}

#[gpui::test]
fn a_vault_this_app_cant_answer_says_where_to_and_leaves_the_composer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut vault = kuvo::stand_in::vault_ask();
    vault["choices"] = json!([]);
    vault["keys"] = json!({});
    vault["note"] = json!("Answer it in the Kuvo app: only the app on this computer, or on a computer paired with it, can answer it.");
    stand_in.set_asks("ses_limits", vec![vault]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (_, card) = open_asking(&workspace, "ses_limits", cx);
    assert!(bounds(cx, "ask-note").is_some());
    assert!(bounds(cx, "ask-choice-reject").is_none());
    assert!(bounds(cx, "composer-card").is_some(), "the composer stays, under it");
    assert!(!card_has_keys(&card, cx));
}

#[gpui::test]
fn an_ask_this_app_cant_answer_leaves_the_composer_usable_under_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_asks("ses_limits", vec![json!({ "id": "frm_gh", "kind": "other", "session": "ses_limits", "title": "GitHub", "message": "Which repository?", "dismiss": false })]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (_, card) = open_asking(&workspace, "ses_limits", cx);
    assert!(bounds(cx, "ask-card").is_some());
    assert!(bounds(cx, "composer-card").is_some(), "the composer stays, under it");
    assert!(bounds(cx, "ask-dismiss").is_none(), "one that can't be put away from here");
    assert!(!card_has_keys(&card, cx));
}

#[gpui::test]
fn a_page_that_couldnt_be_read_isnt_asked_again_as_words_stream(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    open_session(&workspace, "ses_lighthouse", cx);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    view.update(cx, |view, cx| view.take(ConversationUpdate::EarlierFailed(kuvo_box::Error::Unreachable("The box didn’t answer.".into())), cx));
    // Another read of the newest (words streaming): still said, not asked again.
    let conversation = read_now(&client, "ses_lighthouse").unwrap();
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation), cx));
    assert_eq!(view.read_with(cx, |view, _| view.earlier_failed().map(str::to_owned)), Some("The box didn’t answer.".to_owned()));
}

#[gpui::test]
fn a_side_the_box_cant_say_now_is_asked_again_until_it_can(cx: &mut TestAppContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    let client = BoxClient::new(stand_in.clone());
    // A composer that reads the box itself, as the app's does.
    let composer = cx.new(|cx| Composer::new(client, kuvo::composer::Target::Session { id: "ses_limits".into(), place: Where::Engine }, true, cx));
    cx.run_until_parked();
    let asked = || stand_in.seen_at("GET", "kuvo/models/offered").len();
    assert_eq!(asked(), 1);
    // The bridge starts again: its side isn't said, though what it said before is kept.
    stand_in.agents_known(false);
    composer.update(cx, |composer, cx| composer.read_models(cx));
    cx.run_until_parked();
    assert_eq!(asked(), 2);
    // Asked again in a while, and again (longer each time) while it still can't say.
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(asked(), 3);
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(asked(), 3, "the second wait is longer");
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(asked(), 4);
    // It can say again: no more asking.
    stand_in.agents_known(true);
    cx.executor().advance_clock(std::time::Duration::from_secs(4));
    cx.run_until_parked();
    assert_eq!(asked(), 5);
    cx.executor().advance_clock(std::time::Duration::from_secs(60));
    cx.run_until_parked();
    assert_eq!(asked(), 5);
}

#[gpui::test]
fn a_model_named_by_another_id_is_the_one_offered(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    // A coding agent's conversation on Claude Code's `default`, which it lists as `opus`.
    stand_in.set_model_state("ses_limits", json!({ "model": { "providerID": "claude-code", "id": "default" }, "name": "Opus", "runs": true }));
    let (workspace, cx) = open(cx, stand_in);
    let composer = open_session(&workspace, "ses_limits", cx);
    assert_eq!(composer.read_with(cx, |composer, _| composer.efforts()), ["low", "medium", "high"]);
}

#[gpui::test]
fn a_session_its_box_leaves_out_is_refused_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_model_state("ses_limits", json!({ "model": { "providerID": "claude-code", "id": "opus" }, "name": "Opus", "runs": false, "missing": "signIn", "account": { "id": "claude-code", "name": "Claude Code" }, "refusal": "Opus needs a sign-in to Claude Code: sign in, or choose another model.", "action": { "do": "signIn", "label": "Sign In", "help": "Sign in to Claude Code" } }));
    let (workspace, cx) = open(cx, stand_in.clone());
    let composer = open_session(&workspace, "ses_limits", cx);
    // Signed in elsewhere; its list still being read, so the box leaves the session out for now.
    stand_in.set_model_state("ses_limits", serde_json::Value::Null);
    composer.update(cx, |composer, cx| composer.read_models(cx));
    cx.run_until_parked();
    // Its model is still named, and nothing's refused on what was said before.
    assert_eq!(composer.read_with(cx, |composer, _| composer.chip_label()), Some("Opus".to_owned()));
    cx.simulate_input("Go on");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(stand_in.seen_at("POST", "kuvo/sessions/ses_limits/send").len(), 1);
}

#[gpui::test]
fn the_landing_view_reads_whats_offered_each_time_it_opens(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.agents_known(false);
    let (workspace, cx) = open(cx, stand_in.clone());
    let landing = workspace.read_with(cx, |workspace, _| workspace.landing().clone());
    let offers_agents = |cx: &mut VisualTestContext| landing.read_with(cx, |composer, _| composer.menu_models().iter().any(|model| model.provider_id == "claude-code"));
    assert!(!offers_agents(cx));
    // The coding agents' bridge is back; New Session again: they're offered.
    stand_in.agents_known(true);
    open_session(&workspace, "ses_recipes", cx);
    workspace.update_in(cx, |workspace, window, cx| workspace.new_session(None, window, cx));
    cx.run_until_parked();
    assert!(offers_agents(cx));
}

#[gpui::test]
fn a_conversations_model_waits_to_be_changed_until_its_known_where_it_runs(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session("ses_limits", window, cx));
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    assert!(!composer.read_with(cx, |composer, _| composer.can_pick()));
    // Its follow finds it on the engine.
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    let conversation = read_now(&client, "ses_limits").unwrap();
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation), cx));
    assert!(composer.read_with(cx, |composer, _| composer.can_pick()));
}

#[gpui::test]
fn a_new_session_keeps_its_refused_message_while_you_are_elsewhere(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    stand_in.refuse_sends("The engine refused this message.");
    let landing = workspace.read_with(cx, |workspace, _| workspace.landing().clone());
    let field = landing.read_with(cx, |composer, _| composer.field().clone());
    field.update(cx, |field, cx| field.set_text("Add a health check route", cx));
    // Sent, and before it's done, another conversation opened.
    landing.update(cx, |composer, cx| composer.send(cx));
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session("ses_recipes", window, cx));
    cx.run_until_parked();
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)), Some("ses_recipes".to_owned()), "you stay where you went");
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    let started = client.session_list(None).unwrap().sessions.into_keys().find(|id| id.starts_with("ses_new")).expect("it was started");
    // Opened, what didn't go is there, with why.
    let composer = open_session(&workspace, &started, cx);
    assert!(composer.read_with(cx, |composer, _| composer.outgoing().iter().any(|message|
        message.words == "Add a health check route" && message.failed.as_deref() == Some("The engine refused this message."))));
}

#[gpui::test]
fn what_is_said_of_the_model_before_a_pick_comes_back_is_left(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    let composer = open_session(&workspace, "ses_limits", cx);
    let sonnet = kuvo_box::typed::ModelRef { provider_id: "anthropic".into(), id: "claude-sonnet-5-5".into(), variant: None };
    let opus: ModelState = serde_json::from_value(json!({ "model": { "providerID": "anthropic", "id": "claude-opus-5-5", "variant": "high" }, "name": "Claude Opus 5.5", "runs": true })).unwrap();
    // Sonnet picked; before its change comes back, a read still says Opus: left.
    composer.update(cx, |composer, cx| {
        composer.pick(sonnet.clone(), cx);
        composer.take_state(opus.clone(), cx);
    });
    assert_eq!(composer.read_with(cx, |composer, _| composer.chip_label()), Some("Claude Sonnet 5.5".to_owned()));
    // Once it's come back, what the box says goes.
    cx.run_until_parked();
    composer.update(cx, |composer, cx| composer.take_state(opus, cx));
    assert_eq!(composer.read_with(cx, |composer, _| composer.chip_label()), Some("Claude Opus 5.5".to_owned()));
}

#[gpui::test]
fn a_tool_step_opens_to_what_it_printed_and_long_output_unfolds(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in);
    open_session(&workspace, "ses_signup", cx);

    // What it did between its words shows nothing until its turn's count opens it, a check that
    // failed too.
    assert!(bounds(cx, "tool-msg_s5:4").is_none() && bounds(cx, "tool-msg_s5:3").is_none(), "steps in the chat");
    let group = bounds(cx, "steps-now").expect("the turn's count");
    cx.simulate_click(group.center(), Modifiers::default());
    cx.run_until_parked();

    // Closed, a step is one line; a click opens it to the command and what it printed, folded.
    assert!(bounds(cx, "output-msg_s5:4").is_none());
    let row = bounds(cx, "tool-msg_s5:4").expect("the test run's row");
    cx.simulate_click(row.center(), Modifiers::default());
    cx.run_until_parked();
    let folded = bounds(cx, "output-msg_s5:4").expect("its output, under it");

    // Show all: the rest of it, then folded again.
    let fold = bounds(cx, "output-msg_s5:4-fold").expect("the fold's button");
    cx.simulate_click(fold.center(), Modifiers::default());
    cx.run_until_parked();
    let whole = bounds(cx, "output-msg_s5:4").expect("its output, whole");
    assert!(whole.size.height > folded.size.height + px(100.), "{whole:?} vs {folded:?}");
    let fold = bounds(cx, "output-msg_s5:4-fold").expect("Show less");
    cx.simulate_click(fold.center(), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(bounds(cx, "output-msg_s5:4").map(|b| b.size.height), Some(folded.size.height));

    // An edit opens to its changes; a step still running has nothing to open.
    let edit = bounds(cx, "tool-msg_s5:2").expect("the edit's row");
    cx.simulate_click(edit.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(bounds(cx, "diff-msg_s5:2-0").is_some());
    let running = bounds(cx, "tool-msg_s5:7").expect("the lint running");
    cx.simulate_click(running.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(bounds(cx, "output-msg_s5:7").is_none());
}

#[gpui::test]
fn another_agents_message_is_a_card_from_it_that_opens_whole_and_to_its_conversation(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    open_session(&workspace, "ses_signup", cx);
    // (Brought into view: the conversation opens at its newest.)
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let at = view.read_with(cx, |view, _| view.entries().iter().position(|entry| entry.key() == "msg_s3a").unwrap());
    view.read_with(cx, |view, _| view.list().list_state().scroll_to(gpui::ListOffset { item_ix: at - 2, offset_in_item: px(0.) }));
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    // A card from it, not a bubble of yours, with its first line; and a session's news, short, whole.
    let folded = bounds(cx, "letter-msg_s3a-0").expect("the card from “Check the other forms”");
    assert!(bounds(cx, "letter-msg_s3b-0").is_some(), "the news of a session it started");
    cx.simulate_click(folded.center(), Modifiers::default());
    cx.run_until_parked();
    let whole = bounds(cx, "letter-msg_s3a-0").unwrap();
    assert!(whole.size.height > folded.size.height + px(20.), "{folded:?} → {whole:?}");
    // Open: its conversation.
    let open_it = bounds(cx, "open-msg_s3a-0").expect("Open");
    cx.simulate_click(open_it.center(), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)), Some("ses_sub".to_owned()));
}

#[gpui::test]
fn the_keyboard_walks_the_sidebar_and_opens_what_its_on(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    let to_the_sessions = |cx: &mut VisualTestContext| cx.update(|window, cx| {
        let list = workspace.read(cx).list_focus().clone();
        window.focus(&list, cx);
    });
    let walked = |cx: &mut VisualTestContext| workspace.read_with(cx, |workspace, _| workspace.walked().map(str::to_owned));
    let opened = |cx: &mut VisualTestContext| workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned));
    to_the_sessions(cx);

    // ↓ steps along the sessions: what needs you first, then the first project, then its first session.
    cx.simulate_keystrokes("down");
    assert_eq!(walked(cx), Some("needs:ses_limits".into()));
    cx.simulate_keystrokes("down down");
    assert_eq!(walked(cx), Some("project:/Users/sam/Projects/website".into()));
    // (Its sessions as its box orders them: ses_signup at work and ses_cms waiting on you first.)
    cx.simulate_keystrokes("down down down");
    assert_eq!(walked(cx), Some("session-project:ses_dark".into()));

    // Return opens it, and the keyboard goes to its composer.
    cx.simulate_keystrokes("enter");
    assert_eq!((opened(cx), walked(cx)), (Some("ses_dark".into()), None));
    cx.simulate_input("ok");
    let composer = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).composer().clone());
    assert_eq!(composer.read_with(cx, |composer, cx| composer.field().read(cx).text().to_owned()), "ok");

    // Return on a project folds it. ↑ from the first row goes to the last of the bots and group chats
    // over them, and ↓ from there back to the sessions.
    to_the_sessions(cx);
    cx.simulate_keystrokes("down down down enter");
    assert!(workspace.read_with(cx, |workspace, _| workspace.is_collapsed("/Users/sam/Projects/website")));
    assert!(bounds(cx, "session-project-ses_signup").is_none());
    cx.simulate_keystrokes("up up up");
    assert_eq!(walked(cx), None);
    cx.simulate_keystrokes("down");
    assert_eq!(walked(cx), Some("needs:ses_limits".into()));
    cx.simulate_keystrokes("up");
    cx.simulate_keystrokes("enter");
    cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
    cx.run_until_parked();
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), kuvo::area::Area::Bots, "Return opens the one it's on");
}

#[gpui::test]
fn files_attached_go_with_the_message_and_show_on_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let composer = open_session(&workspace, "ses_recipes", cx);
    let folder = std::env::temp_dir().join(format!("kuvo-attach-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (note, picture) = (folder.join("shopping list.txt"), folder.join("fridge.png"));
    std::fs::write(&note, "rice").unwrap();
    std::fs::write(&picture, b"not really a png").unwrap();

    // Attached (as the picker or a drop hands them), each shows; a folder isn't a file to send.
    composer.update(cx, |composer, cx| composer.attach([note.clone(), picture.clone(), folder.clone(), note.clone()], cx));
    cx.run_until_parked();
    assert_eq!(composer.read_with(cx, |composer, _| composer.attached().to_vec()), [note.clone(), picture.clone()]);
    assert!(bounds(cx, "attachments").is_some());

    // × takes one away; Send takes them with what's written, as files on this Mac's box.
    composer.update(cx, |composer, cx| composer.detach(1, cx));
    cx.simulate_input("What can I make with these?");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let sent = stand_in.seen_at("POST", "kuvo/sessions/ses_recipes/send");
    let body = sent.last().and_then(|seen| seen.body.clone()).expect("sent");
    let uri = format!("file://{}", note.to_string_lossy().replace(' ', "%20"));
    assert_eq!(body["files"], json!([{ "uri": uri, "name": "shopping list.txt" }]));
    assert!(composer.read_with(cx, |composer, _| composer.attached().is_empty()));

    // Files alone can be sent.
    composer.update(cx, |composer, cx| composer.attach([picture.clone()], cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(stand_in.seen_at("POST", "kuvo/sessions/ses_recipes/send").len(), 2);
    std::fs::remove_dir_all(&folder).ok();
}

#[gpui::test]
fn sent_while_the_agent_works_it_waits_for_its_next_step_and_can_be_taken_back(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    open_session(&workspace, "ses_recipes", cx);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    // The agent at work: what's said of the conversation before the box hands it what's sent.
    let mut working = read_now(&client, "ses_recipes").unwrap();
    working.running = true;
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(working.clone()), cx));
    cx.run_until_parked();

    cx.simulate_input("Also check the oven");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let id = stand_in.seen_at("POST", "kuvo/sessions/ses_recipes/send").last().and_then(|seen| seen.body.clone()).unwrap()["id"].as_str().unwrap().to_owned();
    // Sent: in the conversation at once, where it stays (#809).
    let at_once = view.read_with(cx, |view, _| view.entries().iter().position(|entry| entry.key() == id)).expect("drawn at once");
    // Its box holds it for the agent's next step: it stays where it is, saying so, never moved to
    // the queue over the composer.
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(working.clone()), cx));
    view.update(cx, |view, cx| view.take_queue(serde_json::from_value(json!({ "paused": false, "bar": { "idle": {}, "running": {} }, "items": [{ "id": id, "words": "Also check the oven", "files": [], "from": null, "on": "engine", "delivery": "steer", "shownIn": "conversation", "held": false }] })).unwrap(), cx));
    cx.run_until_parked();
    assert!(bounds(cx, "at-next-step").is_some());
    assert!(bounds(cx, &format!("queued-{id}")).is_none(), "not in the queue too");
    assert!(bounds(cx, "queue").is_none());
    assert_eq!(view.read_with(cx, |view, _| view.entries().iter().position(|entry| entry.key() == id)), Some(at_once), "where it was");
    // The agent has it and hasn't read it: it still waits there, and nothing takes it back.
    assert!(bounds(cx, &format!("remove-waiting-{id}")).is_some());
    view.update(cx, |view, cx| view.take_queue(serde_json::from_value(json!({ "paused": false, "bar": { "idle": {}, "running": {} }, "items": [{ "id": id, "words": "Also check the oven", "files": [], "from": null, "on": "engine", "delivery": "steer", "shownIn": "conversation", "held": false, "actions": { "running": { "line": "At its next step", "menu": [] }, "idle": { "menu": [] } } }] })).unwrap(), cx));
    cx.run_until_parked();
    assert!(bounds(cx, "reaches-after-step").is_some());
    for action in ["now", "edit", "remove"] {
        assert!(bounds(cx, &format!("{action}-waiting-{id}")).is_none(), "{action} can't be done any more");
    }
    // Even a complete queue can leave it out before its page arrives.
    for complete in [false, true] {
        view.update(cx, |view, cx| view.take_queue(serde_json::from_value(json!({
            "paused": false, "bar": { "idle": {}, "running": {} }, "complete": complete, "items": []
        })).unwrap(), cx));
        cx.run_until_parked();
        assert!(bounds(cx, "reaches-after-step").is_some());
        view.read_with(cx, |view, _| {
            let entry = &view.entries()[at_once];
            assert_eq!(entry.key(), id);
            assert!(matches!(entry, Entry::Outgoing { words, .. } if words == "Also check the oven"));
        });
    }
    // The first page with the message replaces the waiting copy, even mid-turn.
    let mut received = read_now(&client, "ses_recipes").unwrap();
    received.running = true;
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(received), cx));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.entries().iter().filter(|entry| entry.key() == id).count(), 1);
        assert!(matches!(&view.entries()[at_once], Entry::Message(message) if message.id() == id));
    });
    assert!(bounds(cx, "at-next-step").is_none(), "nothing to take back now");
    assert!(bounds(cx, "reaches-after-step").is_none());

    // Another, still waiting for the next step: its Remove asks its box to take it back.
    cx.simulate_input("And the timer");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let other = stand_in.seen_at("POST", "kuvo/sessions/ses_recipes/send").last().and_then(|seen| seen.body.clone()).unwrap()["id"].as_str().unwrap().to_owned();
    view.update(cx, |view, cx| view.take_queue(serde_json::from_value(json!({ "paused": false, "bar": { "idle": {}, "running": {} }, "items": [{ "id": other, "words": "And the timer", "files": [], "from": null, "on": "engine", "delivery": "steer", "shownIn": "conversation", "held": false }] })).unwrap(), cx));
    cx.run_until_parked();
    let remove = bounds(cx, &format!("remove-waiting-{other}")).expect("Remove");
    cx.simulate_click(remove.center(), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(stand_in.seen_at("DELETE", &format!("kuvo/sessions/ses_recipes/queue/{other}")).len(), 1);
}

#[gpui::test]
fn files_sent_to_a_conversation_on_another_computer_go_with_their_bytes_and_pictures_are_named(cx: &mut TestAppContext) {
    let png = |width: u32| {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(width, 4).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    };
    let stand_in = StandIn::at(Replies::Never, NOW);
    // The conversation runs on another computer: no path on this Mac means anything there.
    stand_in.set_elsewhere(true);
    let (workspace, cx) = open(cx, stand_in.clone());
    let composer = open_session(&workspace, "ses_recipes", cx);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    let folder = tempfile::tempdir().unwrap();
    let (first, notes, second) = (folder.path().join("fridge.png"), folder.path().join("list.txt"), folder.path().join("shelf.png"));
    std::fs::write(&first, png(3)).unwrap();
    std::fs::write(&notes, "rice").unwrap();
    std::fs::write(&second, png(5)).unwrap();

    // Attached as you pick or drop them: each one named where you're writing, by its file name.
    cx.simulate_input("Compare");
    composer.update(cx, |composer, cx| composer.attach_named([first.clone(), notes.clone(), second.clone()], cx));
    cx.run_until_parked();
    assert_eq!(typed(&composer, cx).0, "Compare [fridge.png] [list.txt] [shelf.png] ");
    // Taking one off takes its name; the others keep theirs.
    composer.update(cx, |composer, cx| composer.detach(0, cx));
    assert_eq!(typed(&composer, cx).0, "Compare [list.txt] [shelf.png] ");
    composer.update(cx, |composer, cx| composer.attach_named([first.clone()], cx));
    cx.run_until_parked();
    cx.simulate_input("please");
    assert_eq!(typed(&composer, cx).0, "Compare [list.txt] [shelf.png] [fridge.png] please");

    // Sent: each file with its bytes, as a phone sends them; the words keep the names.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let body = stand_in.seen_at("POST", "kuvo/sessions/ses_recipes/send").last().and_then(|seen| seen.body.clone()).expect("sent");
    assert_eq!(body["words"], "Compare [list.txt] [shelf.png] [fridge.png] please");
    let files = body["files"].as_array().unwrap();
    assert_eq!(files.iter().map(|file| file["name"].as_str().unwrap()).collect::<Vec<_>>(), ["list.txt", "shelf.png", "fridge.png"]);
    assert!(files[1]["uri"].as_str().unwrap().starts_with("data:image/png;base64,"));
    assert!(files[0]["uri"].as_str().unwrap().starts_with("data:text/plain;base64,"));
    assert!(!body.to_string().contains(&folder.path().to_string_lossy().into_owned()), "no path on this Mac goes");

    // Its box's copy carries them: it takes the row's place, its pictures shown under it.
    let id = body["id"].as_str().unwrap().to_owned();
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(read_now(&client, "ses_recipes").unwrap()), cx));
    cx.run_until_parked();
    assert!(composer.read_with(cx, |composer, _| composer.outgoing().is_empty()));
    assert!(bounds(cx, &format!("sent-file-{id}#1")).is_some(), "its picture, from its copy");

    // A file that can't be read as it goes: not sent, saying which, with Retry.
    let gone = folder.path().join("gone.png");
    std::fs::write(&gone, png(2)).unwrap();
    composer.update(cx, |composer, cx| composer.attach_named([gone.clone()], cx));
    std::fs::remove_file(&gone).unwrap();
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(matches!(view.read_with(cx, |view, _| view.entries().last().cloned()), Some(Entry::Outgoing { failed: Some(why), .. }) if why == "“gone.png” couldn’t be read."));
    assert!(bounds(cx, "not-sent").is_some());
}

/// A picture you send is a tile on your message, as the composer's was, in every state it's in
/// (sending, waiting for the agent's next step, not sent, its copy come without it, its copy with
/// it), as is a file that isn't a picture. Each picture is among the conversation's pictures.
#[gpui::test]
fn a_picture_you_send_is_a_tile_on_your_message_in_every_state(cx: &mut TestAppContext) {
    let png = |width: u32, height: u32| {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(width, height).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    };
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let composer = open_session(&workspace, "ses_recipes", cx);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    let folder = tempfile::tempdir().unwrap();
    let (note, shot, tall) = (folder.path().join("list.txt"), folder.path().join("Pasted Image.png"), folder.path().join("tall.png"));
    std::fs::write(&note, "rice").unwrap();
    std::fs::write(&shot, png(2880, 1800)).unwrap();
    std::fs::write(&tall, png(300, 1200)).unwrap();
    let send = |files: Vec<std::path::PathBuf>, words: &str, cx: &mut VisualTestContext| {
        composer.update(cx, |composer, cx| composer.attach_named(files, cx));
        let field = composer.read_with(cx, |composer, _| composer.field().clone());
        cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
        cx.simulate_input(words);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        stand_in.seen_at("POST", "kuvo/sessions/ses_recipes/send").last().and_then(|seen| seen.body.clone()).unwrap()["id"].as_str().unwrap().to_owned()
    };
    // (Every tile is the composer's: 88 points wide, whatever the picture's shape.)
    let size_of = |id: &str, cx: &mut VisualTestContext| bounds(cx, &format!("sent-file-{id}")).map(|b| f32::from(b.size.width).round());

    // (Its box's copies come without the files sent, as a box before files were kept.)
    stand_in.drop_files();
    // Sending: a tile each, the picture's and the note's.
    let id = send(vec![note.clone(), shot.clone()], "Which shelf?", cx);
    assert!(bounds(cx, "sending").is_some());
    assert_eq!(size_of(&format!("{id}#1"), cx), Some(88.));
    let names = view.read_with(cx, |view, _| view.entries().iter().find_map(|entry| match entry {
        Entry::Outgoing { files, .. } => Some(files.iter().map(|file| file.name.clone()).collect::<Vec<_>>()),
        _ => None,
    }));
    assert_eq!(names, Some(vec!["list.txt".to_owned(), "Pasted Image.png".to_owned()]), "every file, in the order attached");
    // Its copy came without them: still shown, from here.
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(read_now(&client, "ses_recipes").unwrap()), cx));
    cx.run_until_parked();
    assert!(matches!(view.read_with(cx, |view, _| view.entries().iter().find(|entry| entry.key() == id).cloned()), Some(Entry::Message(_))));
    assert_eq!(size_of(&format!("{id}#1"), cx), Some(88.), "its copy shows it as it went");

    // Waiting for the agent's next step: several, smaller, a tall one as tall as it may be.
    let mut working = read_now(&client, "ses_recipes").unwrap();
    working.running = true;
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(working.clone()), cx));
    cx.run_until_parked();
    let waiting = send(vec![shot.clone(), tall.clone()], "And these?", cx);
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(working.clone()), cx));
    cx.run_until_parked();
    assert!(bounds(cx, "at-next-step").is_some());
    assert_eq!(size_of(&format!("{waiting}#0"), cx), Some(88.));
    assert_eq!(size_of(&format!("{waiting}#1"), cx), Some(88.));

    // Not sent (its box turned it down): still there, as it was.
    stand_in.refuse_sends(REFUSED);
    let failed = send(vec![shot.clone()], "Once more", cx);
    assert!(bounds(cx, "not-sent").is_some());
    assert_eq!(size_of(&format!("{failed}#0"), cx), Some(88.));

    // Every one of them is among the conversation's pictures, for the viewer to go through.
    let all: Vec<String> = view.read_with(cx, |view, _| view.all_pictures().into_iter().map(|picture| picture.id).collect());
    for id in [format!("{id}#1"), format!("{waiting}#0"), format!("{waiting}#1"), format!("{failed}#0")] {
        assert!(all.contains(&id), "{id} in {all:?}");
    }
    let shown = bounds(cx, &format!("sent-file-{failed}#0")).unwrap();
    cx.simulate_click(shown.center(), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.viewing().map(str::to_owned)), Some(format!("{failed}#0")));
}

/// Its box's copy takes over from what was read here: this Mac's box names a picture sent from here
/// by its path, and it's read from the box, as small as it went.
#[gpui::test]
fn a_picture_you_sent_shows_from_its_box_copy_once_it_comes(cx: &mut TestAppContext) {
    let png = |width: u32, height: u32| {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(width, height).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    };
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let composer = open_session(&workspace, "ses_recipes", cx);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    let folder = tempfile::tempdir().unwrap();
    let (note, shot) = (folder.path().join("list.txt"), folder.path().join("shelf.png"));
    std::fs::write(&note, "rice").unwrap();
    std::fs::write(&shot, png(480, 300)).unwrap();
    composer.update(cx, |composer, cx| composer.attach_named([note.clone(), shot.clone()], cx));
    cx.simulate_input("Which shelf?");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let body = stand_in.seen_at("POST", "kuvo/sessions/ses_recipes/send").last().and_then(|seen| seen.body.clone()).unwrap();
    let id = body["id"].as_str().unwrap().to_owned();
    let size = |cx: &mut VisualTestContext| bounds(cx, &format!("sent-file-{id}#1")).map(|b| f32::from(b.size.width).round());
    assert_eq!(size(cx), Some(88.), "read here while it goes");
    // Its copy has it, by its path on the box's computer (this Mac): read from there.
    stand_in.put_file(&shot.to_string_lossy(), png(480, 300));
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(read_now(&client, "ses_recipes").unwrap()), cx));
    cx.run_until_parked();
    assert!(matches!(view.read_with(cx, |view, _| view.entries().iter().find(|entry| entry.key() == id).cloned()), Some(Entry::Message(_))));
    let copy = bounds(cx, &format!("sent-file-{id}@{}", shot.to_string_lossy())).expect("its copy's picture");
    assert_eq!(f32::from(copy.size.width).round(), 88.);
    assert!(!stand_in.seen_at("GET", "kuvo/file/preview").is_empty(), "asked of its box");
}

#[gpui::test]
fn a_box_copy_without_the_files_sent_keeps_them_shown(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.drop_files();
    let (workspace, cx) = open(cx, stand_in.clone());
    let composer = open_session(&workspace, "ses_recipes", cx);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    let folder = tempfile::tempdir().unwrap();
    let note = folder.path().join("list.txt");
    std::fs::write(&note, "rice").unwrap();
    composer.update(cx, |composer, cx| composer.attach_named([note.clone()], cx));
    cx.simulate_input("Here");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let id = stand_in.seen_at("POST", "kuvo/sessions/ses_recipes/send").last().and_then(|seen| seen.body.clone()).unwrap()["id"].as_str().unwrap().to_owned();
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(read_now(&client, "ses_recipes").unwrap()), cx));
    cx.run_until_parked();
    // Its copy in its place, once, and the file sent with it still shown under it.
    assert_eq!(view.read_with(cx, |view, _| view.entries().iter().filter(|entry| entry.key() == id).count()), 1);
    assert!(matches!(view.read_with(cx, |view, _| view.entries().iter().find(|entry| entry.key() == id).cloned()), Some(Entry::Message(_))));
    assert!(bounds(cx, &format!("sent-file-{}", note.to_string_lossy())).is_some(), "the files sent stay in sight, as tiles");
}

#[gpui::test]
fn a_message_of_only_pictures_from_the_phone_shows_them_and_one_that_fails_says_so_with_try_again(cx: &mut TestAppContext) {
    use base64::Engine as _;
    let png = |width: u32| {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(width, 10).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    };
    let stand_in = StandIn::at(Replies::Never, NOW);
    // As the box keeps a phone's photos: one the model reads, carried in the message; one kept on
    // its disk, named in the message's parts. No words.
    let kept = "/home/sam/.kuvo-code/attachments/ses_recipes/b10bd6c5/Photo 2.jpeg";
    stand_in.add_message("ses_recipes", json!({ "type": "user", "id": "msg_ph", "time": { "created": NOW - 60_000.0 }, "text": "",
        "files": [{ "mime": "image/png", "name": "Photo 1.png", "data": base64::engine::general_purpose::STANDARD.encode(png(30)) }],
        "metadata": { "kuvo": { "parts": { "words": "", "phone": true, "paths": [kept] } } } }));
    let (workspace, cx) = open(cx, stand_in.clone());
    open_session(&workspace, "ses_recipes", cx);
    cx.run_until_parked();
    assert!(bounds(cx, "sent-file-msg_ph#0").is_some(), "the photo it carried");
    // The one kept on its computer couldn't be read: its tile, with no preview, named by its file
    // alone (never its folder); a click reads it again.
    let failed = bounds(cx, &format!("sent-file-msg_ph@{kept}")).expect("a tile in its place");
    assert!(failed.size.width > px(0.));
    assert!(bounds(cx, "attached-name-Photo 2.jpeg").is_some() && bounds(cx, "attached-name-b10bd6c5/Photo 2.jpeg").is_none());
    stand_in.put_file(kept, png(40));
    cx.simulate_click(failed.center(), Modifiers::default());
    cx.run_until_parked();
    let shown = bounds(cx, &format!("sent-file-msg_ph@{kept}")).unwrap();
    assert_eq!(shown.size.width, px(88.), "shown once read");
}

#[gpui::test]
fn pictures_in_a_conversation_show_in_it_and_open_larger(cx: &mut TestAppContext) {
    use base64::Engine as _;
    let png = |width: u32, height: u32| {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(width, height).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    };
    let stand_in = StandIn::at(Replies::Never, NOW);
    // Yours, with a picture it carried; and the agent's reply, showing you a file on its computer.
    let yours = base64::engine::general_purpose::STANDARD.encode(png(40, 30));
    stand_in.add_message("ses_recipes", json!({ "type": "user", "id": "msg_p1", "time": { "created": NOW - 60_000.0 }, "text": "What's this?", "files": [{ "mime": "image/png", "name": "fridge.png", "data": yours }] }));
    stand_in.add_message("ses_recipes", json!({ "type": "assistant", "id": "msg_p2", "time": { "created": NOW - 50_000.0, "completed": NOW - 40_000.0 }, "agent": "build", "finish": "stop", "content": [
        { "type": "tool", "id": "prt_p", "name": "kuvo-browser_show_file", "state": { "status": "completed", "input": { "path": "/home/sam/plan one.png", "caption": "This week's plan" }, "content": [] } },
        { "type": "tool", "id": "prt_s", "name": "kuvo-browser_browser_screenshot", "state": { "status": "completed", "input": {}, "content": [{ "type": "file", "uri": format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png(20, 10))), "mime": "image/png" }] } },
        { "type": "text", "text": "Here's the plan, and last week's:\n\n![](/home/sam/last-week.png)\n\n![The site](https://example.com/shot.png)" },
    ] }));
    stand_in.put_file("/home/sam/plan one.png", png(1200, 600));
    stand_in.put_file("/home/sam/last-week.png", png(100, 900));
    let (workspace, cx) = open(cx, stand_in.clone());
    // (Tall enough to show the whole conversation.)
    cx.simulate_resize(size(px(1200.), px(2400.)));
    open_session(&workspace, "ses_recipes", cx);
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let all: Vec<String> = view.read_with(cx, |view, _| view.all_pictures().into_iter().map(|picture| picture.id).collect());
    assert_eq!(all, ["msg_p1#0", "msg_p2:0-shown", "msg_p2:2~0"], "a step's own screenshot isn't among them while it's folded");

    // Yours, a tile over your words as the composer's was; the one shown, from its computer, as
    // wide as the conversation (720 in this window), its shape kept.
    let mine = bounds(cx, "sent-file-msg_p1#0").expect("your picture is drawn");
    assert_eq!(mine.size.width, px(88.));
    let shown = bounds(cx, "picture-msg_p2:0-shown").expect("the picture shown is drawn");
    assert_eq!((shown.size.width, shown.size.height), (px(720.), px(360.)));
    let caption = bounds(cx, "shown-caption-msg_p2:0-shown").expect("its caption");
    assert!(caption.origin.y >= shown.bottom() && caption.origin.y - shown.bottom() <= px(6.), "just under it: {caption:?} {shown:?}");
    // One written in its words, from its computer too; a web address isn't fetched.
    let written = bounds(cx, "picture-msg_p2:2~0").expect("the picture in its words is drawn");
    assert_eq!(written.size.height, px(420.));
    assert!((f32::from(written.size.width) - 100. * 420. / 900.).abs() < 0.5, "fitted, as it is: {:?}", written.size);
    let asked = stand_in.seen_at("GET", "kuvo/file");
    assert_eq!(asked.len(), 2, "each read once, from the conversation's computer");

    // The screenshot the agent took for itself: inside its step, once that's opened.
    assert!(bounds(cx, "picture-msg_p2:1-0").is_none());
    view.update(cx, |view, cx| view.open_step("msg_p2", 1, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "picture-msg_p2:1-0").is_some(), "shown once the step is opened");

    // A click opens it over the conversation; → and ← go among its pictures; Escape closes.
    cx.simulate_click(shown.center(), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.viewing().map(str::to_owned)), Some("msg_p2:0-shown".into()));
    assert!(bounds(cx, "picture-viewer").is_some());
    cx.simulate_keystrokes("left");
    assert_eq!(view.read_with(cx, |view, _| view.viewing().map(str::to_owned)), Some("msg_p1#0".into()));
    cx.simulate_keystrokes("right");
    assert_eq!(view.read_with(cx, |view, _| view.viewing().map(str::to_owned)), Some("msg_p2:0-shown".into()));
    cx.simulate_keystrokes("escape");
    assert!(view.read_with(cx, |view, _| view.viewing().is_none()));
    assert!(bounds(cx, "picture-viewer").is_none());
}

#[gpui::test]
fn what_you_send_shows_at_once_and_the_boxs_copy_takes_its_place(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    open_session(&workspace, "ses_recipes", cx);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    let rows = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.entries().iter().map(|entry| entry.key().to_owned()).collect::<Vec<_>>());
    let before = rows(cx);

    // Sent: in the conversation at once, as you wrote it, before its box's word of it has come.
    cx.simulate_input("Something with lentils?");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let sent = stand_in.seen_at("POST", "kuvo/sessions/ses_recipes/send");
    let id = sent.last().and_then(|seen| seen.body.as_ref()).and_then(|body| body["id"].as_str()).expect("sent with its id").to_owned();
    let now = rows(cx);
    assert_eq!(now.len(), before.len() + 1);
    assert_eq!(now.last(), Some(&id));
    assert!(matches!(view.read_with(cx, |view, _| view.entries().last().cloned()), Some(Entry::Outgoing { words, failed: None, .. }) if words == "Something with lentils?"));
    // On its way with nothing under it to wait on (#809): the bubble as it will be once sent (its
    // words wrapping where they will then), and its row no taller.
    let bubble = format!("bubble-{}", now.len() - 1);
    let sending_bubble = bounds(cx, &bubble).expect("its bubble");
    let sending_row = bounds(cx, "sending").expect("on its way");
    assert!(sending_row.bottom() <= sending_bubble.bottom() + px(1.), "no Sending… line under it");

    // The box's copy comes (the same id): it takes the row's place, once.
    let conversation = read_now(&client, "ses_recipes").unwrap();
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation), cx));
    cx.run_until_parked();
    assert_eq!(bounds(cx, &bubble).map(|sent| sent.size), Some(sending_bubble.size), "the bubble doesn't change shape as it's sent");
    let after = rows(cx);
    assert_eq!(after.iter().filter(|key| **key == id).count(), 1, "no copy twice");
    assert!(matches!(view.read_with(cx, |view, _| view.entries().iter().find(|entry| entry.key() == id).cloned()), Some(Entry::Message(_))));
    assert!(bounds(cx, "sending").is_none());

    // One its box turned down stays in the conversation, saying why, with Retry; the composer is
    // free. (One its box doesn't answer waits for it instead: `sends_wait`.)
    stand_in.refuse_sends(REFUSED);
    cx.simulate_input("And with rice?");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(matches!(view.read_with(cx, |view, _| view.entries().last().cloned()), Some(Entry::Outgoing { failed: Some(why), .. }) if why == REFUSED));
    assert!(bounds(cx, "not-sent").is_some());
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    assert_eq!(typed(&composer, cx), (String::new(), None));
    let failed = stand_in.seen_at("POST", "kuvo/sessions/ses_recipes/send").last().and_then(|seen| seen.body.clone()).unwrap();
    // Said as the one notice under its message (#339): its glyph, under the bubble, Edit and
    // Remove in it (asked again, its box would say the same: no Retry).
    let notice = bounds(cx, "not-sent").unwrap();
    let last = rows(cx).len() - 1;
    let unsent = bounds(cx, &format!("bubble-{last}")).expect("its bubble");
    assert!(notice.top() >= unsent.bottom(), "under its message");
    assert!(bounds(cx, "not-sent-icon").is_some_and(|icon| notice.contains(&icon.center())), "the notice's glyph");
    let id = failed["id"].as_str().unwrap();
    for action in ["edit-unsent", "remove-unsent"] {
        assert!(bounds(cx, &format!("{action}-{id}")).is_some_and(|button| notice.contains(&button.center())), "{action} in the notice");
    }
    assert!(bounds(cx, &format!("retry-{id}")).is_none());

    // Remove takes it out of the conversation, and nothing goes.
    stand_in.sends_go();
    let sends = stand_in.seen_at("POST", "kuvo/sessions/ses_recipes/send").len();
    let remove = bounds(cx, &format!("remove-unsent-{id}")).expect("Remove");
    cx.simulate_click(remove.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(!rows(cx).contains(&id.to_owned()) && bounds(cx, "not-sent").is_none());
    assert_eq!(stand_in.seen_at("POST", "kuvo/sessions/ses_recipes/send").len(), sends);

    // Edit, on one that couldn't go, puts it back in the composer to change.
    stand_in.refuse_sends(REFUSED);
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_input("Or with beans?");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let beans = view.read_with(cx, |view, _| view.entries().iter().rev().find_map(|entry| match entry {
        Entry::Outgoing { id, failed: Some(_), .. } => Some(id.clone()),
        _ => None,
    })).expect("not sent");
    let edit = bounds(cx, &format!("edit-unsent-{beans}")).expect("Edit");
    cx.simulate_click(edit.center(), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(typed(&composer, cx).0, "Or with beans?");
    assert!(!rows(cx).contains(&beans));
}

#[gpui::test]
fn pasting_a_screenshot_or_copied_files_attaches_them_and_text_still_pastes(cx: &mut TestAppContext) {
    use gpui::{ClipboardEntry, ClipboardItem, ExternalPaths, Image, ImageFormat};
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let pasted = tempfile::tempdir().unwrap();
    cx.update(|_, cx| cx.set_global(kuvo::pasted::PastedFolder(pasted.path().to_path_buf())));
    let composer = open_session(&workspace, "ses_recipes", cx);
    let screenshot = {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(3, 2).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    };

    // A copied screenshot (a picture, no text): ⌘V attaches it, kept as a file, and names it.
    cx.write_to_clipboard(ClipboardItem::from(Image::from_bytes(ImageFormat::Png, screenshot.clone())));
    cx.simulate_keystrokes("secondary-v");
    cx.run_until_parked();
    let attached = composer.read_with(cx, |composer, _| composer.attached().to_vec());
    assert_eq!(attached.len(), 1);
    assert_eq!(std::fs::read(&attached[0]).unwrap(), screenshot);
    assert!(attached[0].file_name().unwrap().to_string_lossy().starts_with("Pasted Image "));
    let picture = attached[0].file_name().unwrap().to_string_lossy().into_owned();
    assert_eq!(typed(&composer, cx).0, format!("[{picture}] "), "named where you're writing, by its file name (#5269)");
    assert!(bounds(cx, "attachments").is_some());

    // Files copied in the Finder (their names come as text too): attached, the names not typed.
    let folder = tempfile::tempdir().unwrap();
    let (note, photo) = (folder.path().join("list.txt"), folder.path().join("fridge.jpg"));
    std::fs::write(&note, "rice").unwrap();
    std::fs::write(&photo, b"jpeg").unwrap();
    cx.write_to_clipboard(ClipboardItem {
        entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths([note.clone(), photo.clone()].into_iter().collect())), ClipboardEntry::from("list.txt\nfridge.jpg".to_owned())],
    });
    cx.simulate_keystrokes("secondary-v");
    cx.run_until_parked();
    assert_eq!(composer.read_with(cx, |composer, _| composer.attached().to_vec()), [attached[0].clone(), note.clone(), photo.clone()]);
    assert_eq!(typed(&composer, cx).0, format!("[{picture}] [list.txt] [fridge.jpg] "), "each file named; their names not pasted as text too");

    // Text pastes as text, as ever.
    cx.write_to_clipboard(ClipboardItem::new_string("What's in the fridge?".into()));
    cx.simulate_keystrokes("secondary-v");
    cx.run_until_parked();
    assert_eq!(typed(&composer, cx).0, format!("[{picture}] [list.txt] [fridge.jpg] What's in the fridge?"));
    assert_eq!(composer.read_with(cx, |composer, _| composer.attached().len()), 3);

    // Send takes the pasted picture with the rest, as a file on this Mac's box.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let sent = stand_in.seen_at("POST", "kuvo/sessions/ses_recipes/send");
    let body = sent.last().and_then(|seen| seen.body.clone()).expect("sent");
    assert_eq!(body["files"].as_array().map(Vec::len), Some(3));
    assert!(body["files"][0]["name"].as_str().unwrap().starts_with("Pasted Image "));
}

#[gpui::test]
fn at_can_name_a_session_in_the_first_message(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let landing = workspace.read_with(cx, |workspace, _| workspace.landing().clone());
    let field = landing.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_input("@Rate lim");
    cx.simulate_keystrokes("enter enter");
    cx.run_until_parked();
    let sent = stand_in.seen().into_iter().find(|seen| seen.method == "POST" && seen.path.ends_with("/send")).unwrap();
    assert_eq!(sent.body.unwrap()["named"], json!(["ses_limits"]));
}

#[gpui::test]
fn ampersand_is_plain_text(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let composer = open_session(&workspace, "ses_recipes", cx);
    cx.simulate_input("Ask &Mira");
    assert!(composer.read_with(cx, |composer, cx| composer.shown_offers(cx).is_empty()));
    assert!(stand_in.seen_at("GET", "kuvo/sessions/ses_recipes/mentions").is_empty());
}

#[gpui::test]
fn at_lists_bot_faces_and_sessions_and_sends_the_pick(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let composer = open_session(&workspace, "ses_recipes", cx);
    cx.simulate_input("@");
    let offers = composer.read_with(cx, |composer, cx| composer.shown_offers(cx));
    assert!(offers.iter().any(|offer| offer.icon == Some(kuvo_ui::IconName::Message)));
    assert!(offers.iter().all(|offer| offer.bot.is_some() || offer.icon == Some(kuvo_ui::IconName::Message)));
    let faces = offers.iter().filter_map(|offer| offer.bot.as_ref()).map(|bot| (bot.id.as_str(), bot.look.shape.as_str())).collect::<Vec<_>>();
    assert_eq!(faces, [
        ("bot_mira", "round"), ("bot_inbox", "squircle"), ("bot_release", "pebble"),
        ("bot_docs", "gem"), ("bot_scout", "gem"), ("bot_wren", "bloom"),
    ]);
    assert!(stand_in.seen_at("GET", "kuvo/sessions/ses_recipes/mentions").iter().all(|seen| seen.path.contains("for=agents")));
    assert!(bounds(cx, "mention-face-bot_mira").is_some());
    assert!(bounds(cx, "mention-face-bot_scout").is_some());
    cx.simulate_input("mi");
    cx.simulate_keystrokes("enter");
    assert_eq!(typed(&composer, cx).0, "@Mira ");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let sent = stand_in.seen_at("POST", "kuvo/sessions/ses_recipes/send").last().and_then(|seen| seen.body.clone()).expect("sent");
    assert_eq!(sent["named"], json!(["ses_mira"]));
    assert_eq!(sent["words"], json!("@Mira "));
}

#[gpui::test]
fn the_queue_shows_what_waits_and_a_message_taken_back_comes_to_the_composer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let composer = open_session(&workspace, "ses_signup", cx);
    assert!(bounds(cx, "queue").is_some());
    assert!(bounds(cx, "queued-msg_q1").is_some() && bounds(cx, "queued-msg_q2").is_some());

    // Edit keeps the message in place while its words are in the composer.
    click(cx, "queue-more-msg_q2");
    assert!(bounds(cx, "menu-item-Edit").is_none(), "another agent's letter can't be edited");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    click(cx, "queue-more-msg_q1");
    click(cx, "menu-item-Edit");
    assert!(bounds(cx, "editing-msg_q1").is_some());
    assert_eq!(typed(&composer, cx).0, "Then do the same for the password field: keep it, and say what's wrong with it");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    click(cx, "remove-msg_q1");

    // Remove: gone, and the queue with it once nothing waits.
    let remove = bounds(cx, "remove-msg_q2").expect("Remove");
    cx.simulate_click(remove.center(), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(stand_in.seen_at("DELETE", "kuvo/sessions/ses_signup/queue/msg_q2").len(), 1);
    assert!(bounds(cx, "queue").is_none());
}

#[gpui::test]
fn a_command_taken_back_to_edit_comes_back_as_its_box_says(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    // A command queued: its box says Edit puts it back with the command in front, to run again.
    stand_in.set_queue("ses_signup", vec![json!({ "id": "msg_c1", "words": "the tests", "files": [], "from": null, "on": "engine", "delivery": "queue", "held": false, "draft": "/review the tests" })]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let composer = open_session(&workspace, "ses_signup", cx);
    click(cx, "queue-more-msg_c1");
    click(cx, "menu-item-Edit");
    assert_eq!(typed(&composer, cx).0, "/review the tests");
}

#[gpui::test]
fn followed_live_an_ask_comes_over_the_message_box_and_the_queue_shows_as_it_changes(cx: &mut TestAppContext) {
    // The follows run on threads of their own from the moment the window opens: what they hand on
    // is let in from then, not only from the first wait (#5217: a follow that handed something on
    // before it failed the run as not deterministic, about one run in four).
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut second = kuvo::stand_in::redis_permission();
    second["id"] = json!("per_push");
    let client = BoxClient::new(stand_in.clone());
    // Live: the box is followed on threads of their own, as the app follows it.
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(800.)));
    workspace.update_in(cx, |workspace, window, cx| workspace.open_session("ses_limits", window, cx));
    // (Opened once its box says where it runs.)
    until(cx, &workspace, |cx| workspace.read_with(cx, |workspace, _| workspace.conversation().is_some()));
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().expect("its conversation, once its place is read").clone());
    let card = view.read_with(cx, |view, _| view.asks().clone());
    let field = view.read_with(cx, |view, cx| view.composer().read(cx).field().clone());
    until(cx, &view, |cx| view.read_with(cx, |view, _| !view.entries().is_empty()));
    assert!(cx.update(|window, cx| field.focus_handle(cx).is_focused(window)), "nothing asked: the composer has the keyboard");

    // Asks come while you're in the message box: the keyboard stays there.
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::redis_permission(), second]);
    until(cx, &view, |cx| card.read_with(cx, |card, _| card.is_asking()));
    assert!(box_has_keys(&view, cx));

    // Answered: whether the box's word that it's gone comes before the answer's own reply or
    // after it, the next one shows, and takes no key until it's been there a moment.
    to_card(cx);
    cx.simulate_keystrokes("enter");
    until(cx, &view, |cx| card.read_with(cx, |card, _| card.place().shown() == Some("per_push")) && stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/per_redis").len() == 1);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/per_push").is_empty());
    settled(cx);
    click(cx, "ask-choice-reject");
    until(cx, &view, |cx| !card.read_with(cx, |card, _| card.is_asking()));
    let answered = stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/per_push");
    assert_eq!(answered.last().and_then(|seen| seen.body.clone()), Some(json!({ "answer": "reject" })));
    assert!(box_has_keys(&view, cx), "the keyboard is back in the message box");

    // The queue, as the box changes it.
    stand_in.set_queue("ses_limits", vec![json!({ "id": "msg_q9", "words": "Then add a test for the header", "files": [], "from": null, "on": "engine", "delivery": "queue", "held": false })]);
    until(cx, &view, |cx| view.read_with(cx, |view, _| view.queued().len() == 1));
    assert!(bounds(cx, "queued-msg_q9").is_some());
}

/// What's offered is read in the conversation's folder, and in the project a new one starts in, so a
/// model only that project's own settings add is offered there, with its efforts
/// (`models.offered.folder`); a chat's, with no project, is the box's own.
#[gpui::test]
fn whats_offered_is_read_in_the_conversations_folder(cx: &mut TestAppContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    let folders = |stand_in: &StandIn| -> Vec<Option<String>> {
        stand_in
            .seen_at("GET", "kuvo/models/offered")
            .into_iter()
            .map(|seen| seen.path.split_once('?').and_then(|(_, query)| query.split('&').find_map(|pair| pair.strip_prefix("folder=")).map(|folder| folder.replace("%2F", "/"))))
            .collect()
    };
    let client = BoxClient::new(stand_in.clone());
    let api = Some("/Users/sam/Projects/api".to_owned());
    let conversation = cx.new(|cx| Composer::in_folder(client.clone(), kuvo::composer::Target::Session { id: "ses_limits".into(), place: Where::Engine }, api.clone(), true, cx));
    cx.run_until_parked();
    assert_eq!(folders(&stand_in), vec![api.clone()], "read there from the first read");
    // The same folder again reads nothing more; another (a conversation moved) reads there.
    assert!(!conversation.update(cx, |composer, cx| composer.set_folder(api.clone(), cx)));
    assert!(conversation.update(cx, |composer, cx| composer.set_folder(Some("/Users/sam/Projects/web".into()), cx)));
    cx.run_until_parked();
    assert_eq!(folders(&stand_in), vec![api, Some("/Users/sam/Projects/web".to_owned())]);

    let stand_in = StandIn::at(Replies::Never, NOW);
    let client = BoxClient::new(stand_in.clone());
    let landing = cx.new(|cx| Composer::new(client, kuvo::composer::Target::New(StartIn::Project("/Users/sam/Projects/website".into())), true, cx));
    cx.run_until_parked();
    assert_eq!(folders(&stand_in), vec![Some("/Users/sam/Projects/website".to_owned())]);
    landing.update(cx, |composer, cx| {
        composer.set_start(StartIn::Chat, cx);
        composer.read_models(cx);
    });
    cx.run_until_parked();
    assert_eq!(folders(&stand_in), vec![Some("/Users/sam/Projects/website".to_owned()), None], "a chat: the box's own lists");
}

/// A conversation's composer follows its folder as the box's list has it: what's offered is read
/// there (a conversation moved, or one opened before the list knew it).
#[gpui::test]
fn a_composer_follows_its_conversations_folder_from_the_list(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let composer = open_session(&workspace, "ses_limits", cx);
    let folder = || composer.read_with(cx, |composer, _| composer.folder().map(str::to_owned));
    let was = folder();
    assert!(was.is_some(), "its folder, as the list had it when it opened");
    // Moved to another folder: the list says so, and the composer reads there.
    stand_in.set_facts("ses_limits", |facts| facts["directory"] = json!("/Users/sam/Projects/api-moved"));
    workspace.update(cx, |workspace, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert_eq!(composer.read_with(cx, |composer, _| composer.folder().map(str::to_owned)), Some("/Users/sam/Projects/api-moved".to_owned()));
}

#[gpui::test]
fn a_compaction_shows_only_the_working_row_until_it_finishes(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    open_session(&workspace, "ses_recipes", cx);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());

    let mut done = read_now(&client, "ses_recipes").unwrap();
    let completed: Message = serde_json::from_value(json!({
        "type": "compaction", "id": "msg_cmp_done", "time": { "created": NOW + 50.0, "completed": NOW + 60.0 }, "status": "completed", "reason": "auto"
    })).unwrap();
    done.catch_up(vec![completed], None, &[], Some(false));
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(done), cx));
    cx.run_until_parked();
    assert!(bounds(cx, "entry-msg_cmp_done").is_some(), "compaction row rendered");

    let mut active = read_now(&client, "ses_recipes").unwrap();
    let running_compaction: Message = serde_json::from_value(json!({
        "type": "compaction", "id": "msg_cmp_run", "time": { "created": NOW + 100.0 }, "status": "running",
        "title": "Summarizing the conversation…", "workingTitle": "Summarizing the conversation…", "reason": "auto"
    })).unwrap();
    active.catch_up(vec![running_compaction], None, &[], Some(true));
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(active), cx));
    cx.run_until_parked();
    let rows = view.read_with(cx, |view, _| view.entries().to_vec());
    assert!(matches!(rows.as_slice(), [Entry::Working(live)] if live.words.object == "Summarizing the conversation…"), "{rows:?}");
    assert!(bounds(cx, "entry-working").is_some(), "summarizing row rendered");
}

#[gpui::test]
fn attachments_go_with_a_send_and_stay_when_a_new_session_send_fails(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let folder = std::env::temp_dir().join(format!("kuvo-attach-keep-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let note = folder.join("spec.md");
    std::fs::write(&note, "keep me").unwrap();

    // Existing session: what's sent takes its files, "!" and "/" texts included (they're messages).
    let recipes = open_session(&workspace, "ses_recipes", cx);
    for text in ["!ls", "/compact"] {
        recipes.update(cx, |composer, cx| composer.attach([note.clone()], cx));
        cx.run_until_parked();
        cx.simulate_input(text);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(recipes.read_with(cx, |composer, _| composer.attached().is_empty()), "{text}: sent, with its files");
    }
    let landing = workspace.read_with(cx, |workspace, _| workspace.landing().clone());
    let landing_field = landing.read_with(cx, |composer, _| composer.field().clone());

    // A refused first draft keeps its words and files together for Edit.
    stand_in.refuse_sends("The engine refused this message.");
    workspace.update_in(cx, |workspace, window, cx| workspace.new_session(None, window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.focus(&landing_field.focus_handle(cx), cx));
    landing.update(cx, |composer, cx| composer.attach([note.clone()], cx));
    cx.simulate_input("Check this file");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let failed_composer = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).composer().clone());
    assert!(failed_composer.read_with(cx, |composer, _| composer.outgoing().iter().any(|message|
        message.words == "Check this file" && message.failed.is_some() && message.files == [note.clone()])));

    std::fs::remove_dir_all(&folder).ok();
}

/// Pictures a bot shows are drawn at their own shape with nothing around them (#5075): several in a
/// row share its width by their shapes, as tall as each other; a tall one is as tall as it may be;
/// ones that would get too small to read stack.
#[gpui::test]
fn shown_pictures_keep_their_shape_share_a_row_and_stack_when_too_small(cx: &mut TestAppContext) {
    let png = |width: u32, height: u32| {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(width, height).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    };
    let stand_in = StandIn::at(Replies::Never, NOW);
    let shown = |n: usize, path: &str| json!({ "type": "tool", "id": format!("prt_{n}"), "name": "kuvo-browser_show_file", "state": { "status": "completed", "input": { "path": path, "caption": format!("Shot {n}") }, "content": [] } });
    let text = |words: &str| json!({ "type": "text", "text": words });
    stand_in.add_message("ses_recipes", json!({ "type": "assistant", "id": "msg_r", "time": { "created": NOW - 50_000.0, "completed": NOW - 40_000.0 }, "agent": "build", "finish": "stop", "content": [
        shown(0, "/home/sam/a.png"), shown(1, "/home/sam/b.png"), shown(2, "/home/sam/c.png"),
        text("A tall one:"),
        shown(4, "/home/sam/tall.png"),
        text("And two wide ones:"),
        shown(6, "/home/sam/wide-1.png"), shown(7, "/home/sam/wide-2.png"),
    ] }));
    let sizes = [("a", 800, 500), ("b", 640, 500), ("c", 1000, 500), ("tall", 300, 1200), ("wide-1", 3000, 500), ("wide-2", 3000, 500)];
    for (name, width, height) in sizes {
        stand_in.put_file(&format!("/home/sam/{name}.png"), png(width, height));
    }
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.simulate_resize(size(px(1200.), px(2400.)));
    open_session(&workspace, "ses_recipes", cx);
    cx.run_until_parked();
    let at = |n: usize, cx: &mut VisualTestContext| bounds(cx, &format!("picture-msg_r:{n}-shown")).unwrap_or_else(|| panic!("picture {n}"));
    let shape = |b: Bounds<Pixels>| f32::from(b.size.width) / f32::from(b.size.height);

    // Three in a row: as tall as each other, each its own shape, the row as wide as the conversation.
    let row = [at(0, cx), at(1, cx), at(2, cx)];
    for (b, (_, width, height)) in row.iter().zip(sizes) {
        assert!((b.size.height - row[0].size.height).abs() < px(0.5), "as tall as each other: {row:?}");
        assert!((shape(*b) - width as f32 / height as f32).abs() < 0.02, "its own shape: {b:?}");
        assert!((b.origin.y - row[0].origin.y).abs() < px(0.5), "in one row: {row:?}");
    }
    assert!((row[2].right() - row[0].left() - px(720.)).abs() < px(1.), "sharing the conversation's width: {row:?}");
    assert!(bounds(cx, "shown-caption-msg_r:1-shown").is_some_and(|caption| caption.origin.y >= row[1].bottom()), "each caption under its picture");

    // A tall one: as tall as one alone may be, its shape kept.
    let tall = at(4, cx);
    assert_eq!((tall.size.width, tall.size.height), (px(120.), px(480.)));

    // Two wide ones too small to read side by side: one under the other, each across the conversation.
    let (first, second) = (at(6, cx), at(7, cx));
    assert!(second.origin.y > first.bottom(), "stacked: {first:?} {second:?}");
    assert_eq!((first.size.width, first.size.height), (px(720.), px(120.)));
    assert_eq!(second.size, first.size);
}

/// The user's 11-21 case (#948): a bot ran a command, then showed several pictures with show_file,
/// drawn as a strip under the step. A click on one opens it in the viewer, and ← → go among that
/// message's pictures.
#[gpui::test]
fn pictures_shown_after_a_command_open_in_the_viewer(cx: &mut TestAppContext) {
    let png = |width: u32, height: u32| {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(width, height).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    };
    let stand_in = StandIn::at(Replies::Never, NOW);
    let shown = |n: usize, path: &str| json!({ "type": "tool", "id": format!("prt_{n}"), "name": "kuvo-browser_show_file", "state": { "status": "completed", "input": { "path": path }, "content": [] } });
    stand_in.add_message("ses_mira", json!({ "type": "assistant", "id": "msg_d", "time": { "created": NOW - 50_000.0, "completed": NOW - 40_000.0 }, "agent": "build", "finish": "stop", "content": [
        { "type": "tool", "id": "prt_0", "name": "bash", "state": { "status": "completed", "input": { "command": "printf done" }, "output": "done", "metadata": {} } },
        shown(1, "/home/sam/insights-light.png"),
        shown(2, "/home/sam/insights-dark.png"),
        shown(3, "/home/sam/insights-wide.png"),
        { "type": "text", "text": "The drafts are above." },
    ] }));
    for (path, width) in [("/home/sam/insights-light.png", 800), ("/home/sam/insights-dark.png", 640), ("/home/sam/insights-wide.png", 1000)] {
        stand_in.put_file(path, png(width, 500));
    }
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.simulate_resize(size(px(1200.), px(2400.)));
    // In a bot's own conversation, as the user saw it (Kuvo Foreman's).
    let at = bounds(cx, "bot-bot_mira").expect("Mira's row");
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.bot_chat().expect("Mira's conversation").1.clone());
    let tile = bounds(cx, "picture-msg_d:2-shown").expect("the second picture is drawn in the strip");
    cx.simulate_click(tile.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(bounds(cx, "picture-viewer").is_some(), "a click opens it in the viewer");
    assert_eq!(view.read_with(cx, |view, _| view.viewing().map(str::to_owned)), Some("msg_d:2-shown".into()));
    cx.simulate_keystrokes("right");
    assert_eq!(view.read_with(cx, |view, _| view.viewing().map(str::to_owned)), Some("msg_d:3-shown".into()));
    cx.simulate_keystrokes("left");
    cx.simulate_keystrokes("left");
    assert_eq!(view.read_with(cx, |view, _| view.viewing().map(str::to_owned)), Some("msg_d:1-shown".into()));
    cx.simulate_keystrokes("escape");
    assert!(bounds(cx, "picture-viewer").is_none());
}

#[gpui::test]
fn a_passkey_request_uses_the_conversations_card_and_only_its_offered_answers(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let card = |kind, id| {
        let request = json!({"id":id,"session":"ses_limits","kind":kind,"host":"fixture.test",
            "instruction":"Finish signing in.", "passkey":true});
        json!(kuvo_protocol::browser::passkey_card(&request).unwrap())
    };
    stand_in.set_asks("ses_limits", vec![card("action", "browser_first"), card("code", "browser_second")]);
    let (workspace, cx) = open(cx, stand_in.clone());
    open_asking(&workspace, "ses_limits", cx);
    assert!(bounds(cx, "ask-card").is_some());
    assert!(bounds(cx, "ask-choice-reject").is_some());
    click(cx, "ask-choice-once");
    let answered = stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/browser_first");
    assert_eq!(answered[0].body, Some(json!({"answer":"once"})));
    assert!(bounds(cx, "ask-choice-once").is_none());
    // The second press of a double click isn't the next request's; one after it is.
    click(cx, "ask-choice-reject");
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/browser_second").is_empty());
    settled(cx);
    click(cx, "ask-choice-reject");
    let answered = stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/browser_second");
    assert_eq!(answered[0].body, Some(json!({"answer":"reject"})));
    assert!(bounds(cx, "ask-card").is_none());
    assert!(bounds(cx, "composer-card").is_some());
}

#[gpui::test]
fn missing_api_key_is_saved_only_in_vault_and_given_once(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    cx.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::vault_ask_for_key(false)]);
    let history = stand_in.messages_of("ses_limits");
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, _) = open_asking(&workspace, "ses_limits", cx);
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    let add = || stand_in.seen_at("POST", "kuvo/vault/items");
    let replies = || stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/q_openai");
    click(cx, "ask-key-save");
    assert!(add().is_empty());
    click(cx, "ask-key-rename");
    cx.simulate_keystrokes("secondary-a backspace");
    click(cx, "ask-key-value");
    cx.simulate_input("test");
    cx.run_until_parked();
    click(cx, "ask-key-save");
    assert!(add().is_empty(), "a name is required too");
    click(cx, "ask-key-name");
    cx.simulate_input("Staging API");
    click(cx, "ask-key-done");
    click(cx, "ask-key-value");
    cx.simulate_keystrokes("secondary-a");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("synthetic-secret".into()));
    cx.simulate_keystrokes("secondary-v");
    cx.run_until_parked();
    cx.update(|_, cx| kuvo::unsent::write_now(cx).unwrap());
    for file in std::fs::read_dir(folder.path()).unwrap() {
        assert!(!std::fs::read_to_string(file.unwrap().path()).unwrap().contains("synthetic-secret"));
    }
    stand_in.vault_refuses(Some("Locked"));
    click(cx, "ask-key-save");
    assert_eq!(add().len(), 1);
    assert!(replies().is_empty());
    assert!(bounds(cx, "ask-failed").is_some());
    stand_in.vault_refuses(None);
    click(cx, "ask-key-save");
    assert_eq!(add().len(), 1, "failed save cleared the key");
    let owner = || stand_in.seen_at("POST", "kuvo/vault/asks/q_openai").into_iter().map(|r| r.body.unwrap()).collect::<Vec<_>>();
    assert_eq!(owner()[1]["answer"], "releaseKey");
    click(cx, "ask-key-value");
    cx.simulate_keystrokes("secondary-v");
    cx.run_until_parked();
    click(cx, "ask-key-save");
    assert_eq!(add().len(), 2);
    assert!(add()[1].body == Some(json!({"kind":"key","name":"Staging API","values":{"value":"synthetic-secret"},"onlyHere":false,"who":[],"inlineKey":true})));
    assert!(replies().is_empty());
    let receipts = owner();
    assert_eq!(receipts.len(), 4);
    assert_eq!(receipts[2]["answer"], "reserveKey");
    assert_eq!(receipts[3], json!({"answer":"allowKey","item":"v_stagingapi","changed":NOW as u64,
        "session":"ses_limits","ticket":receipts[2]["ticket"],"revision":null}));
    assert!(stand_in.seen().iter().all(|r| r.path == "kuvo/vault/items" || !format!("{:?}", r.body).contains("synthetic-secret")));
    assert_eq!(stand_in.messages_of("ses_limits"), history);
    assert!(typed(&composer, cx).0.is_empty());
    assert!(bounds(cx, "ask-card").is_none());
}

#[gpui::test]
fn vault_save_only_without_new_fields_can_only_decline(cx: &mut TestAppContext) {
    // Exactly the fields an earlier version can see.
    let mut card = kuvo::stand_in::vault_ask_to_save(true);
    let fields = card.as_object_mut().unwrap();
    fields.remove("saveItem");
    fields.remove("saveConflict");
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_asks("ses_limits", vec![card]);
    let (workspace, cx) = open(cx, stand_in.clone());
    open_asking(&workspace, "ses_limits", cx);
    assert!(bounds(cx, "ask-note").is_some());
    for control in ["ask-key-value", "ask-saved", "ask-choice-once", "ask-choice-always"] {
        assert!(bounds(cx, control).is_none());
    }
    click(cx, "ask-choice-reject");
    assert!(stand_in.seen_at("POST", "kuvo/vault/items").is_empty());
    assert!(bounds(cx, "ask-card").is_none());
}

#[gpui::test]
fn vault_save_only_a_name_taken_while_typing_requires_a_new_choice(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::vault_ask_to_save(false)]);
    let (workspace, cx) = open(cx, stand_in.clone());
    open_asking(&workspace, "ses_limits", cx);
    click(cx, "ask-key-value");
    cx.simulate_input("private-fixture");
    cx.run_until_parked();
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::vault_ask_to_save(true)]);
    click(cx, "ask-key-save");
    assert!(stand_in.seen_at("POST", "kuvo/vault/items").is_empty());
    assert!(bounds(cx, "ask-key-replace").is_some());
    click(cx, "ask-key-save");
    let writes = stand_in.seen_at("POST", "kuvo/vault/items");
    assert_eq!(writes.len(), 1);
    let item = writes[0].body.as_ref().unwrap();
    assert!(item["name"] == "STAGING_API_KEY (2)" && item["values"]["value"] == "private-fixture");
}

/// The keyboard alone: Return saves from the field, ends a rename, and never decides about a name
/// that's taken.
#[gpui::test]
fn vault_save_only_works_from_the_keyboard(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut second = kuvo::stand_in::vault_ask_to_save(true);
    second["id"] = json!("q_second");
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::vault_ask_to_save(false), second]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (_, card) = open_asking(&workspace, "ses_limits", cx);
    if bounds(cx, "ask-stack").is_some() { click(cx, "ask-stack"); }
    let adds = || stand_in.seen_at("POST", "kuvo/vault/items").into_iter().map(|r| r.body.unwrap()).collect::<Vec<_>>();
    cx.update(|window, cx| card.update(cx, |card, cx| card.open(window, cx)));
    quiet(cx);
    cx.simulate_keystrokes("enter");
    assert!(adds().is_empty(), "nothing is pasted yet");
    cx.simulate_input("private-fixture");
    let press = |keys: &str, cx: &mut VisualTestContext| {
        cx.simulate_keystrokes(keys);
        cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
        cx.run_until_parked();
    };
    // Tab to Rename, a new name, and Return back to the field.
    press("tab enter", cx);
    assert!(bounds(cx, "ask-key-name").is_some());
    cx.simulate_keystrokes("secondary-a backspace");
    cx.simulate_input("Deploy key");
    cx.simulate_keystrokes("enter");
    assert!(bounds(cx, "ask-key-name").is_none() && adds().is_empty());
    cx.simulate_keystrokes("enter");
    assert_eq!(adds().len(), 1);
    assert!(adds()[0]["name"] == "Deploy key" && adds()[0]["values"]["value"] == "private-fixture");
    // The next one's name is taken: Return leaves that to a choice.
    quiet(cx);
    cx.simulate_input("private-fixture");
    cx.simulate_keystrokes("enter");
    assert_eq!(adds().len(), 1, "Return chose for them");
    assert!(card_has_keys(&card, cx));
    // Rename, Don’t Save, Replace, Keep Both.
    press("tab tab tab tab enter", cx);
    let last = adds().pop().unwrap();
    assert!(adds().len() == 2 && last["name"] == "STAGING_API_KEY (2)" && last["replaceSaved"].is_null());
}

/// A wrong paste: why it wasn't saved is said, and it's put right in the same field.
#[gpui::test]
fn vault_save_only_says_what_is_wrong_with_a_paste_and_keeps_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::vault_ask_to_save(false)]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (_, card) = open_asking(&workspace, "ses_limits", cx);
    let failed = |cx: &mut VisualTestContext| card.read_with(cx, |card, _| card.failed().map(str::to_owned));
    let adds = || stand_in.seen_at("POST", "kuvo/vault/items").len();
    quiet(cx);
    click(cx, "ask-key-value");
    cx.simulate_input("private-fixture");
    stand_in.vault_refuses(Some("That isn’t a private key."));
    click(cx, "ask-key-save");
    assert_eq!(failed(cx).as_deref(), Some("That isn’t a private key."));
    // The main computer can't be reached: it can be tried again from here.
    stand_in.vault_unsure();
    click(cx, "ask-key-save");
    assert!(failed(cx).is_some());
    stand_in.vault_refuses(None);
    click(cx, "ask-key-save");
    assert_eq!(adds(), 3);
    let receipts: Vec<_> = stand_in.seen_at("POST", "kuvo/vault/asks/q_openai").into_iter().map(|r| r.body.unwrap()["answer"].clone()).collect();
    assert_eq!(receipts, ["reserveSave", "releaseKey", "reserveSave", "releaseKey", "reserveSave", "saved"]);
    assert!(bounds(cx, "ask-card").is_none());
}

/// This computer's Kuvo hasn't updated yet: said so, and nothing leaves the card.
#[gpui::test]
fn vault_save_only_waits_for_this_computers_update(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_lacks(&[kuvo_box::vault::REQUEST_SAVE]);
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::vault_ask_to_save(false)]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (_, card) = open_asking(&workspace, "ses_limits", cx);
    click(cx, "ask-key-value");
    cx.simulate_input("private-fixture");
    click(cx, "ask-key-save");
    assert!(card.read_with(cx, |card, _| card.failed().is_some_and(|why| why.contains("updating"))));
    assert!(stand_in.seen_at("POST", "kuvo/vault/items").is_empty() && stand_in.seen_at("POST", "kuvo/vault/asks/q_openai").is_empty());
}

/// Keep Both, and its answer was lost: it's tried again under the same name, never a further one,
/// though that one counts as taken by now. And a paste stays while another request is looked at.
#[gpui::test]
fn vault_save_only_tries_an_unsure_save_again_under_the_same_name(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut second = kuvo::stand_in::vault_ask_to_save(false);
    second["id"] = json!("q_second");
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::vault_ask_to_save(false), second.clone()]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (_, card) = open_asking(&workspace, "ses_limits", cx);
    let names = || stand_in.seen_at("POST", "kuvo/vault/items").into_iter().map(|r| r.body.unwrap()["name"].clone()).collect::<Vec<_>>();
    click(cx, "ask-key-value");
    cx.simulate_input("private-fixture");
    card.update(cx, |card, cx| card.show(1, cx));
    cx.run_until_parked();
    tell_asks(&stand_in, &card, vec![kuvo::stand_in::vault_ask_to_save(true), second.clone()], cx);
    card.update(cx, |card, cx| card.show(0, cx));
    cx.run_until_parked();
    stand_in.vault_unsure();
    click(cx, "ask-key-save");
    let mut arrived = kuvo::stand_in::vault_ask_to_save(true);
    arrived["saveConflict"]["copy"] = json!("STAGING_API_KEY (3)");
    tell_asks(&stand_in, &card, vec![arrived, second], cx);
    stand_in.vault_refuses(None);
    click(cx, "ask-key-save");
    assert_eq!(names(), ["STAGING_API_KEY (2)", "STAGING_API_KEY (2)"]);
}

/// The same where another request was looked at before the answer came: it's said when they're back.
#[gpui::test]
fn vault_save_only_keeps_an_unsure_save_that_ended_out_of_sight(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut second = kuvo::stand_in::vault_ask_to_save(false);
    second["id"] = json!("q_second");
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::vault_ask_to_save(true), second]);
    stand_in.vault_unsure();
    let (workspace, cx) = open(cx, stand_in.clone());
    let (_, card) = open_asking(&workspace, "ses_limits", cx);
    let names = || stand_in.seen_at("POST", "kuvo/vault/items").into_iter().map(|r| r.body.unwrap()["name"].clone()).collect::<Vec<_>>();
    click(cx, "ask-key-value");
    cx.simulate_input("private-fixture");
    let at = bounds(cx, "ask-key-save").unwrap().center();
    cx.update(|window, cx| {
        use gpui::InputEvent;
        let button = gpui::MouseButton::Left;
        window.dispatch_event(gpui::MouseDownEvent { button, position: at, click_count: 1, ..Default::default() }.to_platform_input(), cx);
        window.dispatch_event(gpui::MouseUpEvent { button, position: at, click_count: 1, ..Default::default() }.to_platform_input(), cx);
        card.update(cx, |card, cx| card.show(1, cx));
    });
    cx.run_until_parked();
    assert_eq!(names(), ["STAGING_API_KEY (2)"]);
    card.update(cx, |card, cx| card.show(0, cx));
    cx.run_until_parked();
    assert!(card.read_with(cx, |card, _| card.failed().is_some()));
    stand_in.vault_refuses(None);
    click(cx, "ask-key-save");
    assert_eq!(names(), ["STAGING_API_KEY (2)", "STAGING_API_KEY (2)"]);
}

/// Saved, but the agent couldn't be told: said so, and it can't be saved a second time from here.
#[gpui::test]
fn vault_save_only_is_never_saved_twice_when_its_agent_is_not_told(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::vault_ask_to_save(false)]);
    stand_in.vault_untold();
    let (workspace, cx) = open(cx, stand_in.clone());
    let (_, card) = open_asking(&workspace, "ses_limits", cx);
    click(cx, "ask-key-value");
    cx.simulate_input("private-fixture");
    click(cx, "ask-key-save");
    // Also once its computer says again what waits: it can only be closed, and stays closed.
    let again = vec![kuvo::stand_in::vault_ask_to_save(false)];
    tell_asks(&stand_in, &card, again.clone(), cx);
    assert!(bounds(cx, "ask-key-save").is_none() && bounds(cx, "ask-choice-reject").is_none());
    click(cx, "ask-close");
    tell_asks(&stand_in, &card, again, cx);
    assert!(bounds(cx, "ask-card").is_none());
    assert_eq!(stand_in.seen_at("POST", "kuvo/vault/items").len(), 1);
    assert!(stand_in.seen_at("POST", "kuvo/vault/asks/q_openai").iter().all(|r| r.body.as_ref().unwrap()["answer"] != "releaseKey"), "the request opened again");
}

#[gpui::test]
fn vault_save_only_keeps_the_value_out_of_the_conversation(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    cx.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
    let stand_in = StandIn::at(Replies::Never, NOW);
    let asks = (0..4).map(|i| {
        let mut card = kuvo::stand_in::vault_ask_to_save(i != 0);
        card["id"] = json!(format!("q_save_{i}"));
        card
    }).collect();
    stand_in.set_asks("ses_limits", asks);
    let history = stand_in.messages_of("ses_limits");
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, _) = open_asking(&workspace, "ses_limits", cx);
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    let add = || stand_in.seen_at("POST", "kuvo/vault/items");
    for (i, name) in ["Staging", "STAGING_API_KEY (2)", "STAGING_API_KEY"].iter().enumerate() {
        if bounds(cx, "ask-stack").is_some() { click(cx, "ask-stack"); }
        quiet(cx);
        assert!(bounds(cx, "ask-saved").is_none());
        assert_eq!(bounds(cx, "ask-key-replace").is_some(), i != 0);
        click(cx, "ask-key-save");
        assert_eq!(add().len(), i);
        if i == 0 {
            click(cx, "ask-key-rename");
            cx.simulate_keystrokes("secondary-a backspace");
            cx.simulate_input(name);
            click(cx, "ask-key-done");
        }
        click(cx, "ask-key-value");
        cx.simulate_input("private-fixture");
        cx.run_until_parked();
        cx.update(|_, cx| kuvo::unsent::write_now(cx).unwrap());
        for file in std::fs::read_dir(folder.path()).unwrap() {
            assert!(!std::fs::read_to_string(file.unwrap().path()).unwrap().contains("private-fixture"));
        }
        click(cx, if i == 2 { "ask-key-replace" } else { "ask-key-save" });
        assert_eq!(add().len(), i + 1);
        let body = add()[i].body.clone().unwrap();
        assert!(body["name"] == *name && body["who"] == json!([]) && body["values"]["value"] == "private-fixture");
        assert_eq!(body["replaceSaved"].is_string(), i == 2);
        let replies = stand_in.seen_at("POST", &format!("kuvo/vault/asks/q_save_{i}"));
        assert_eq!(replies.len(), 2);
        assert!(replies[0].body.as_ref().unwrap()["answer"] == "reserveSave");
        assert!(replies[1].body.as_ref().unwrap()["answer"] == "saved");
    }
    if bounds(cx, "ask-stack").is_some() { click(cx, "ask-stack"); }
    quiet(cx);
    click(cx, "ask-choice-reject");
    assert_eq!(add().len(), 3);
    assert!(stand_in.seen().iter().all(|r| r.path == "kuvo/vault/items" || !format!("{:?}", r.body).contains("private-fixture")));
    assert!(stand_in.messages_of("ses_limits") == history);
    assert!(typed(&composer, cx).0.is_empty());
    assert!(bounds(cx, "ask-card").is_none());
}

#[gpui::test]
fn vault_entry_saves_each_kind_and_sends_only_the_new_receipt(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut asks = Vec::new();
    let cases = [
        ("sign-in", "login", "password"),
        ("ssh-key", "key", "private_key"),
        ("file", "file", "file"),
        ("note", "note", "text"),
        ("api-key", "key", "value"),
    ];
    for (kind, _, _) in cases {
        let mut ask = kuvo::stand_in::vault_ask_for_key(true);
        ask["id"] = json!(format!("q_{kind}"));
        let mut form = ask.as_object_mut().unwrap().remove("addApiKey").unwrap();
        form["name"] = json!("New");
        if kind == "api-key" {
            ask["addApiKey"] = form;
        } else {
            ask["addItem"] = json!({"kind":kind,"form":form});
            if kind == "sign-in" {
                ask["addItem"]["siteLabel"] = json!("Website");
                ask["addItem"]["usernameLabel"] = json!("Username");
            }
        }
        asks.push(ask);
    }
    stand_in.set_asks("ses_limits", asks);
    let (workspace, cx) = open(cx, stand_in.clone());
    open_asking(&workspace, "ses_limits", cx);
    for (at, (kind, stored, field)) in cases.into_iter().enumerate() {
        if bounds(cx, "ask-stack").is_some() { click(cx, "ask-stack"); }
        quiet(cx);
        if kind == "sign-in" {
            click(cx, "ask-item-site");
            cx.simulate_input("example.test");
        }
        click(cx, "ask-key-value");
        let multiline = matches!(kind, "ssh-key" | "file" | "note");
        let input = if multiline { "first\nsecond" } else { "fixture" };
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(input.into()));
        cx.simulate_keystrokes("secondary-v");
        cx.run_until_parked();
        click(cx, "ask-key-save");
        let adds = stand_in.seen_at("POST", "kuvo/vault/items");
        assert_eq!(adds.len(), at + 1);
        let body = adds[at].body.as_ref().unwrap();
        assert_eq!(body["kind"], stored);
        assert_eq!(body["who"], json!([]));
        assert!(body["values"][field].is_string());
        if kind == "sign-in" { assert_eq!(body["sites"], json!(["example.test"])); }
        if kind == "ssh-key" { assert!(body["values"][field] == input); }
        let replies = stand_in.seen_at("POST", &format!("kuvo/vault/asks/q_{kind}"));
        assert_eq!(replies.len(), 2);
        assert_eq!(replies[1].body.as_ref().unwrap()["item"], "v_new");
        assert!(replies.iter().all(|reply| !reply.body.as_ref().unwrap().to_string().contains(input)));
    }
}

#[gpui::test]
fn a_matching_vault_item_offers_consent_before_new_entry(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut ask = kuvo::stand_in::vault_ask_for_key(true);
    ask["suggestedItem"] = json!("itm_openai");
    ask["suggestedTitle"] = json!("Let Scout use OPENAI_API_KEY?");
    stand_in.set_asks("ses_limits", vec![ask]);
    let (workspace, cx) = open(cx, stand_in.clone());
    open_asking(&workspace, "ses_limits", cx);
    for id in ["ask-choice-once-itm_openai", "ask-choice-always-itm_openai", "ask-choice-reject"] {
        assert!(bounds(cx, id).is_some());
    }
    assert!(bounds(cx, "ask-key-value").is_none());
    click(cx, "ask-saved");
    assert!(bounds(cx, "ask-key-value").is_some());
    assert!(bounds(cx, "ask-choice-once-itm_openai").is_none());
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/q_openai").is_empty());
}

#[gpui::test]
fn vault_entry_can_be_left_unused_to_pick_an_existing_id(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::vault_ask_for_key(true)]);
    let (workspace, cx) = open(cx, stand_in.clone());
    open_asking(&workspace, "ses_limits", cx);
    quiet(cx);
    let replies = || stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/q_openai");
    cx.simulate_keystrokes("enter");
    assert!(replies().is_empty());
    assert!(bounds(cx, "ask-key-value").is_some());
    click(cx, "ask-saved");
    click(cx, "ask-item-itm_openai");
    click(cx, "ask-choice-once-itm_openai");
    assert_eq!(replies()[0].body, Some(json!({"answer":"once","item":"itm_openai"})));
    assert!(stand_in.seen_at("POST", "kuvo/vault/items").is_empty());
}

#[gpui::test]
fn vault_entry_beside_existing_choices_never_gives_the_first_item_on_decline(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut ask = kuvo::stand_in::vault_ask_for_key(true);
    ask["addApiKey"]["name"] = json!("SERVICE_KEY");
    stand_in.set_asks("ses_limits", vec![ask]);
    let (workspace, cx) = open(cx, stand_in.clone());
    open_asking(&workspace, "ses_limits", cx);
    quiet(cx);
    assert!(bounds(cx, "ask-saved").is_some());
    assert!(bounds(cx, "ask-key-value").is_some());
    click(cx, "ask-key-value");
    cx.simulate_input("1");
    cx.simulate_keystrokes("enter");
    let replies = || stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/q_openai");
    assert!(replies().is_empty());
    click(cx, "ask-choice-reject");
    assert_eq!(replies()[0].body, Some(json!({"answer":"reject"})));
    assert!(stand_in.seen_at("POST", "kuvo/vault/items").is_empty());
}

#[gpui::test]
fn missing_api_key_can_be_declined_after_pasting(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::vault_ask_for_key(false)]);
    let (workspace, cx) = open(cx, stand_in.clone());
    open_asking(&workspace, "ses_limits", cx);
    click(cx, "ask-key-value");
    cx.simulate_input("fixture-value");
    cx.simulate_keystrokes("secondary-a backspace secondary-z");
    cx.run_until_parked();
    click(cx, "ask-key-save");
    assert!(stand_in.seen_at("POST", "kuvo/vault/items").is_empty(), "no undo history");
    click(cx, "ask-key-value");
    cx.simulate_input("fixture-value");
    click(cx, "ask-choice-reject");
    assert!(stand_in.seen_at("POST", "kuvo/vault/items").is_empty());
    assert_eq!(stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/q_openai")[0].body, Some(json!({"answer":"reject"})));
    assert!(bounds(cx, "ask-card").is_none());
}

#[gpui::test]
fn missing_api_key_needs_a_current_offer_and_the_local_vault(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut old = kuvo::stand_in::vault_ask_for_key(false);
    old.as_object_mut().unwrap().remove("addApiKey");
    stand_in.set_asks("ses_limits", vec![old]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, _) = open_asking(&workspace, "ses_limits", cx);
    assert!(bounds(cx, "ask-note").is_some());
    assert!(bounds(cx, "ask-key-value").is_none(), "an old note alone is not an offer");
    let client = BoxClient::new(stand_in.clone());
    let refresh = |cx: &mut VisualTestContext| {
        let asks = client.asks("ses_limits").unwrap();
        view.update(cx, |view, cx| view.take_asks(asks, cx));
        cx.run_until_parked();
    };
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::vault_ask_for_key(false)]);
    refresh(cx);
    click(cx, "ask-key-value");
    cx.simulate_input("old-value");
    let mut withdrawn = kuvo::stand_in::vault_ask_for_key(true);
    withdrawn.as_object_mut().unwrap().remove("addApiKey");
    stand_in.set_asks("ses_limits", vec![withdrawn]);
    click(cx, "ask-key-save");
    assert!(stand_in.seen_at("POST", "kuvo/vault/items").is_empty());
    refresh(cx);
    assert!(bounds(cx, "ask-key-value").is_none());
    assert!(bounds(cx, "ask-saved").is_some());
    stand_in.set_elsewhere(true);
    stand_in.set_asks("ses_limits", vec![kuvo::stand_in::vault_ask_for_key(false)]);
    refresh(cx);
    assert!(bounds(cx, "ask-note").is_some());
    assert!(bounds(cx, "ask-key-value").is_none());
}

#[gpui::test]
fn integration_open_cannot_be_transferred_to_the_next_server(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let link = |id| json!({"session":"ses_limits","kind":"elicitation","mode":"url","id":id,
        "server":id,"message":"Sign in","title":id,"url":format!("https://{id}.example/login"),"dismiss":true});
    stand_in.set_asks("ses_limits", vec![link("a"),link("b")]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, _) = open_asking(&workspace, "ses_limits", cx);
    quiet(cx);
    let at = bounds(cx, "integration-open").unwrap().center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    stand_in.set_asks("ses_limits", vec![link("b")]);
    let asks = workspace.read_with(cx, |workspace, _| workspace.client().asks("ses_limits").unwrap());
    view.update(cx, |view, cx| view.take_asks(asks, cx));
    cx.run_until_parked();
    cx.simulate_mouse_up(at, gpui::MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert_ne!(cx.opened_url().as_deref(), Some("https://b.example/login"));
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/b").is_empty());
}

#[gpui::test]
fn integration_open_uses_the_validated_address_even_with_a_link_in_the_label(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let addresses = ["data:text/plain,bad","JaVaScRiPt:void(0)","һttps://example.test/","https://user:pass@example.test","hTtPs://а.example.test/login"];
    stand_in.set_asks("ses_limits", addresses.iter().enumerate().map(|(i,url)| json!({
        "session":"ses_limits","kind":"elicitation","mode":"url","id":format!("ask{i}"),
        "server":"a","message":"[Open](data:text/plain,bad)","title":"[Sign in](https://other.test)","url":url,"dismiss":true
    })).collect());
    let (workspace, cx) = open(cx, stand_in.clone());
    open_asking(&workspace, "ses_limits", cx);
    for _ in 0..4 {
        assert!(bounds(cx, "integration-open").is_none());
        click(cx, "ask-dismiss");
        settled(cx);
    }
    click(cx, "integration-open");
    assert_eq!(cx.opened_url().as_deref(), Some("https://xn--80a.example.test/login"));
}

#[gpui::test]
fn integration_form_buttons_never_answer_a_replacement_card(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let form = |id| json!({"session":"ses_limits","kind":"elicitation","mode":"form","id":id,
        "server":id,"message":id,"title":id,"fields":[],"dismiss":true});
    let mut forms = vec![form("a"), form("b"), form("c"), form("d")];
    stand_in.set_asks("ses_limits", forms.clone());
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, _) = open_asking(&workspace, "ses_limits", cx);
    for action in ["integration-send", "integration-decline"] {
        let at = bounds(cx, action).unwrap().center();
        cx.simulate_mouse_down(at, gpui::MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        forms.remove(0);
        stand_in.set_asks("ses_limits", forms.clone());
        let asks = workspace.read_with(cx, |workspace, _| workspace.client().asks("ses_limits").unwrap());
        view.update(cx, |view, cx| view.take_asks(asks, cx));
        cx.run_until_parked();
        cx.simulate_mouse_up(at, gpui::MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        // (The one under the pointer stayed; the next is behind its Close.)
        click(cx, "ask-close");
        let id = forms[0]["id"].as_str().unwrap();
        assert!(stand_in.seen_at("POST", &format!("kuvo/sessions/ses_limits/asks/{id}")).is_empty());
    }
}

#[gpui::test]
fn a_press_begun_on_one_vault_item_cannot_give_the_one_that_takes_its_place(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut ask = kuvo::stand_in::vault_ask();
    stand_in.set_asks("ses_limits", vec![ask.clone()]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, _) = open_asking(&workspace, "ses_limits", cx);
    let at = bounds(cx, "ask-choice-once-itm_redis").unwrap().center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    ask["suggestedItem"] = json!("itm_cloud");
    ask["suggestedTitle"] = json!("Let Scout use Redis Cloud?");
    ask["choices"].as_array_mut().unwrap().drain(..2);
    stand_in.set_asks("ses_limits", vec![ask]);
    let asks = workspace.read_with(cx, |workspace, _| workspace.client().asks("ses_limits").unwrap());
    view.update(cx, |view, cx| view.take_asks(asks, cx));
    cx.run_until_parked();
    cx.simulate_mouse_up(at, gpui::MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    let replies = || stand_in.seen_at("POST", "kuvo/sessions/ses_limits/asks/q_redis");
    assert!(replies().is_empty(), "a press meant for the previous item gave another one");
    click(cx, "ask-choice-once-itm_cloud");
    assert_eq!(replies()[0].body, Some(json!({"answer":"once","item":"itm_cloud"})));
}

#[gpui::test]
fn open_questions_leave_the_composer_ready_to_send(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (_, card) = open_asking(&workspace, "ses_cms", cx);
    assert!(bounds(cx, "composer-card").is_some());
    assert!(!card_has_keys(&card, cx));
    cx.simulate_input("continue");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(stand_in.seen_at("POST", "kuvo/sessions/ses_cms/send").len(), 1);
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_cms/asks/frm_cms").is_empty());
    assert!(bounds(cx, "ask-stack").is_some(), "still asked");
}

#[gpui::test]
fn open_questions_expand_and_page_without_losing_the_composer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut second = kuvo::stand_in::cms_question();
    second["id"] = json!("frm_next");
    stand_in.set_asks("ses_cms", vec![kuvo::stand_in::cms_question(), second]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (_, card) = open_asking(&workspace, "ses_cms", cx);
    assert!(bounds(cx, "composer-card").is_some());
    assert!(bounds(cx, "ask-option-0").is_some());
    assert!(bounds(cx, "ask-pager").is_some());
    click(cx, "ask-after");
    assert_eq!(card.read_with(cx, |card, _| card.place().shown().unwrap().to_owned()), "frm_next");
    click(cx, "ask-collapse");
    assert!(bounds(cx, "ask-option-0").is_none());
    click(cx, "ask-stack");
    click(cx, "ask-dismiss");
    assert_eq!(stand_in.seen_at("POST", "kuvo/sessions/ses_cms/asks/frm_next").len(), 1);
    assert!(bounds(cx, "ask-option-0").is_some());
    assert!(bounds(cx, "composer-card").is_some());
}

#[gpui::test]
fn one_question_can_fold_without_answering_and_reopen_for_number_keys(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    open_asking(&workspace, "ses_cms", cx);
    click(cx, "ask-collapse");
    assert!(bounds(cx, "ask-option-0").is_none());
    assert!(bounds(cx, "composer-card").is_some());
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_cms/asks/frm_cms").is_empty());
    click(cx, "ask-stack");
    quiet(cx);
    cx.simulate_keystrokes("2");
    cx.run_until_parked();
    let sent = stand_in.seen_at("POST", "kuvo/sessions/ses_cms/asks/frm_cms");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].body, Some(json!({"answers":{"q0":"keep"}})));
}

#[gpui::test]
fn a_long_card_scrolls_to_the_question_its_keys_come_to(cx: &mut TestAppContext) {
    let stand_in = three_questions();
    let (workspace, cx) = open(cx, stand_in);
    cx.simulate_resize(size(px(1200.), px(700.)));
    open_asking(&workspace, "ses_cms", cx);
    let shown = |cx: &mut VisualTestContext| {
        let (body, last) = (bounds(cx, "ask-body").unwrap(), bounds(cx, "ask-2-option-0").unwrap());
        last.top() >= body.top() && last.bottom() <= body.bottom()
    };
    assert!(!shown(cx));
    to_card(cx);
    // The first's 2, then the second's 1 and Return: the third.
    cx.simulate_keystrokes("2 1 enter");
    cx.run_until_parked();
    assert!(shown(cx));
}

#[gpui::test]
fn rows_stay_still_on_a_pick_and_answers_stay_when_folded(cx: &mut TestAppContext) {
    let stand_in = three_questions();
    let (workspace, cx) = open(cx, stand_in.clone());
    open_asking(&workspace, "ses_cms", cx);
    tall(cx);
    let positions = |cx: &mut VisualTestContext| {
        ["ask-option-0", "ask-option-0-key", "ask-option-0-text", "ask-option-1", "ask-option-1-key", "ask-option-1-text"]
            .map(|id| bounds(cx, id).unwrap_or_else(|| panic!("Missing {id}")))
    };
    let before = positions(cx);
    click(cx, "ask-option-1");
    click(cx, "ask-2-option-0");
    assert_eq!(positions(cx), before);
    click(cx, "ask-collapse");
    assert!(bounds(cx, "ask-answer").is_none());
    click(cx, "ask-stack");
    assert_eq!(positions(cx), before);
    click(cx, "ask-answer");
    let sent = stand_in.seen_at("POST", "kuvo/sessions/ses_cms/asks/frm_cms");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].body, Some(json!({"answers":{"q0":"keep","q2":"redirect"}})));
}

#[gpui::test]
fn a_posted_question_does_not_label_its_running_command_as_waiting(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_running("ses_signup", true);
    stand_in.add_message("ses_signup", json!({
        "type": "assistant", "id": "msg_build", "time": { "created": NOW }, "agent": "build",
        "content": [{ "type": "tool", "id": "prt_build", "name": "bash",
            "state": { "status": "running", "input": { "command": "make" } } }]
    }));
    let (workspace, cx) = open(cx, stand_in.clone());
    open_session(&workspace, "ses_signup", cx);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let show = |cx: &mut VisualTestContext, mut ask: serde_json::Value| {
        ask["session"] = json!("ses_signup");
        if ask["kind"] == "question" { ask["posted"] = json!(true); }
        stand_in.set_asks("ses_signup", vec![ask]);
        let asks = workspace.read_with(cx, |workspace, _| workspace.client().asks("ses_signup").unwrap());
        view.update(cx, |view, cx| view.take_asks(asks, cx));
        cx.run_until_parked();
    };
    show(cx, kuvo::stand_in::redis_permission());
    assert!(bounds(cx, "waits-for-you").is_some());
    show(cx, kuvo::stand_in::vault_ask());
    assert!(bounds(cx, "ask-card").is_some());
    assert!(bounds(cx, "waits-for-you").is_none());
    show(cx, kuvo::stand_in::cms_question());
    assert!(bounds(cx, "ask-option-0").is_some());
    assert!(bounds(cx, "waits-for-you").is_none());
    let mut form = kuvo::stand_in::cms_question();
    for key in ["q1", "q2"] {
        let mut next = form["questions"][0].clone();
        next["key"] = json!(key);
        form["questions"].as_array_mut().unwrap().push(next);
    }
    show(cx, form);
    assert!(bounds(cx, "ask-2-option-0").is_some());
    assert!(bounds(cx, "composer-card").is_some());
    assert!(bounds(cx, "waits-for-you").is_none());
}

#[gpui::test]
fn a_saved_conversation_offers_retry_until_the_latest_page_arrives(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let client = BoxClient::new(stand_in.clone());
    let (workspace, cx) = open(cx, stand_in);
    open_session(&workspace, "ses_signup", cx);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let fresh = read_now(&client, "ses_signup").unwrap();
    let mut saved = fresh.clone();
    saved.cached = true;
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(saved.clone()), cx));
    cx.run_until_parked();
    assert!(bounds(cx, "conversation-checking").is_some());
    assert!(!view.read_with(cx, |view, _| view.entries().is_empty()));

    saved.away = Some(serde_json::from_value(json!({"computer":{"id":"mini","name":"Mini"}})).unwrap());
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(saved), cx));
    cx.run_until_parked();
    assert!(bounds(cx, "conversation-retry").is_some());
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(fresh), cx));
    cx.run_until_parked();
    assert!(bounds(cx, "conversation-retry").is_none() && bounds(cx, "conversation-checking").is_none());

    view.update(cx, |view, cx| view.take(ConversationUpdate::Failed(kuvo_box::Error::Unreachable("Disconnected".into())), cx));
    cx.run_until_parked();
    let retry = bounds(cx, "conversation-retry").expect("a failed refresh offers Retry");
    cx.simulate_click(retry.center(), Modifiers::default());
    until(cx, &view, |cx| bounds(cx, "conversation-retry").is_none() && bounds(cx, "conversation-checking").is_none());
    assert!(!view.read_with(cx, |view, _| view.entries().is_empty()));
}
