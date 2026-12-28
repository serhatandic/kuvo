//! Sending while a conversation runs. The chosen send key steers, and the queue shortcut
//! waits for the run to end. Messages already waiting have their own actions. Keys and
//! clicks go through the window and delivery through the stand-in's routes.

use gpui::{Bounds, Entity, Focusable as _, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::composer::Composer;
use kuvo::conversation::ConversationView;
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
    cx.simulate_resize(size(px(1200.), px(800.)));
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

#[track_caller]
fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

/// Opens `session`, the keyboard in its composer.
fn open_session(workspace: &Entity<Workspace>, session: &str, cx: &mut VisualTestContext) -> (Entity<ConversationView>, Entity<Composer>) {
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once(session, window, cx));
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    (view, composer)
}

/// The queue as its follow would hand it over now.
fn follow_queue(view: &Entity<ConversationView>, workspace: &Entity<Workspace>, session: &str, cx: &mut VisualTestContext) {
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    let queue = client.queue(session).expect("the queue");
    view.update(cx, |view, cx| view.take_queue(queue, cx));
    cx.run_until_parked();
}

/// What was sent to the conversation, in order: each message's words and how it was to go.
fn sent(stand_in: &StandIn, session: &str) -> Vec<(String, String)> {
    stand_in
        .seen_at("POST", &format!("kuvo/sessions/{session}/send"))
        .into_iter()
        .filter_map(|seen| seen.body)
        .map(|body: Value| (body["words"].as_str().unwrap_or_default().to_owned(), body["delivery"].as_str().unwrap_or_default().to_owned()))
        .collect()
}

/// Send with ⌘Return (General, #5111): Return adds a line, ⌘Return sends as Return would; set
/// back, Return sends again. The composer open follows the change as it's made.
#[gpui::test]
fn with_send_with_cmd_return_return_adds_a_line_and_cmd_return_sends(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (_, composer) = open_session(&workspace, "ses_signup", cx);
    cx.update(|_, cx| kuvo::yours::change(kuvo::yours::Change::SendWith(kuvo::yours::SendWith::CommandReturn), cx));
    cx.run_until_parked();
    cx.simulate_input("First line");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("second line");
    cx.run_until_parked();
    assert!(sent(&stand_in, "ses_signup").is_empty(), "Return added a line");
    let written = composer.read_with(cx, |composer, cx| composer.field().read(cx).text().to_owned());
    assert_eq!(written, "First line\nsecond line");
    cx.simulate_keystrokes("secondary-enter");
    cx.run_until_parked();
    assert_eq!(sent(&stand_in, "ses_signup"), vec![("First line\nsecond line".into(), "steer".into())]);
    cx.simulate_input("After this run");
    cx.simulate_keystrokes("secondary-shift-enter");
    cx.run_until_parked();
    assert_eq!(sent(&stand_in, "ses_signup").last(), Some(&("After this run".into(), "queue".into())));
    // Back to Return.
    cx.update(|_, cx| kuvo::yours::change(kuvo::yours::Change::SendWith(kuvo::yours::SendWith::Return), cx));
    cx.run_until_parked();
    cx.simulate_input("Again");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(sent(&stand_in, "ses_signup").last(), Some(&("Again".into(), "steer".into())));
}

#[gpui::test]
fn while_it_works_return_steers_and_cmd_return_queues_for_after_the_run(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, _) = open_session(&workspace, "ses_signup", cx);
    // While it works, the field says what Send does: it reaches the agent at its next step.
    let placeholder = view.read_with(cx, |view, cx| view.composer().read(cx).field().read(cx).placeholder_text().to_owned());
    assert_eq!(placeholder, "Sent to the agent at its next step…");

    // Return: into the run under way, at the agent's next step.
    cx.simulate_input("Also keep the email field's focus");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    // ⌘Return: for after this run, in the queue over the composer, at once (#809).
    cx.simulate_input("Then write the changelog line");
    cx.simulate_keystrokes("secondary-enter");
    cx.run_until_parked();
    assert_eq!(sent(&stand_in, "ses_signup"), vec![("Also keep the email field's focus".into(), "steer".into()), ("Then write the changelog line".into(), "queue".into())]);
    let queued = stand_in.queue_of("ses_signup").last().cloned().expect("queued");
    assert_eq!(queued["words"], "Then write the changelog line");
    let row = format!("queued-{}", queued["id"].as_str().unwrap());
    // Before the box's queue has said so: drawn where it goes, and nowhere else.
    let pending = bounds(cx, &row).expect("in the queue at once");
    let drawn_in_conversation = view.read_with(cx, |view, _| view.entries().iter().any(|entry| entry.key() == queued["id"].as_str().unwrap()));
    assert!(!drawn_in_conversation, "not in the conversation too");
    // The box's row takes its place, where it was.
    follow_queue(&view, &workspace, "ses_signup", cx);
    assert_eq!(bounds(cx, &row).map(|row| row.origin.y), Some(pending.origin.y), "shown in the queue, last, where it was");
}

// Where the agent takes nothing partway through its turn, whatever's sent meanwhile is queued, in
// the order written, by Return as by ⌘Return, and nothing promises its next step.
#[gpui::test]
fn an_agent_that_takes_nothing_while_it_works_is_queued_for(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.takes_nothing_mid_turn("ses_signup");
    stand_in.set_queue("ses_signup", vec![]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, composer) = open_session(&workspace, "ses_signup", cx);
    follow_queue(&view, &workspace, "ses_signup", cx);
    let placeholder = |cx: &mut VisualTestContext| composer.read_with(cx, |composer, cx| composer.field().read(cx).placeholder_text().to_owned());
    assert_eq!(placeholder(cx), "Sent to the agent when it finishes…");
    // One waiting offers Send Now, not Steer, on its way as once it's listed.
    let offered = |cx: &mut VisualTestContext| view.read_with(cx, |view, cx| view.queued().iter().cloned().chain(view.pending_queued(cx)).map(|item| {
        let running = &item.actions.as_ref().expect("what's offered on it").running;
        (running.go.as_ref().map(|go| go.id.clone()), running.menu.iter().any(|action| action.id == "steer"))
    }).collect::<Vec<_>>());
    for (words, keys) in [("Run the tests", "enter"), ("Then commit", "secondary-enter"), ("And push", "enter")] {
        cx.simulate_input(words);
        cx.run_until_parked();
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
        assert_eq!(offered(cx).last(), Some(&(Some("now".into()), false)), "{words}, on its way");
        follow_queue(&view, &workspace, "ses_signup", cx);
        assert_eq!(offered(cx).last(), Some(&(Some("now".into()), false)), "{words}, listed");
    }
    assert_eq!(sent(&stand_in, "ses_signup"), ["Run the tests", "Then commit", "And push"].map(|words| (words.to_owned(), "queue".to_owned())));
    // The one an older app or another agent steers waits in the conversation, and says when it's read.
    stand_in.set_queue("ses_signup", vec![json!({ "id": "msg_w0", "words": "From an older app", "files": [], "from": null, "on": "engine", "delivery": "steer", "held": false })]);
    follow_queue(&view, &workspace, "ses_signup", cx);
    let at_end = view.read_with(cx, |view, _| view.entries().iter().find_map(|entry| match entry {
        kuvo::entries::Entry::Outgoing { waits: true, at_end, .. } => Some(*at_end),
        _ => None,
    }));
    assert_eq!(at_end, Some(true));
    // (Said still while its box can't read what waits.)
    let unread = serde_json::from_value(json!({ "paused": false, "bar": { "running": {}, "idle": {} }, "items": null })).unwrap();
    view.update(cx, |view, cx| view.take_queue(unread, cx));
    cx.run_until_parked();
    assert_eq!(placeholder(cx), "Sent to the agent when it finishes…");
}

#[gpui::test]
fn with_nothing_running_or_waiting_cmd_return_goes_at_once(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    open_session(&workspace, "ses_recipes", cx);
    cx.simulate_input("Something with lentils?");
    cx.simulate_keystrokes("secondary-enter");
    cx.run_until_parked();
    // Asked for after the run; its box, with nothing to wait for, sends it at once.
    assert_eq!(sent(&stand_in, "ses_recipes"), vec![("Something with lentils?".into(), "queue".into())]);
    assert!(stand_in.queue_of("ses_recipes").is_empty(), "nothing to wait for: it didn't");
}

#[gpui::test]
fn send_takes_stops_place_and_the_field_reaches_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    open_session(&workspace, "ses_signup", cx);
    let stop = bounds(cx, "stop").unwrap();
    cx.simulate_input("Check the login");
    cx.run_until_parked();
    let send = bounds(cx, "send").unwrap();
    assert_eq!(send, stop);
    assert_eq!(send.left() - bounds(cx, "composer-field").unwrap().right(), kuvo_ui::theme::space::S1);
    let (plain, command, shifted) = if cfg!(target_os = "macos") {
        ("Return", "⌘Return", "⇧⌘Return")
    } else {
        ("Enter", "Ctrl+Enter", "Ctrl+Shift+Enter")
    };
    for (setting, key, queue) in [(kuvo::yours::SendWith::Return, plain, command), (kuvo::yours::SendWith::CommandReturn, command, shifted)] {
        cx.update(|_, cx| kuvo::yours::change(kuvo::yours::Change::SendWith(setting), cx));
        cx.run_until_parked();
        cx.simulate_mouse_move(send.center(), None, Modifiers::default());
        cx.run_until_parked();
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        let tip = format!("tooltip-Send at the agent’s next step ({key}). Queue for after this run ({queue}).");
        assert!(bounds(cx, &tip).is_some(), "{tip}");
        cx.simulate_mouse_move(gpui::point(px(1.), px(1.)), None, Modifiers::default());
        cx.run_until_parked();
    }
    click(cx, "send");
    assert_eq!(sent(&stand_in, "ses_signup"), vec![("Check the login".into(), "steer".into())]);
}

#[gpui::test]
fn a_queued_message_is_steered_in_or_sent_now_through_the_box(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, _) = open_session(&workspace, "ses_signup", cx);
    // Yours, queued in the engine: Steer, while the run goes on.
    assert!(bounds(cx, "go-msg_q1").is_some());
    click(cx, "go-msg_q1");
    assert_eq!(stand_in.queue_asked(), vec!["steer msg_q1"]);
    // Handed to the agent for its next step: it leaves the queue for the conversation at once,
    // saying so, with Send Now (#809).
    assert!(bounds(cx, "queued-msg_q1").is_none(), "out of the queue");
    assert!(bounds(cx, "at-next-step").is_some());
    click(cx, "now-waiting-msg_q1");
    assert_eq!(stand_in.queue_asked(), vec!["steer msg_q1", "now msg_q1"]);
    assert!(bounds(cx, "queued-msg_q1").is_none(), "gone to the agent");
    // Another agent's letter, held on the box: Send Now.
    click(cx, "go-msg_q2");
    assert_eq!(stand_in.queue_asked().last().map(String::as_str), Some("now msg_q2"));
    // Send Now can be accepted before the transcript arrives.
    assert!(bounds(cx, "queued-msg_q2").is_some());
    view.update(cx, |view, cx| view.read_again_now(&BoxClient::new(stand_in.clone()), cx));
    cx.run_until_parked();
    assert!(bounds(cx, "queue").is_none(), "nothing left waiting");
    assert!(bounds(cx, "at-next-step").is_none());
}

#[gpui::test]
fn a_queue_a_stop_holds_says_so_and_resumes(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_running("ses_signup", false);
    stand_in.pause_queue("ses_signup", true);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, composer) = open_session(&workspace, "ses_signup", cx);
    follow_queue(&view, &workspace, "ses_signup", cx);
    assert!(bounds(cx, "queue-resume").is_some());
    // Nothing running: each goes with Send, not Steer.
    assert!(bounds(cx, "next-step-msg_q1").is_none());
    click(cx, "queue-resume");
    assert_eq!(stand_in.seen_at("POST", "kuvo/sessions/ses_signup/queue/resume").len(), 1);
    assert!(bounds(cx, "queue-resume").is_none(), "going on");
    // With nothing running and messages still waiting, ⌘Return queues it after them.
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_input("And the docs");
    cx.simulate_keystrokes("secondary-enter");
    cx.run_until_parked();
    assert_eq!(sent(&stand_in, "ses_signup"), vec![("And the docs".into(), "queue".into())]);
}

/// Each waiting message offers what its box says for whether the conversation runs, in its words,
/// and a paused queue says what its box says (#5616): the app picks nothing itself.
#[gpui::test]
fn a_queued_message_offers_what_its_box_says(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_running("ses_signup", false);
    let action = |id: &str, title: &str| json!({ "id": id, "title": title });
    // (Words of its own and a menu without Edit, where the app's own choice would differ.)
    let offered = |id: &str| json!({ "id": id, "words": "Then the docs", "files": [], "from": null, "on": "engine", "delivery": "queue", "held": false,
        "actions": {
            "running": { "go": action("steer", "Steer in"), "menu": [action("steer", "Steer in")] },
            "idle": { "go": action("steer", "Nudge"), "line": "Waits for you", "menu": [action("now", "Go Now"), action("remove", "Drop")] },
        }, "shownIn": "composer" });
    stand_in.set_queue("ses_signup", vec![offered("msg_q1"), offered("msg_q2")]);
    stand_in.queue_bar("ses_signup", json!({ "running": {}, "idle": { "line": "Held by the box", "go": action("resume", "Carry On") } }));
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, _) = open_session(&workspace, "ses_signup", cx);
    follow_queue(&view, &workspace, "ses_signup", cx);
    // Nothing runs: its idle offer, its line, and the queue's bar in the box's words.
    assert!(bounds(cx, "next-step-msg_q1").is_some(), "the box's line");
    assert!(bounds(cx, "queue-resume").is_some(), "the box's Resume, though nothing is paused");
    click(cx, "queue-resume");
    assert_eq!(stand_in.seen_at("POST", "kuvo/sessions/ses_signup/queue/resume").len(), 1);
    let at = bounds(cx, "queued-msg_q1").expect("the row").center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    for (item, shown) in [("Go Now", true), ("Drop", true), ("Edit", false), ("Send Now", false)] {
        assert_eq!(bounds(cx, &format!("menu-item-{item}")).is_some(), shown, "{item}");
    }
    click(cx, "menu-item-Go Now");
    assert_eq!(stand_in.queue_asked(), vec!["now msg_q1"]);
    // Its main action is the box's: it steers, though nothing runs.
    click(cx, "go-msg_q2");
    assert_eq!(stand_in.queue_asked().last().map(String::as_str), Some("steer msg_q2"), "the box's go steers");
}

#[gpui::test]
fn a_right_click_on_a_queued_message_offers_what_can_be_done_with_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    open_session(&workspace, "ses_signup", cx);
    let at = bounds(cx, "queued-msg_q1").expect("the row").center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    for item in ["Steer", "Send Now", "Edit", "Remove"] {
        assert!(bounds(cx, &format!("menu-item-{item}")).is_some(), "{item}");
    }
    click(cx, "menu-item-Send Now");
    assert_eq!(stand_in.queue_asked(), vec!["now msg_q1"]);
}

#[gpui::test]
fn a_queue_held_for_an_engine_update_says_why_in_the_boxs_words(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_running("ses_signup", false);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, _composer) = open_session(&workspace, "ses_signup", cx);
    follow_queue(&view, &workspace, "ses_signup", cx);
    assert!(bounds(cx, "queue").is_some());
    assert!(bounds(cx, "queue-line").is_none(), "nothing said while nothing holds it");
    let line = "Kuvo’s engine is updating. New messages wait and go once it’s back.";
    stand_in.queue_line("ses_signup", Some(line));
    follow_queue(&view, &workspace, "ses_signup", cx);
    assert!(bounds(cx, "queue-line").is_some(), "the box's line, under the count");
    assert_eq!(view.read_with(cx, |view, _| view.queue_line()), Some(line.to_owned()));
    assert!(bounds(cx, "queue-resume").is_none(), "not paused: nothing to resume");
    stand_in.queue_line("ses_signup", None);
    follow_queue(&view, &workspace, "ses_signup", cx);
    assert!(bounds(cx, "queue-line").is_none(), "gone once the engine is back");
}

#[gpui::test]
fn a_usage_limit_is_visible_before_any_message_is_queued(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_running("ses_signup", false);
    stand_in.set_queue("ses_signup", vec![]);
    let line = "Gemini 5-hour usage limit reached. It resets at 17:00.";
    stand_in.queue_line("ses_signup", Some(line));
    let (workspace, cx) = open(cx, stand_in);
    let (view, _) = open_session(&workspace, "ses_signup", cx);
    follow_queue(&view, &workspace, "ses_signup", cx);
    assert!(bounds(cx, "queue-line").is_some());
    assert_eq!(view.read_with(cx, |view, _| view.queue_line()).as_deref(), Some(line));
}

#[gpui::test]
fn the_queue_has_visible_remove_and_more_actions(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (_, composer) = open_session(&workspace, "ses_signup", cx);
    click(cx, "queue-more-msg_q1");
    assert!(bounds(cx, "menu-item-Edit").is_some());
    click(cx, "menu-item-Edit");
    assert!(bounds(cx, "editing-msg_q1").is_some());
    assert!(!composer.read_with(cx, |composer, cx| composer.field().read(cx).text().to_string()).is_empty());
    click(cx, "editing-cancel");
    click(cx, "remove-msg_q1");
    click(cx, "remove-msg_q2");
    assert!(stand_in.queue_of("ses_signup").is_empty());
    assert!(bounds(cx, "queue").is_none());
}

#[gpui::test]
fn a_send_for_after_the_run_does_not_appear_in_the_transcript_while_waiting(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, composer) = open_session(&workspace, "ses_signup", cx);
    let words = "After this run, check the links";
    cx.simulate_input(words);
    composer.update(cx, |composer, cx| composer.send_as(kuvo::composer::SendAs::Queue, cx));
    cx.run_until_parked();
    // Deliberately don't hand the queue update to the view yet.
    assert!(!view.read_with(cx, |view, _| view.entries().iter().any(|entry|
        matches!(entry, kuvo::entries::Entry::Outgoing { words: sent, .. } if sent == words))));
    follow_queue(&view, &workspace, "ses_signup", cx);
    let row = stand_in.queue_of("ses_signup").into_iter().find(|item| item["words"] == words).unwrap();
    assert!(bounds(cx, &format!("queued-{}", row["id"].as_str().unwrap())).is_some());
}

#[gpui::test]
fn the_boxs_queue_stays_visible_when_its_inbox_cannot_be_read(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, _) = open_session(&workspace, "ses_signup", cx);
    let words = "Please read this at the next step";
    cx.simulate_input(words);
    cx.simulate_keystrokes("secondary-enter");
    cx.run_until_parked();
    let sent = stand_in.queue_of("ses_signup").into_iter().find(|item| item["words"] == words).unwrap();
    let id = sent["id"].as_str().unwrap();
    let selector = format!("queued-{id}");
    // Another client steers it before this client gets its first snapshot after the send.
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    client.steer_queued("ses_signup", id).unwrap();
    follow_queue(&view, &workspace, "ses_signup", cx);
    // For the agent's next step: in the conversation, once, not in the queue (#809).
    let in_conversation = |view: &Entity<ConversationView>, cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.entries().iter().filter(|entry|
        matches!(entry, kuvo::entries::Entry::Outgoing { words: sent, .. } if sent == words)).count());
    assert_eq!(in_conversation(&view, cx), 1, "the box still has the steered message waiting");
    assert!(bounds(cx, &selector).is_none());

    // Its inbox unreadable: everything stays where it was.
    let mut queue = client.queue("ses_signup").unwrap();
    let items = queue.items.take().unwrap();
    view.update(cx, |view, cx| view.take_queue(queue.clone(), cx));
    cx.run_until_parked();
    for item in items.iter().filter(|item| item.shown_in.as_deref() == Some("composer")) {
        assert!(bounds(cx, &format!("queued-{}", item.id)).is_some(), "{} stayed visible", item.id);
    }
    assert_eq!(in_conversation(&view, cx), 1, "stayed visible");
    follow_queue(&view, &workspace, "ses_signup", cx);
    assert_eq!(in_conversation(&view, cx), 1);

    queue.items = Some(Vec::new());
    view.update(cx, |view, cx| view.take_queue(queue, cx));
    cx.run_until_parked();
    assert_eq!(in_conversation(&view, cx), 1, "the empty queue alone can't confirm a removal");
    assert!(bounds(cx, "queue").is_some());
    view.update(cx, |view, cx| view.read_again_now(&client, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "queue").is_none(), "the later page confirms the removal");
    assert_eq!(in_conversation(&view, cx), 0);
}

#[gpui::test]
fn a_queue_drag_persists_across_reopening_and_keyboard_moves_it_back(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    open_session(&workspace, "ses_signup", cx);
    let button = gpui::MouseButton::Left;
    let drag = |cx: &mut VisualTestContext, first: &str, second: &str, moves: usize| {
        let row = bounds(cx, first).unwrap();
        let from = row.center();
        let to = bounds(cx, second).unwrap().center() + gpui::point(px(35.), px(0.));
        cx.simulate_mouse_down(from, button, Modifiers::default());
        if moves > 1 {
            cx.simulate_mouse_move(from + gpui::point(px(0.), px(8.)), Some(button), Modifiers::default());
        }
        for _ in 0..moves {
            cx.simulate_mouse_move(to, Some(button), Modifiers::default());
        }
        cx.run_until_parked();
        let preview = bounds(cx, "queue-drag-preview").unwrap();
        assert_eq!(preview.left(), row.left());
        assert_eq!(preview.size.width, row.size.width);
        for selector in ["drag-queue-action", "drag-queue-remove", "drag-queue-more"] {
            let action = bounds(cx, selector).unwrap();
            assert!(action.left() >= preview.left() && action.right() <= preview.right());
        }
        to
    };
    let to = drag(cx, "queued-msg_q1", "queued-msg_q2", 2);
    cx.simulate_keystrokes("escape");
    cx.simulate_mouse_up(to, button, Modifiers::default());
    cx.run_until_parked();
    assert!(bounds(cx, "queue-drag-preview").is_none());
    let route = "kuvo/sessions/ses_signup/queue/reorder";
    assert!(stand_in.seen_at("POST", route).is_empty());

    // A quick release at the destination still commits even before a second drag-move event.
    let to = drag(cx, "queued-msg_q1", "queued-msg_q2", 1);
    cx.simulate_mouse_up(to, button, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(stand_in.queue_of("ses_signup")[0]["id"], "msg_q2");
    assert_eq!(stand_in.seen_at("POST", route).len(), 1);
    open_session(&workspace, "ses_recipes", cx);
    open_session(&workspace, "ses_signup", cx);
    let first = bounds(cx, "queued-msg_q2").unwrap();
    let second = bounds(cx, "queued-msg_q1").unwrap();
    assert!(first.top() < second.top());
    cx.simulate_click(first.center(), Modifiers::default());
    cx.simulate_keystrokes("alt-down");
    cx.run_until_parked();
    assert_eq!(stand_in.queue_of("ses_signup")[0]["id"], "msg_q1");
}

/// A message on its way to the queue (sent, not listed by its box yet) is never a row you can't
/// act on: its actions are there at once, and Remove takes it out by its id, the box settling it.
#[gpui::test]
fn a_queued_message_still_on_its_way_keeps_its_actions(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (_view, _) = open_session(&workspace, "ses_signup", cx);
    cx.simulate_input("Then write the changelog line");
    cx.simulate_keystrokes("secondary-enter");
    cx.run_until_parked();
    let queued = stand_in.queue_of("ses_signup").last().cloned().expect("queued");
    let id = queued["id"].as_str().unwrap().to_owned();
    // Not handed to the view by its box's queue yet: drawn, with what's done with it.
    assert!(bounds(cx, &format!("queued-{id}")).is_some(), "in the queue at once");
    for action in [format!("go-{id}"), format!("remove-{id}"), format!("queue-more-{id}")] {
        assert!(bounds(cx, &action).is_some(), "{action} is there while it's on its way");
    }
    // Removed by its id: its box takes it out, and it's gone from the queue.
    click(cx, &format!("remove-{id}"));
    assert!(!stand_in.queue_of("ses_signup").iter().any(|item| item["id"] == id.as_str()), "taken out on the box");
    let asked = stand_in.seen().into_iter().any(|seen| seen.method == "DELETE" && seen.path.contains(&id) && seen.path.contains("arriving=1"));
    assert!(asked, "asked as one still on its way");
}

#[gpui::test]
fn editing_a_queued_message_brings_back_its_picture_and_files_to_keep_remove_or_add_to(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let pasted = tempfile::tempdir().unwrap();
    cx.update(|_, cx| cx.set_global(kuvo::pasted::PastedFolder(pasted.path().to_path_buf())));
    let (view, composer) = open_session(&workspace, "ses_signup", cx);
    // A pasted picture (it goes with its bytes) and a file of this Mac's, queued for after the run.
    let folder = tempfile::tempdir().unwrap();
    let picture = pasted.path().join("Pasted Image 2026-11-23 at 10.00.00.png");
    let (notes, more) = (folder.path().join("notes.md"), folder.path().join("more.txt"));
    std::fs::write(&picture, b"a picture").unwrap();
    std::fs::write(&notes, "the notes").unwrap();
    std::fs::write(&more, "more").unwrap();
    composer.update(cx, |composer, cx| composer.attach([picture.clone(), notes.clone()], cx));
    cx.simulate_input("[Image 1] What's wrong here?");
    cx.simulate_keystrokes("secondary-enter");
    cx.run_until_parked();
    let queued = stand_in.queue_of("ses_signup").last().cloned().expect("queued");
    let id = queued["id"].as_str().unwrap().to_owned();
    follow_queue(&view, &workspace, "ses_signup", cx);

    // Edit: its words and both its files back in the composer, as they were.
    click(cx, &format!("queue-more-{id}"));
    click(cx, "menu-item-Edit");
    let back = composer.read_with(cx, |composer, _| composer.attached().to_vec());
    let names: Vec<String> = back.iter().map(|path| path.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(names, vec!["Pasted Image 2026-11-23 at 10.00.00.png".to_owned(), "notes.md".to_owned()]);
    assert_eq!(std::fs::read(&back[0]).unwrap(), b"a picture");
    assert!(bounds(cx, "attached-0").is_some(), "the picture drawn in the strip");

    // One taken off, another added: the edited send carries the one kept and the new one.
    composer.update(cx, |composer, cx| {
        composer.detach(1, cx);
        composer.attach([more.clone()], cx);
    });
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_keystrokes("secondary-enter");
    cx.run_until_parked();
    let sends = stand_in.seen_at("POST", "kuvo/sessions/ses_signup/send");
    assert_eq!(sends.len(), 1, "edited in place");
    let edits = stand_in.seen_at("POST", &format!("kuvo/sessions/ses_signup/queue/{id}/edit"));
    let body = edits.last().and_then(|seen| seen.body.clone()).expect("its body");
    // (A message from before named its picture "[Image 1]": back to edit, it's named by its file.)
    assert_eq!(body["words"], "[Pasted Image 2026-11-23 at 10.00.00.png] What's wrong here?");
    let files = body["files"].as_array().expect("its files");
    let names: Vec<&str> = files.iter().map(|file| file["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["Pasted Image 2026-11-23 at 10.00.00.png", "more.txt"]);
    use base64::Engine as _;
    assert_eq!(files[0]["uri"], format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(b"a picture")));
}

/// #5475: a press on a sheet's dimmed backdrop runs the sheet's own close, wherever the keyboard
/// is: with it in the composer of a working session, the sheet goes, no key reaches the composer
/// (so nothing there, such as Stop, is pressed), and what's written in it stays.
#[gpui::test]
fn a_press_on_the_backdrop_closes_the_sheet_without_a_key_reaching_the_composer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let (_, composer) = open_session(&workspace, "ses_signup", cx);
    cx.simulate_input("A draft");
    workspace.update_in(cx, |workspace, window, cx| workspace.show_feedback(window, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "feedback-scrim").is_some(), "Send Feedback is open");
    // The keyboard stays in the composer, outside the sheet.
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    let keys = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = keys.clone();
    cx.update(|_, cx| cx.observe_keystrokes(move |_, _, _| seen.set(seen.get() + 1)).detach());

    // On the dimmed part, clear of the card and the title bar.
    let window = bounds(cx, "feedback-scrim").expect("its backdrop");
    cx.simulate_click(gpui::point(window.left() + px(6.), window.bottom() - px(6.)), Modifiers::default());
    cx.run_until_parked();

    assert!(bounds(cx, "feedback-scrim").is_none(), "the press closed it");
    assert_eq!(keys.get(), 0, "no key was sent to what had the keyboard");
    assert!(stand_in.seen_at("POST", "kuvo/sessions/ses_signup/stop").is_empty(), "nothing in the composer was pressed");
    assert_eq!(composer.read_with(cx, |composer, cx| composer.field().read(cx).text().to_owned()), "A draft");
}

/// Stop names the turn on screen as it was pressed, so one its box gets after the next has begun
/// doesn't stop that one; and the next, once it's on screen.
#[gpui::test]
fn stop_names_the_turn_on_screen(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.begin_turn("ses_signup", "msg_first");
    let (workspace, cx) = open(cx, stand_in.clone());
    let (view, _) = open_session(&workspace, "ses_signup", cx);
    // (The next begins on its box; the view hasn't heard yet.)
    stand_in.begin_turn("ses_signup", "msg_second");
    click(cx, "stop");
    let stops = |stand_in: &StandIn| stand_in.seen_at("POST", "kuvo/sessions/ses_signup/stop").into_iter().filter_map(|seen| seen.body).collect::<Vec<Value>>();
    assert_eq!(stops(&stand_in), [json!({ "items": [], "turn": "msg_first" })]);

    stand_in.begin_turn("ses_signup", "msg_second");
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    let now = kuvo_box::follow::read_at_once(&client, "ses_signup").expect("the conversation");
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(now), cx));
    cx.run_until_parked();
    click(cx, "stop");
    assert_eq!(stops(&stand_in)[1], json!({ "items": [], "turn": "msg_second" }));
}
