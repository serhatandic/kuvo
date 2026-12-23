//! A step that failed and that the agent carried on from, as someone reads a conversation (#949):
//! nothing in the chat, only one of the turn's counted steps; there, one short line in the step's own
//! style, the box's words ("Ran 1 command · blocked"), with no error, tag or path under it; all it
//! said shows only once it's opened, by a click through the window. One the turn ended on stays in
//! the chat: nothing after it says what went wrong. Against the stand-in box.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const REFUSED: &str = "Blocked: sleep 240 followed by: cd /Users/me/work scripts/heavy.sh status tail -3 /private/tmp/claude-501/-Users-me-work/28e29ba5/tasks/bcj6wfy9b.output. To wait for a condition, use Monitor with an until-loop (e.g. `until <check>; do sleep 2; done`). To wait for a command you started, use run_in_background: true. Do not chain shorter sleeps to work around this block.";

fn user(id: &str, at: f64, text: &str) -> Value {
    json!({ "type": "user", "id": id, "time": { "created": at }, "text": text })
}

fn assistant(id: &str, at: f64, tool: Value) -> Value {
    json!({ "type": "assistant", "id": id, "time": { "created": at, "completed": at + 1_000.0 }, "agent": "build", "finish": "tool-calls", "content": [tool] })
}

/// A conversation with a command that ran, one Claude Code's harness refused (as its box words
/// it), an integration's that timed out, and one refused as a box from before it worded failures
/// gives it.
fn stage() -> StandIn {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_facts("ses_dark", |facts| facts["title"] = json!("Failed steps"));
    let raw = format!("<tool_use_error>{REFUSED}</tool_use_error>");
    stand_in.add_message("ses_dark", user("u1", NOW - 60_000.0, "Build it."));
    stand_in.add_message("ses_dark", assistant("ok", NOW - 59_000.0, json!({
        "type": "tool", "id": "t1", "name": "shell",
        "state": { "status": "completed", "input": { "command": "sleep 240; cd /Users/me/work && scripts/heavy.sh status 2>&1 | grep rust" }, "content": [{ "type": "text", "text": "rust: free" }] }
    })));
    stand_in.add_message("ses_dark", assistant("bad", NOW - 49_000.0, json!({
        "type": "tool", "id": "t2", "name": "shell",
        "state": { "status": "error", "input": { "command": "sleep 240; cd /Users/me/work && scripts/heavy.sh status" }, "error": { "type": "tool", "message": raw }, "content": [{ "type": "text", "text": raw }] },
        "failure": { "line": "Ran 1 command · blocked", "reason": "blocked", "error": REFUSED }
    })));
    stand_in.add_message("ses_dark", assistant("mcp", NOW - 39_000.0, json!({
        "type": "tool", "id": "t3", "name": "linear_list_issues", "title": "Linear · List issues", "doing": "Linear · List issues",
        "state": { "status": "error", "input": {}, "error": "MCP error: Error: Request timed out" },
        "failure": { "line": "Linear · List issues · timed out", "reason": "timed out", "error": "Request timed out" }
    })));
    stand_in.add_message("ses_dark", assistant("older", NOW - 29_000.0, json!({
        "type": "tool", "id": "t4", "name": "read",
        "state": { "status": "error", "input": { "filePath": "/Users/me/work/gone.ts" }, "error": { "type": "tool", "message": "<tool_use_error>File does not exist. Note: your current working directory is /Users/me/work.</tool_use_error>" } }
    })));
    stand_in
}

/// How the turn went on after its last step.
fn then(stand_in: &StandIn, message: Value) {
    stand_in.add_message("ses_dark", message);
}

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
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
        workspace.open_read_at_once("ses_dark", window, cx);
    });
    cx.run_until_parked();
    (workspace, cx)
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

#[gpui::test]
fn a_failed_step_is_counted_and_among_the_steps_one_short_line_until_its_opened(cx: &mut TestAppContext) {
    let stand_in = stage();
    then(&stand_in, json!({ "type": "assistant", "id": "said", "time": { "created": NOW - 19_000.0, "completed": NOW - 18_000.0 }, "agent": "build", "finish": "stop", "content": [{ "type": "text", "text": "Built it another way." }] }));
    let (_workspace, cx) = open(cx, stand_in);

    // In the chat: none of them, only the turn's one count.
    for row in ["tool-ok:0", "tool-bad:0", "tool-mcp:0", "tool-older:0"] {
        assert!(bounds(cx, row).is_none(), "{row} stands in the chat");
    }
    click(cx, "steps-ok");

    // Closed, each failed step is a row like the step that ran: one line, nothing under it.
    let ran = drawn(cx, "tool-ok:0");
    let apart = drawn(cx, "tool-bad:0").top() - ran.bottom();
    let mut above = ran;
    for row in ["tool-bad:0", "tool-mcp:0", "tool-older:0"] {
        let at = drawn(cx, row);
        assert_eq!(at.size.height, ran.size.height, "{row} is one line");
        assert_eq!(at.top() - above.bottom(), apart, "nothing shows over {row} while they're closed");
        above = at;
    }
    assert!(bounds(cx, "step-error").is_none() && bounds(cx, "output-bad:0").is_none(), "no error shows closed");

    // Opened, a command shows itself and all its harness said, as its output.
    click(cx, "tool-bad:0");
    assert!(bounds(cx, "output-bad:0").is_some(), "the refused command opens to what was said");
    assert!(bounds(cx, "step-error").is_none(), "said once, in its output");

    // Another tool's opens to its error, in words.
    click(cx, "tool-mcp:0");
    assert!(bounds(cx, "step-error").is_some(), "the timed-out call opens to why");
    click(cx, "tool-mcp:0");
    assert!(bounds(cx, "step-error").is_none());

    // A box from before it worded failures: still nothing under the row, the error once opened.
    click(cx, "tool-older:0");
    assert!(bounds(cx, "step-error").is_some(), "it opens to its error");
}

#[gpui::test]
fn the_failed_step_a_turn_ended_on_stays_in_the_chat_and_opens_there(cx: &mut TestAppContext) {
    let stand_in = stage();
    then(&stand_in, json!({ "type": "idle", "id": "end", "time": { "created": NOW - 19_000.0 }, "outcome": "failed", "line": "The turn didn’t finish", "tone": "danger" }));
    let (_workspace, cx) = open(cx, stand_in);

    // The count closed: the last one only, and why, a click away.
    drawn(cx, "tool-older:0");
    for row in ["tool-ok:0", "tool-bad:0", "tool-mcp:0"] {
        assert!(bounds(cx, row).is_none(), "{row} stands in the chat");
    }
    click(cx, "tool-older:0");
    assert!(bounds(cx, "step-error").is_some(), "it opens to its error");
    click(cx, "tool-older:0");

    // The count opens the rest around it, and closes them again.
    click(cx, "steps-ok");
    assert!(drawn(cx, "tool-mcp:0").bottom() <= drawn(cx, "tool-older:0").top());
    click(cx, "steps-ok");
    assert!(bounds(cx, "tool-mcp:0").is_none() && bounds(cx, "tool-older:0").is_some());
}

#[gpui::test]
fn a_turn_you_stopped_says_only_that(cx: &mut TestAppContext) {
    let stand_in = stage();
    then(&stand_in, json!({ "type": "idle", "id": "end", "time": { "created": NOW - 19_000.0 }, "outcome": "interrupted", "line": "Stopped", "tone": "quiet" }));
    let (_workspace, cx) = open(cx, stand_in);
    drawn(cx, "steps-ok");
    assert!(bounds(cx, "tool-older:0").is_none());
}

/// A step you were asked about says what you answered, in the box's words; one nobody was asked
/// about says nothing, and it stays one line.
#[gpui::test]
fn a_step_you_were_asked_about_says_what_you_answered(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let ran = |id: &str, said: Option<&str>| {
        let mut tool = json!({ "type": "tool", "id": format!("call_{id}"), "name": "shell",
            "state": { "status": "completed", "input": { "command": "npm install ioredis@5 --save" }, "content": [{ "type": "text", "text": "added 1 package" }] } });
        if let Some(said) = said { tool["youAnswered"] = json!(said); }
        tool
    };
    stand_in.add_message("ses_dark", user("u1", NOW - 60_000.0, "Add it."));
    stand_in.add_message("ses_dark", assistant("asked", NOW - 50_000.0, ran("asked", Some("You allowed it once"))));
    stand_in.add_message("ses_dark", assistant("plain", NOW - 40_000.0, ran("plain", None)));
    then(&stand_in, json!({ "type": "assistant", "id": "said", "time": { "created": NOW - 30_000.0, "completed": NOW - 29_000.0 }, "agent": "build", "finish": "stop", "content": [{ "type": "text", "text": "Added." }] }));
    let (_workspace, cx) = open(cx, stand_in);
    click(cx, "steps-asked");
    let (row, words) = (drawn(cx, "tool-asked:0"), drawn(cx, "tool-answered-asked:0"));
    assert!(words.left() >= row.left() && words.right() <= row.right(), "inside its row");
    assert_eq!(row.size.height, drawn(cx, "tool-plain:0").size.height, "still one line");
    assert!(bounds(cx, "tool-answered-plain:0").is_none(), "nobody was asked");
}

/// A command you didn't allow never ran: its row says so, quietly, and there's nothing to open,
/// whether its agent took the refusal for an error or for an end.
#[gpui::test]
fn a_command_you_didnt_allow_never_says_it_ran(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let refused = |id: &str, status: &str| json!({ "type": "tool", "id": format!("call_{id}"), "name": "shell", "youAnswered": "You didn’t allow it", "notDone": "Didn’t run",
        "failure": { "line": "Didn’t run", "reason": "declined", "error": "You didn’t allow it." },
        "state": { "status": status, "input": { "command": "rm -rf build" }, "content": [{ "type": "text", "text": "ok" }] } });
    stand_in.add_message("ses_dark", user("u1", NOW - 60_000.0, "Clean up."));
    stand_in.add_message("ses_dark", assistant("ended", NOW - 50_000.0, refused("ended", "completed")));
    stand_in.add_message("ses_dark", assistant("errored", NOW - 40_000.0, refused("errored", "error")));
    then(&stand_in, json!({ "type": "assistant", "id": "said", "time": { "created": NOW - 30_000.0, "completed": NOW - 29_000.0 }, "agent": "build", "finish": "stop", "content": [{ "type": "text", "text": "I left it." }] }));
    let (_workspace, cx) = open(cx, stand_in);
    click(cx, "steps-ended");
    for id in ["ended", "errored"] {
        let key: &'static str = if id == "ended" { "tool-ended:0" } else { "tool-errored:0" };
        drawn(cx, key);
        click(cx, key);
        assert!(bounds(cx, "step-error").is_none(), "{id}: nothing to open");
    }
    assert_eq!(drawn(cx, "tool-ended:0").size, drawn(cx, "tool-errored:0").size, "the same row either way");
}
