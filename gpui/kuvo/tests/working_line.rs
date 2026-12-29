//! A turn's one live line and what's around it, as someone watches an agent work: commands come and
//! go without moving a thing, the line says what the turn is doing in words, what ended the turn or
//! waits on the person shows, and a box from before the line still says that it works. Through the
//! real window, against the stand-in box.

use std::time::Duration;

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::conversation::ConversationView;
use kuvo::entries::Entry;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::follow::ConversationUpdate;
use kuvo_box::messages::{Message, Run};
use kuvo_box::{BoxClient, Conversation, Where};
use kuvo_ui::bot::{Attention, Look, Moment};
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const BOT: &str = "ses_mira";
const SESSION: &str = "ses_dark";

struct Chat {
    conversation: Conversation,
    view: Entity<ConversationView>,
    order: u64,
}

/// A conversation whose turn has just begun: your message, and the agent's first words.
fn open(cx: &mut TestAppContext) -> (Chat, &mut VisualTestContext) {
    open_in(SESSION, cx)
}

fn open_in<'a>(session: &str, cx: &'a mut TestAppContext) -> (Chat, &'a mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(StandIn::at(Replies::Never, NOW));
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1080.), px(900.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        if session == BOT {
            workspace.show_area(kuvo::area::Area::Bots, window, cx);
            workspace.open_bot_chat("bot_mira", session, None, window, cx);
        } else {
            workspace.open_read_at_once(session, window, cx);
        }
        // (The conversation alone: the faces in the column move by themselves.)
        workspace.toggle_sidebar(window, cx);
    });
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| {
        if session == BOT { workspace.bot_chat().unwrap().1.clone() } else { workspace.conversation().unwrap().clone() }
    });
    let mut conversation = Conversation::new(session, Where::Engine);
    conversation.working_title = Some("Working…".into());
    let newest_first: Vec<Message> = serde_json::from_value(json!([
        { "type": "assistant", "id": "a", "time": { "created": NOW - 1_000.0 }, "content": [{ "type": "text", "text": "I'll look at the settings first." }] },
        { "type": "user", "id": "u", "time": { "created": NOW - 2_000.0 }, "text": "Tidy the settings page." },
    ])).unwrap();
    let run: Run = serde_json::from_value(json!({ "running": true, "turn": "t1" })).unwrap();
    conversation.catch_up(newest_first, None, &[], Some(run));
    let mut chat = Chat { conversation, view, order: 0 };
    chat.show(cx);
    (chat, cx)
}

impl Chat {
    fn show(&mut self, cx: &mut VisualTestContext) {
        let conversation = self.conversation.clone();
        self.view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation), cx));
        cx.run_until_parked();
    }

    fn hear(&mut self, kind: &str, data: Value, cx: &mut VisualTestContext) {
        let mut all = json!({ "sessionID": self.conversation.session, "assistantMessageID": "a" });
        all.as_object_mut().unwrap().extend(data.as_object().unwrap().clone());
        self.conversation.apply(&json!({ "type": kind, "data": all }));
        self.show(cx);
    }

    /// Its box, one from before the line's parts, says what the turn is doing.
    fn doing(&mut self, title: &str, mark: &str, cx: &mut VisualTestContext) {
        self.order += 1;
        let activity = json!({ "phase": title, "mark": mark, "title": title, "elapsed": 0, "steps": 0, "order": self.order });
        self.hear("session.activity.updated", json!({ "activity": activity }), cx);
    }

    /// Its box says the line: a step's words and how many are done. One not `running` is from a box
    /// before the kinds of work, which also says what a step did.
    fn line(&mut self, step: &str, verb: &str, object: &str, running: bool, done: u32, cx: &mut VisualTestContext) {
        self.order += 1;
        let line = json!({ "step": step, "verb": verb, "object": object, "running": running, "look": "work" });
        let activity = json!({ "phase": "running", "mark": "make", "title": format!("{verb} {object}"), "steps": done, "order": self.order, "line": line });
        self.hear("session.activity.updated", json!({ "activity": activity }), cx);
    }

    fn command(&mut self, id: &str, cx: &mut VisualTestContext) {
        self.hear("session.tool.input.started", json!({ "id": id, "name": "shell" }), cx);
        self.hear("session.tool.called", json!({ "id": id, "input": { "command": "npm test" } }), cx);
    }

    fn ends(&mut self, id: &str, failed: bool, cx: &mut VisualTestContext) {
        match failed {
            false => self.hear("session.tool.success", json!({ "id": id, "content": [{ "type": "text", "text": "ok" }] }), cx),
            true => self.hear("session.tool.failed", json!({ "id": id, "error": { "type": "tool", "message": "Blocked: sleep 240" } }), cx),
        }
    }

    /// What the line says, as the window draws it.
    fn says(&self, cx: &mut VisualTestContext) -> (Look, String) {
        self.view.read_with(cx, |view, cx| match (view.working_instead(cx), view.entries().last()) {
            (Some((mark, words)), _) => (mark, words.to_string()),
            (None, Some(Entry::Working(live))) => (live.look, live.words.words.to_string()),
            _ => panic!("no line"),
        })
    }

    /// How many steps the line counts.
    fn steps(&self, cx: &mut VisualTestContext) -> Option<usize> {
        self.view.read_with(cx, |view, _| match view.entries().last() {
            Some(Entry::Working(live)) => live.steps,
            _ => panic!("no line"),
        })
    }

    fn keys(&self, cx: &mut VisualTestContext) -> Vec<String> {
        self.view.read_with(cx, |view, _| view.entries().iter().map(|entry| entry.key().to_owned()).collect())
    }
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn drawn(cx: &mut VisualTestContext, selector: &str) -> Bounds<Pixels> {
    bounds(cx, selector).unwrap_or_else(|| panic!("{selector} is not drawn"))
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = drawn(cx, selector);
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

/// Where the last words and the line are: with nothing between them or under the line, the same
/// places say the transcript's height is the same.
fn places(cx: &mut VisualTestContext) -> (Bounds<Pixels>, Bounds<Pixels>) {
    (drawn(cx, "entry-a"), drawn(cx, "working-row"))
}

#[gpui::test]
fn commands_come_and_go_and_nothing_moves(cx: &mut TestAppContext) {
    let (mut chat, cx) = open(cx);
    let still = places(cx);
    for n in 0..4 {
        let id = format!("c{n}");
        // (The line's words may come before the command itself, or after: each its own event.)
        if n % 2 == 0 {
            chat.line(&id, "Running", "the tests", true, n, cx);
        }
        chat.command(&id, cx);
        assert_eq!(places(cx), still, "a command started");
        if n % 2 == 1 {
            chat.line(&id, "Running", "the tests", true, n, cx);
        }
        chat.ends(&id, n == 2, cx);
        assert_eq!(places(cx), still, "a command ended");
        assert_eq!(chat.steps(cx), Some(n as usize), "a step counts as the line says it");
        chat.line(&id, "Ran", "the tests", false, n + 1, cx);
        assert_eq!(places(cx), still, "the line said something else");
    }
    // Nothing of them in the chat, one that was blocked neither: only the count.
    for n in 1..=4 {
        assert!(bounds(cx, &format!("tool-a:{n}")).is_none(), "{n}: a row in the chat");
    }
    assert!(bounds(cx, "step-error").is_none());
    assert_eq!(chat.steps(cx), Some(4));

    // The count opens them in their place, over the line, and closes to the same height.
    click(cx, "steps-now");
    for n in 1..=4 {
        assert!(drawn(cx, &format!("tool-a:{n}")).bottom() <= drawn(cx, "working-row").top());
    }
    click(cx, "steps-now");
    assert_eq!(places(cx), still);

    // The turn ends: its count is where the line was.
    chat.hear("session.execution.succeeded", json!({}), cx);
    assert!(bounds(cx, "working-row").is_none());
    let count = drawn(cx, "steps-a#1");
    assert_eq!((count.top(), count.size.height), (still.1.top(), still.1.size.height), "in the line's place");
    assert_eq!(drawn(cx, "entry-a"), still.0);
}

fn next_frame(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_millis(16));
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
}

/// `closes`: how much shorter the chat is without the line, when no count takes its place.
fn finish(chat: &mut Chat, cx: &mut VisualTestContext, closes: Option<Pixels>) {
    let start = drawn(cx, "entry-a").top();
    chat.hear("session.execution.succeeded", json!({}), cx);
    assert!(bounds(cx, "working-row").is_none());
    let mut last = start;
    for frame in 0..=20 {
        if frame != 0 {
            next_frame(cx);
        }
        let top = drawn(cx, "entry-a").top();
        if frame == 0 || closes.is_none() {
            assert_eq!(top, start, "frame {frame}");
        } else if let Some(closes) = closes {
            assert!(top >= last && top - last < px(10.), "frame {frame}: {last:?} to {top:?}");
            if frame >= 15 {
                assert_eq!(top - start, closes, "frame {frame}");
            }
        }
        // A second reading while the line is going away neither ends nor restarts it.
        if frame == 3 || frame == 7 {
            chat.show(cx);
            assert_eq!(drawn(cx, "entry-a").top(), top, "another reading at frame {frame}");
        }
        last = top;
    }
}

fn watch_steps(session: &str, cx: &mut TestAppContext) {
    let (mut chat, cx) = open_in(session, cx);
    let still = places(cx);
    let check = |cx: &mut VisualTestContext, event: &str| {
        for frame in 0..=8 {
            if frame != 0 {
                next_frame(cx);
            }
            assert_eq!(places(cx), still, "{event}, frame {frame}");
        }
    };
    for n in 0..3 {
        let id = format!("c{n}");
        chat.hear("session.tool.input.started", json!({ "id": id, "name": "shell" }), cx);
        check(cx, "starting");
        chat.hear("session.tool.called", json!({ "id": id, "input": { "command": "npm test" } }), cx);
        check(cx, "called");
        chat.line(&id, "Running", "several commands", true, n, cx);
        check(cx, "running");
        chat.ends(&id, false, cx);
        check(cx, "finished");
        chat.line(&id, "Ran", "several commands", false, n + 1, cx);
        check(cx, "ran");
        assert_eq!(chat.says(cx), (Look::Think, "Thinking".into()), "nothing of what's over");
        chat.view.read_with(cx, |view, _| {
            assert!(view.entries().iter().any(|e| matches!(e, Entry::Steps { items, .. } if items.len() == n as usize + 1)));
        });
    }
    finish(&mut chat, cx, (session == BOT).then_some(px(4.)));
}

#[gpui::test]
fn every_frame_of_a_bots_steps(cx: &mut TestAppContext) {
    watch_steps(BOT, cx);
}

#[gpui::test]
fn every_frame_of_a_sessions_steps(cx: &mut TestAppContext) {
    watch_steps(SESSION, cx);
}

#[gpui::test]
fn every_frame_of_a_session_ending_without_steps(cx: &mut TestAppContext) {
    let (mut chat, cx) = open(cx);
    // (The words' buttons have come, and take the room under them that the line had.)
    finish(&mut chat, cx, Some(px(20.)));
    assert_eq!(chat.keys(cx), ["u", "a"]);
}

#[gpui::test]
fn the_line_says_what_its_box_says_and_what_an_older_one_can(cx: &mut TestAppContext) {
    let (mut chat, cx) = open(cx);
    // An older box says only that it works; and, with a question open, its app says it waits.
    assert_eq!(chat.says(cx), (Look::Work, "Working".into()));
    let still = places(cx);
    for (title, mark, kind, says) in [
        ("Reasoning", "think", Look::Think, "Thinking"),
        ("Reading", "look", Look::Work, "Reading"),
        ("Editing", "make", Look::Work, "Editing"),
        ("Working with a subagent", "other", Look::Work, "Working with a subagent"),
        ("Waiting on you", "you", Look::You, "Waiting on you"),
        ("No word from the agent for 2 min", "none", Look::Shut, "No word from the agent for 2 min"),
        // (One from a newer box, that this app has no mark for.)
        ("Dreaming", "dream", Look::Think, "Thinking"),
    ] {
        chat.doing(title, mark, cx);
        assert_eq!(chat.says(cx), (kind, says.into()));
        assert_eq!(places(cx), still, "{title}");
    }
}

/// How many frames the whole window draws in the next `seconds`, at 60 a second.
fn frames(seconds: u64, cx: &mut VisualTestContext) -> usize {
    (0..seconds * 60).filter(|_| {
        cx.executor().advance_clock(Duration::from_micros(16_667));
        cx.run_until_parked();
        let asked = cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        asked > 0
    }).count()
}

/// What moves in the line is drawn over the chat: a long command draws no row of it again, and a
/// line that waits, or none, asks for no picture at all.
#[gpui::test]
fn a_long_step_never_draws_the_chat_and_a_still_line_nothing(cx: &mut TestAppContext) {
    let (mut chat, cx) = open(cx);
    chat.line("c0", "Running", "the tests", true, 0, cx);
    frames(2, cx);
    let drawn = chat.view.read_with(cx, |view, _| view.drawn());
    frames(60, cx);
    assert_eq!(chat.view.read_with(cx, |view, _| view.drawn()), drawn, "a long command");
    chat.doing("Waiting on you", "you", cx);
    frames(2, cx);
    assert_eq!(frames(60, cx), 0, "it waits for you");
    chat.hear("session.execution.succeeded", json!({}), cx);
    frames(2, cx);
    assert_eq!(frames(60, cx), 0, "a finished turn");
}

#[gpui::test]
fn a_computer_not_heard_says_its_checking_only_once_it_lasts(cx: &mut TestAppContext) {
    let (mut chat, cx) = open(cx);
    chat.doing("Editing", "make", cx);
    chat.view.update(cx, |view, cx| view.take(ConversationUpdate::Failed(kuvo_box::Error::Unreachable("It didn’t answer.".into())), cx));
    cx.run_until_parked();
    assert_eq!(chat.says(cx).1, "Editing", "a moment is nothing to say");
    cx.executor().advance_clock(Duration::from_millis(1_100));
    cx.run_until_parked();
    let (mark, words) = chat.says(cx);
    assert_eq!(mark, Look::Shut);
    assert!(words.starts_with("Checking with "), "{words}");
    // Heard again: what it says is what it's doing.
    chat.doing("Writing", "make", cx);
    assert_eq!(chat.says(cx).1, "Writing");
}

#[gpui::test]
fn its_words_read_as_one_text_with_nothing_between_them(cx: &mut TestAppContext) {
    let (mut chat, cx) = open(cx);
    chat.command("c0", cx);
    chat.ends("c0", false, cx);
    chat.hear("session.text.started", json!({ "ordinal": 1 }), cx);
    chat.hear("session.text.delta", json!({ "ordinal": 1, "delta": "The toggle was reading the old store." }), cx);
    chat.hear("session.text.ended", json!({ "ordinal": 1, "text": "The toggle was reading the old store." }), cx);
    let keys = chat.keys(cx);
    assert_eq!(keys, ["u", "a", "a#1", "a#2", "working"]);
    let (first, second) = (drawn(cx, "words-a"), drawn(cx, "entry-a#2"));
    let gap = second.top() - first.bottom();
    assert!(gap <= px(14.), "a paragraph's space, not a row's: {gap:?}");
}

/// What the line's face and the last message's do, a few pictures on.
fn does(chat: &Chat, cx: &mut VisualTestContext) -> [(Option<Moment>, Option<Attention>); 2] {
    (0..4).for_each(|_| next_frame(cx));
    chat.view.read_with(cx, |view, cx| view.faces_do(cx))
}

const NOTHING: (Option<Moment>, Option<Attention>) = (None, None);

/// The turn's end, by its box's words, `minutes` after it began.
fn ending(outcome: &str, tone: &str, minutes: f64, cx: &mut TestAppContext) -> [(Option<Moment>, Option<Attention>); 2] {
    let (mut chat, cx) = open_in(BOT, cx);
    chat.view.update(cx, |view, cx| view.set_now(NOW + minutes * 60_000., cx));
    let end = json!({ "outcome": outcome, "line": (tone == "danger").then_some("The model refused it"), "tone": tone });
    match outcome {
        "succeeded" => chat.hear("session.execution.succeeded", json!({}), cx),
        "failed" => chat.hear("session.execution.failed", end, cx),
        _ => chat.hear("session.execution.interrupted", end, cx),
    }
    does(&chat, cx)
}

#[gpui::test]
fn a_bot_smiles_as_its_done_and_hops_after_long(cx: &mut TestAppContext) {
    assert_eq!(ending("succeeded", "quiet", 1., cx), [NOTHING, (Some(Moment::Done), None)]);
}

#[gpui::test]
fn a_bot_hops_as_its_done_after_long(cx: &mut TestAppContext) {
    assert_eq!(ending("succeeded", "quiet", 7., cx), [NOTHING, (Some(Moment::DoneAtLast), None)]);
}

#[gpui::test]
fn a_stopped_turn_ends_without_a_smile(cx: &mut TestAppContext) {
    assert_eq!(ending("interrupted", "quiet", 1., cx)[1], NOTHING);
}

/// It listens while you write to it, from the third letter until two seconds after the last, and the
/// chat isn't drawn for that.
#[gpui::test]
fn a_bot_at_rest_listens_as_you_write(cx: &mut TestAppContext) {
    let (mut chat, cx) = open_in(BOT, cx);
    let write = |chat: &Chat, text: &str, cx: &mut VisualTestContext| {
        let composer = chat.view.read_with(cx, |view, _| view.composer().clone());
        let field = composer.read_with(cx, |composer, _| composer.field().clone());
        field.update(cx, |field, cx| field.set_text(text, cx));
        cx.run_until_parked();
    };
    write(&chat, "Look at", cx);
    assert_eq!(does(&chat, cx)[1], NOTHING, "while it works");
    write(&chat, "", cx);
    chat.hear("session.execution.succeeded", json!({}), cx);
    frames(4, cx);
    write(&chat, "Lo", cx);
    assert_eq!(does(&chat, cx)[1], NOTHING, "two letters");
    write(&chat, "Loo", cx);
    assert_eq!(does(&chat, cx)[1], (None, Some(Attention::Listen)));
    frames(1, cx);
    let drawn = chat.view.read_with(cx, |view, _| view.drawn());
    frames(2, cx);
    assert_eq!(does(&chat, cx)[1], NOTHING);
    frames(2, cx);
    assert_eq!(chat.view.read_with(cx, |view, _| view.drawn()), drawn);
    assert_eq!(frames(30, cx), 0, "still again");
}

/// Several steps in a row that didn't work: it shakes its head once, and then thinks, unsure.
#[gpui::test]
fn a_bot_whose_steps_fail_again_and_again_is_unsure(cx: &mut TestAppContext) {
    let (mut chat, cx) = open_in(BOT, cx);
    let line = |chat: &mut Chat, failing: bool, cx: &mut VisualTestContext| {
        chat.order += 1;
        let line = json!({ "step": "thinking", "verb": "Thinking", "running": false, "look": "think", "failing": failing });
        chat.hear("session.activity.updated", json!({ "activity": { "phase": "thinking", "mark": "think", "title": "Thinking", "order": chat.order, "line": line } }), cx);
    };
    line(&mut chat, false, cx);
    assert_eq!((does(&chat, cx)[0], chat.says(cx).0), (NOTHING, Look::Think));
    line(&mut chat, true, cx);
    assert_eq!((does(&chat, cx)[0], chat.says(cx).0), ((Some(Moment::Failed), None), Look::Unsure));
    frames(2, cx);
    line(&mut chat, true, cx);
    assert_eq!(does(&chat, cx)[0], NOTHING, "once");
}
