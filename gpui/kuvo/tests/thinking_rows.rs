//! An agent's words and thinking as someone reads a conversation (#5250, #5166): what it wrote
//! before its last tool calls and after them are both replies, its thinking is a Thinking row among
//! the steps its turn's line opens, and nothing spins once it's done: not a finished turn's thinking or
//! groups, nor an earlier group while a later step runs. The parts are as the box writes them
//! (thinking carries `time.completed` once something follows it). Against the stand-in box; clicks
//! go through the window.

use gpui::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const SESSION: &str = "ses_dark";

fn step(id: &str, at: f64, done: bool, content: Value) -> Value {
    let time = if done { json!({ "created": at, "completed": at + 900.0 }) } else { json!({ "created": at }) };
    json!({ "type": "assistant", "id": id, "time": time, "agent": "build", "finish": if done { "tool-calls" } else { "" }, "content": content })
}

fn thinking(text: &str, at: f64) -> Value {
    json!({ "type": "reasoning", "text": text, "time": { "created": at, "streamed": at + 10.0, "completed": at + 20.0 } })
}

fn words(text: &str) -> Value {
    json!({ "type": "text", "text": text })
}

fn command(id: &str, status: &str, command: &str) -> Value {
    json!({ "type": "tool", "id": id, "name": "shell", "state": { "status": status, "input": { "command": command }, "content": [] } })
}

fn open(cx: &mut TestAppContext, running: bool, messages: Vec<Value>) -> &mut VisualTestContext {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_running(SESSION, running);
    stand_in.set_facts(SESSION, |facts| facts["title"] = json!("Words and thinking"));
    for message in messages {
        stand_in.add_message(SESSION, message);
    }
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1080.), px(1400.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_read_at_once(SESSION, window, cx);
    });
    cx.run_until_parked();
    cx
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

/// The live case: thinking, its answer and a command; thinking and a command; one closing line.
#[gpui::test]
fn words_before_the_last_tool_calls_and_after_them_are_both_replies_and_nothing_spins_once_done(cx: &mut TestAppContext) {
    let cx = open(cx, false, vec![
        json!({ "type": "user", "id": "u1", "time": { "created": NOW - 60_000.0 }, "text": "What about the price feed?" }),
        step("a", NOW - 59_000.0, true, json!([thinking("Weighing the price feed.", NOW - 59_000.0), words("Only the price feed needs attention."), command("t1", "completed", "ls")])),
        step("b", NOW - 58_000.0, true, json!([thinking("Now the wake-up.", NOW - 58_000.0), command("t2", "completed", "date")])),
        step("c", NOW - 57_000.0, true, json!([words("The weekly check moved to Monday.")])),
    ]);
    // Its two answers are replies, each its own entry, in order.
    let answer = drawn(cx, "entry-a#1");
    let closing = drawn(cx, "entry-c");
    assert!(answer.bottom() <= closing.top(), "the answer comes before the closing line");
    // What it thought and did shows nothing between them: they read as one text.
    assert!(bounds(cx, "think-a:0").is_none() && bounds(cx, "tool-a:2").is_none());
    assert!(closing.top() - answer.bottom() < gpui::px(24.), "spaced as paragraphs: {:?}", closing.top() - answer.bottom());
    // The turn's one line opens them right above itself, under both answers, done.
    click(cx, "steps-a");
    let (first, answer, then, closing) = (drawn(cx, "think-a:0"), drawn(cx, "entry-a#1"), drawn(cx, "think-b:0"), drawn(cx, "entry-c"));
    assert!(answer.bottom() <= closing.top() && closing.bottom() <= first.top() && first.bottom() <= then.top(), "in order, under the whole reply");
    assert!(drawn(cx, "tool-b:1").bottom() <= drawn(cx, "steps-a").top(), "over their line");
    for row in ["think-a:0", "tool-a:2", "think-b:0", "tool-b:1"] {
        assert!(bounds(cx, &format!("{row}-spin")).is_none(), "{row} spins after the turn ended");
    }
}

/// Mid-turn, the live line is the one sign of work; opened, what's done holds still while a later
/// step runs.
#[gpui::test]
fn an_earlier_group_with_its_thinking_done_holds_still_while_a_later_step_runs(cx: &mut TestAppContext) {
    let cx = open(cx, true, vec![
        json!({ "type": "user", "id": "u1", "time": { "created": NOW - 60_000.0 }, "text": "Find the loop." }),
        step("a", NOW - 59_000.0, true, json!([command("t1", "completed", "ls"), thinking("Not this one.", NOW - 58_900.0), command("t2", "completed", "grep -rn sweep")])),
        step("b", NOW - 58_000.0, true, json!([words("Now the second loop, the worktree watcher.")])),
        step("c", NOW - 57_000.0, false, json!([command("t3", "running", "grep -rn watch")])),
    ]);
    drawn(cx, "entry-b");
    drawn(cx, "working-row");
    assert!(bounds(cx, "tool-c:0").is_none(), "the running command is the live line's to say");
    click(cx, "steps-now");
    for row in ["tool-a:0", "think-a:1", "tool-a:2"] {
        drawn(cx, row);
        assert!(bounds(cx, &format!("{row}-spin")).is_none(), "{row} is done and spins");
    }
    assert!(bounds(cx, "tool-c:0-spin").is_some(), "the running command shows it's under way");
}
