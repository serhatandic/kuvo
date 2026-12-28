//! A message queued for after the run in a conversation on another of your computers (a bot there,
//! say), sent through this computer's box (`typed.delivery`), #5153: it waits in the queue over the
//! composer, not in the conversation as if sent, until the agent has it; one sent with Return after
//! it shows in the conversation at once; and the conversation has them in the order the agent got
//! them. The boxes are stand-ins (this computer's, and the other computer's that runs the
//! conversation); keys go through the window.

use gpui::{Entity, Focusable as _, TestAppContext, VisualTestContext, px, size};
use kuvo::composer::Composer;
use kuvo::conversation::{ConversationView, read_now};
use kuvo::entries::Entry;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::follow::ConversationUpdate;
use kuvo_box::messages::Message;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;
const SESSION: &str = "ses_releases";
const THERE: &str = "key_devbox";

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

/// The other computer's conversation open, its agent at work.
fn working_there(cx: &mut TestAppContext) -> (StandIn, StandIn, &mut VisualTestContext, Entity<ConversationView>, Entity<Composer>) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.share_setup_lists();
    let there = stand_in.peer_box(THERE).expect("the other computer");
    there.set_running(SESSION, true);
    let (workspace, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once(SESSION, window, cx));
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let composer = view.read_with(cx, |view, _| view.composer().clone());
    let field = composer.read_with(cx, |composer, _| composer.field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    follow(&stand_in, &there, &view, cx);
    assert!(composer.read_with(cx, |composer, _| composer.can_queue()), "its agent is at work: there's a run to queue after");
    (stand_in, there, cx, view, composer)
}

/// The conversation and its queue as their follows would hand them over now: the conversation as
/// the other computer has it, the queue as this computer's box lists what it holds for it.
fn follow(stand_in: &StandIn, there: &StandIn, view: &Entity<ConversationView>, cx: &mut VisualTestContext) {
    follow_running(stand_in, there, view, true, cx);
}

fn follow_running(stand_in: &StandIn, there: &StandIn, view: &Entity<ConversationView>, running: bool, cx: &mut VisualTestContext) {
    let mut conversation = read_now(&BoxClient::new(there.clone()), SESSION).expect("the conversation");
    conversation.running = running;
    let queue = BoxClient::new(stand_in.clone()).get(&format!("kuvo/sessions/{SESSION}/delivery?computer={THERE}")).expect("the queue");
    view.update(cx, |view, cx| {
        view.take(ConversationUpdate::Conversation(conversation), cx);
        view.take_queue(queue, cx);
    });
    cx.run_until_parked();
}

/// What the conversation draws of yours, in order: those it has, and those on their way.
fn yours(view: &Entity<ConversationView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, _| {
        view.entries().iter().filter_map(|entry| match entry {
            Entry::Outgoing { words, .. } => Some(words.clone()),
            Entry::Message(message) => match &**message {
                Message::User(user) => Some(user.text.clone()),
                _ => None,
            },
            _ => None,
        }).collect()
    })
}

/// What the queue over the composer draws, in order.
fn in_queue(view: &Entity<ConversationView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, cx| view.queue_shown(cx).into_iter().map(|item| item.words).collect())
}

#[gpui::test]
fn a_message_queued_for_a_conversation_on_another_computer_waits_in_the_queue_not_in_the_conversation(cx: &mut TestAppContext) {
    let (stand_in, there, cx, view, _) = working_there(cx);
    let before = yours(&view, cx);

    cx.simulate_input("Okay, it's not only that");
    cx.simulate_keystrokes("secondary-enter");
    cx.run_until_parked();
    assert_eq!(yours(&view, cx), before, "not drawn in the conversation as sent");
    assert_eq!(in_queue(&view, cx), vec!["Okay, it's not only that"], "in the queue over the composer");

    // Sent with Return after it: in the conversation at once; the queued one still waits.
    cx.simulate_input("Sub-items should be linked as sub-items");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let mut now = before.clone();
    now.push("Sub-items should be linked as sub-items".into());
    assert_eq!(yours(&view, cx), now, "the steered one shows at once");
    assert_eq!(in_queue(&view, cx), vec!["Okay, it's not only that"]);

    // Both reach the other computer: the steered one goes to the agent, the queued one waits there.
    stand_in.delivery_round();
    follow(&stand_in, &there, &view, cx);
    assert_eq!(yours(&view, cx), now, "the queued one still isn't drawn as sent");
    assert_eq!(in_queue(&view, cx), vec!["Okay, it's not only that"], "it waits in the queue, on the other computer now");

    // The run ends and the agent has it: in the conversation, after the one it got first.
    let steered = there.queue_of(SESSION).into_iter().find(|item| item["delivery"] == "steer").unwrap();
    there.deliver_waiting(SESSION, steered["id"].as_str().unwrap());
    let queued = there.queue_of(SESSION).first().and_then(|item| item["id"].as_str().map(str::to_owned)).expect("it waits there");
    there.set_running(SESSION, false);
    there.deliver_waiting(SESSION, &queued);
    follow_running(&stand_in, &there, &view, false, cx);
    now.push("Okay, it's not only that".into());
    assert_eq!(yours(&view, cx), now, "in the order the agent got them");
    assert!(in_queue(&view, cx).is_empty(), "the queue is empty");
}

/// Two messages wait in a queue that's held, the conversation at rest: a wake-up and another
/// agent's, neither yours nor marked held. Over the composer, with what holds them and Resume, on
/// this computer and on another one alike.
#[gpui::test]
fn a_held_queue_with_only_other_agents_messages_says_so_with_resume(cx: &mut TestAppContext) {
    let (stand_in, there, cx, view, _) = working_there(cx);
    let waits = |id: &str, words: &str, from: &str| json!({ "id": id, "words": words, "files": [], "from": from, "on": "box", "delivery": "queue", "held": false });
    there.set_queue(SESSION, vec![waits("msg_wake", "The build ended", "Wake-up"), waits("msg_letter", "Go on with the notes", "Foreman")]);
    there.pause_queue(SESSION, true);
    there.set_running(SESSION, false);
    follow_running(&stand_in, &there, &view, false, cx);
    assert_eq!(in_queue(&view, cx), ["The build ended", "Go on with the notes"]);
    assert!(cx.debug_bounds("queue").is_some() && cx.debug_bounds("queue-resume").is_some(), "held, with Resume");

    let local = BoxClient::new(there.clone()).queue(SESSION).expect("its own computer's queue");
    view.update(cx, |view, cx| view.take_queue(local, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("queue-resume").is_some(), "and on its own computer");

    let at = cx.debug_bounds("queue-resume").unwrap().center();
    cx.simulate_click(at, gpui::Modifiers::default());
    cx.run_until_parked();
    assert_eq!(there.seen_at("POST", &format!("kuvo/sessions/{SESSION}/queue/resume")).len(), 1);
}

/// The outbox (including a beta 105 empty first reading), owner's queue and newest
/// transcript can reach the window in different orders. Paint between every pair.
#[gpui::test]
fn a_waiting_message_never_looks_sent_between_readings(cx: &mut TestAppContext) {
    use kuvo_box::queue::Queue;
    let (here, there, cx, view, _) = working_there(cx);
    for order in [[0,1,2], [0,2,1], [1,0,2], [1,2,0], [2,0,1], [2,1,0]] {
        for words in ["alpha", "bravo", "charlie"] {
            cx.simulate_input(words);
            cx.simulate_keystrokes("secondary-enter");
            cx.run_until_parked();
        }
        here.delivery_round();
        follow(&here, &there, &view, cx);
        let ids: Vec<_> = view.read_with(cx, |v, cx| v.queue_shown(cx).into_iter().map(|i| i.id).collect());
        assert_eq!(ids.len(), 3);
        there.deliver_waiting(SESSION, &ids[0]);
        let queue: Queue = BoxClient::new(here.clone()).get(&format!("kuvo/sessions/{SESSION}/delivery?computer={THERE}")).unwrap();
        let chat = read_now(&BoxClient::new(there.clone()), SESSION).unwrap();
        let mut delivered = false;
        for event in order {
            delivered |= event == 2;
            view.update(cx, |v, cx| match event {
                0 => v.take_queue(Queue { items: Some(vec![]), ..Default::default() }, cx),
                1 => v.take_queue(queue.clone(), cx),
                _ => v.take(ConversationUpdate::Conversation(chat.clone()), cx),
            });
            cx.run_until_parked();
            view.read_with(cx, |v, cx| {
                let waiting = v.queue_shown(cx);
                for (index, id) in ids.iter().enumerate() {
                    let sent = v.entries().iter().filter(|e| e.key() == id).count();
                    let queued = waiting.iter().filter(|i| &i.id == id).count();
                    assert_eq!(sent + queued, 1, "{order:?} after {event}: {id}");
                    assert_eq!(sent, usize::from(delivered && index == 0), "{order:?} after {event}: {id}");
                }
            });
        }
        for id in &ids[1..] { there.deliver_waiting(SESSION, id); }
        follow(&here, &there, &view, cx);
    }
}
