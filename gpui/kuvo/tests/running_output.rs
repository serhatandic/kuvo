//! A command's output as it prints (#5566): its step opens itself once the command prints, to the
//! command, "… N earlier lines" and its last 12 lines, plain (no colour codes), with "Show all N
//! lines"; it stays open once the command's done, at the same height. A finished command folds to
//! its last lines too, a search to its first. In a folded group of steps, the command printing
//! shows under the group's line. While it prints fast, it's drawn again at most ten times a second.
//! Against the stand-in box; clicks through the window.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::conversation::{ConversationView, PRINTING_EVERY, read_now};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::follow::ConversationUpdate;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const SESSION: &str = "ses_dark";
const TURN: &str = "msg_run";
const COMMAND: &str = "cargo test -p kuvo settings";

/// What the command printed, to `lines` lines, coloured as `cargo` colours them; its last line
/// once it's `done`.
fn printed(lines: usize, done: bool) -> String {
    let mut out: Vec<String> = (0..lines).map(|n| format!("test case_{n:03} ... \u{1b}[32mok\u{1b}[0m")).collect();
    if done {
        out.push(String::new());
        out.push("test result: \u{1b}[32mok\u{1b}[0m. 212 passed".to_owned());
    }
    out.join("\n")
}

/// The line `n` as it's drawn: plain.
fn line(n: usize) -> String {
    format!("test case_{n:03} ... ok")
}

/// The turn: two files read first (`grouped`), then the command, printed to `lines` so far (none:
/// nothing yet), or `done`.
fn turn(grouped: bool, lines: usize, done: bool) -> Value {
    let shell = if done {
        json!({ "type": "tool", "id": "prt_sh", "name": "shell", "state": {
            "status": "completed", "input": { "command": COMMAND },
            "content": [{ "type": "text", "text": printed(lines, true) }],
            "metadata": { "output": printed(lines, true), "exit": 0 }
        } })
    } else {
        json!({ "type": "tool", "id": "prt_sh", "name": "shell", "state": {
            "status": "running", "input": { "command": COMMAND },
            "metadata": { "output": printed(lines, false) }
        } })
    };
    let mut content = vec![json!({ "type": "text", "text": "Running the settings tests again:" })];
    if grouped {
        for (id, file) in [("prt_r1", "src/settings/borders.rs"), ("prt_r2", "src/theme/tokens.rs")] {
            content.push(json!({ "type": "tool", "id": id, "name": "read", "state": { "status": "completed", "input": { "filePath": format!("/Users/sam/app/{file}") }, "content": [{ "type": "text", "text": "…" }] } }));
        }
    }
    content.push(shell);
    let mut message = json!({ "type": "assistant", "id": TURN, "time": { "created": NOW - 30_000.0 }, "agent": "build", "content": content });
    if done {
        message["time"]["completed"] = json!(NOW - 2_000.0);
        message["finish"] = json!("stop");
    }
    message
}

/// Where the command is in its turn.
fn at(grouped: bool) -> usize {
    if grouped { 3 } else { 1 }
}

fn stage(grouped: bool, lines: usize) -> StandIn {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_message(SESSION, json!({ "type": "user", "id": "msg_ask", "time": { "created": NOW - 40_000.0 }, "text": "Run the settings tests again." }));
    stand_in.add_message(SESSION, turn(grouped, lines, false));
    stand_in.set_running(SESSION, true);
    stand_in
}

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<ConversationView>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(1400.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_read_at_once(SESSION, window, cx);
    });
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    (view, cx)
}

/// The box says `message` is now as it is, and the view's read again.
fn prints(view: &Entity<ConversationView>, stand_in: &StandIn, message: Value, cx: &mut VisualTestContext) {
    stand_in.replace_message(SESSION, message);
    let conversation = read_now(&BoxClient::new(stand_in.clone()), SESSION).expect("the conversation");
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation), cx));
    cx.run_until_parked();
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn drawn(cx: &mut VisualTestContext, selector: &str) -> Bounds<Pixels> {
    bounds(cx, selector).unwrap_or_else(|| panic!("{selector} is not drawn"))
}

/// How far under `row` its `well` starts, and the well's size (the conversation keeps to its end,
/// so what goes below moves both).
fn placed(cx: &mut VisualTestContext, row: &str, well: &str) -> (Pixels, gpui::Size<Pixels>) {
    let (row, well) = (drawn(cx, row), drawn(cx, well));
    (well.top() - row.bottom(), well.size)
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = drawn(cx, selector);
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

/// The lines its well shows (as copying sees them), of the command's output, or (no command) the
/// output that starts with `start`; none while it's closed.
fn shown(view: &Entity<ConversationView>, start: Option<&str>, cx: &mut VisualTestContext) -> Option<Vec<String>> {
    let units: Vec<String> = view.read_with(cx, |view, _| view.units()).into_iter().flat_map(|(_, units)| units).map(|unit| unit.text).collect();
    let body = match start {
        None => units.iter().position(|text| *text == format!("$ {COMMAND}")).and_then(|at| units.get(at + 1)),
        Some(start) => units.iter().find(|text| text.starts_with(start)),
    }?;
    Some(body.lines().map(str::to_owned).collect())
}

#[gpui::test]
fn a_command_opens_as_it_prints_to_its_last_lines_and_stays_so_once_done(cx: &mut TestAppContext) {
    let stand_in = stage(false, 0);
    let (view, cx) = open(cx, stand_in.clone());
    let n = at(false);
    let (row, well) = (format!("tool-{TURN}:{n}"), format!("output-{TURN}:{n}"));

    // Before it prints anything, its step is a closed row.
    assert!(bounds(cx, &row).is_some() && bounds(cx, &well).is_none(), "closed while nothing's printed");

    // Its first lines: the step opens itself to them, the colour codes gone.
    prints(&view, &stand_in, turn(false, 3, false), cx);
    assert!(bounds(cx, &well).is_some(), "opened as it prints");
    assert_eq!(shown(&view, None, cx), Some((0..3).map(line).collect()), "its lines, plain");
    assert!(bounds(cx, &format!("{well}-earlier")).is_none() && bounds(cx, &format!("{well}-fold")).is_none(), "three lines: nothing folded");

    // Busy: its last 12 lines, how many came before them, and Show all.
    prints(&view, &stand_in, turn(false, 200, false), cx);
    assert_eq!(shown(&view, None, cx), Some((188..200).map(line).collect()), "its last 12 lines");
    assert!(bounds(cx, &format!("{well}-earlier")).is_some(), "… 188 earlier lines, over them");
    let busy = placed(cx, &row, &well);

    // Done: still open, its last lines its result, at the same place and height.
    prints(&view, &stand_in, turn(false, 200, true), cx);
    stand_in.set_running(SESSION, false);
    let mut last: Vec<String> = (190..200).map(line).collect();
    last.extend([String::new(), "test result: ok. 212 passed".to_owned()]);
    assert_eq!(shown(&view, None, cx), Some(last), "it ends on its result");
    assert_eq!(placed(cx, &row, &well), busy, "no jump as it finishes");

    // Show all 202 lines, then Show less.
    click(cx, &format!("{well}-fold"));
    let whole = shown(&view, None, cx).expect("shown");
    assert_eq!((whole.len(), whole[0].as_str()), (202, line(0).as_str()), "all of it, from its first line");
    assert!(bounds(cx, &format!("{well}-earlier")).is_none());
    click(cx, &format!("{well}-fold"));
    assert_eq!(placed(cx, &row, &well), busy, "folded to its end again");

    // Closed by hand, it stays closed as it's read again.
    click(cx, &row);
    assert!(bounds(cx, &well).is_none());
    prints(&view, &stand_in, turn(false, 210, false), cx);
    assert!(bounds(cx, &well).is_none(), "closed stays closed");
}

#[gpui::test]
fn a_finished_command_folds_to_its_end_and_a_search_to_its_start(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let search = (0..30).map(|n| format!("src/file_{n:02}.rs:1: match")).collect::<Vec<_>>().join("\n");
    stand_in.add_message(SESSION, json!({ "type": "user", "id": "msg_ask", "time": { "created": NOW - 40_000.0 }, "text": "Look." }));
    stand_in.add_message(SESSION, json!({ "type": "assistant", "id": "msg_done", "time": { "created": NOW - 30_000.0, "completed": NOW - 20_000.0 }, "agent": "build", "finish": "stop", "content": [
        { "type": "tool", "id": "prt_sh", "name": "shell", "state": { "status": "completed", "input": { "command": COMMAND }, "content": [{ "type": "text", "text": printed(40, false) }] } },
    ] }));
    stand_in.add_message(SESSION, json!({ "type": "user", "id": "msg_ask2", "time": { "created": NOW - 15_000.0 }, "text": "Search." }));
    stand_in.add_message(SESSION, json!({ "type": "assistant", "id": "msg_grep", "time": { "created": NOW - 10_000.0, "completed": NOW - 5_000.0 }, "agent": "build", "finish": "stop", "content": [
        { "type": "tool", "id": "prt_gr", "name": "grep", "state": { "status": "completed", "input": { "pattern": "match" }, "content": [{ "type": "text", "text": search }] } },
    ] }));
    let (view, cx) = open(cx, stand_in);

    // Never seen running, it's closed, and opens to its last lines.
    assert!(bounds(cx, "output-msg_done:0").is_none());
    click(cx, "tool-msg_done:0");
    assert_eq!(shown(&view, None, cx), Some((28..40).map(line).collect()));
    assert!(bounds(cx, "output-msg_done:0-earlier").is_some());

    // A search opens to its first lines.
    click(cx, "tool-msg_grep:0");
    assert_eq!(shown(&view, Some("src/file_"), cx), Some((0..12).map(|n| format!("src/file_{n:02}.rs:1: match")).collect()));
    assert!(bounds(cx, "output-msg_grep:0-earlier").is_none());
}

#[gpui::test]
fn in_a_folded_group_the_command_printing_shows_under_its_line(cx: &mut TestAppContext) {
    let stand_in = stage(true, 3);
    let (view, cx) = open(cx, stand_in.clone());
    let n = at(true);
    let well = format!("output-{TURN}:{n}");
    prints(&view, &stand_in, turn(true, 200, false), cx);

    // The files read stay folded in the group's line; the command shows under it, printing.
    assert!(bounds(cx, &format!("tool-{TURN}:1")).is_none() && bounds(cx, &format!("tool-{TURN}:2")).is_none(), "the reads stay in the line");
    let row = format!("tool-{TURN}:{n}");
    let printing = placed(cx, &row, &well);
    assert!(printing.0 > px(0.), "its output under its row");
    assert_eq!(shown(&view, None, cx), Some((188..200).map(line).collect()));

    // Done, it stays there.
    prints(&view, &stand_in, turn(true, 200, true), cx);
    assert!(bounds(cx, &format!("tool-{TURN}:1")).is_none());
    assert_eq!(placed(cx, &row, &well), printing, "no jump as it finishes");
}

#[gpui::test]
fn printing_fast_is_drawn_again_at_most_ten_times_a_second(cx: &mut TestAppContext) {
    let stand_in = stage(false, 3);
    let (view, cx) = open(cx, stand_in.clone());
    // (The follow keeps only the newest of what it heard, as the box's does.)
    let (put, updates) = async_channel::bounded(1);
    let latest = |count: usize, done: bool, cx: &mut VisualTestContext| {
        stand_in.replace_message(SESSION, turn(false, count, done));
        let conversation = read_now(&BoxClient::new(stand_in.clone()), SESSION).expect("the conversation");
        let _ = updates.try_recv();
        put.try_send(ConversationUpdate::Conversation(conversation)).expect("put");
        cx.run_until_parked();
    };
    view.update(cx, |view, cx| view.follow_from(updates.clone(), cx));
    cx.run_until_parked();

    // The first is drawn at once; what comes in the next tenth of a second waits, only its newest
    // drawn then.
    latest(10, false, cx);
    assert_eq!(shown(&view, None, cx).map(|lines| lines.len()), Some(10));
    latest(20, false, cx);
    latest(30, false, cx);
    assert_eq!(shown(&view, None, cx).map(|lines| lines.len()), Some(10), "not drawn again yet");
    cx.executor().advance_clock(PRINTING_EVERY / 2);
    cx.run_until_parked();
    assert_eq!(shown(&view, None, cx).map(|lines| lines.len()), Some(10), "still not");
    cx.executor().advance_clock(PRINTING_EVERY / 2);
    cx.run_until_parked();
    assert_eq!(shown(&view, None, cx).and_then(|lines| lines.last().cloned()), Some(line(29)), "the newest, skipping 20");

    // Once it's done, nothing prints: what comes next is drawn at once.
    cx.executor().advance_clock(PRINTING_EVERY);
    latest(30, true, cx);
    assert_eq!(shown(&view, None, cx).and_then(|lines| lines.last().cloned()).as_deref(), Some("test result: ok. 212 passed"));
    let other = json!({ "type": "user", "id": "msg_more", "time": { "created": NOW - 1_000.0 }, "text": "Thanks." });
    stand_in.add_message(SESSION, other);
    let conversation = read_now(&BoxClient::new(stand_in.clone()), SESSION).expect("the conversation");
    put.try_send(ConversationUpdate::Conversation(conversation)).expect("put");
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.entries().iter().any(|entry| entry.key() == "msg_more")), "taken at once");
}

/// A turn of a file read, a command, another file read and another command (the first `done`),
/// as they're shown at once: the second printing `lines`, if any.
fn two_commands(first_done: bool, lines: Option<usize>) -> Value {
    let read = |id: &str| json!({ "type": "tool", "id": id, "name": "read", "state": { "status": "completed", "input": { "filePath": format!("/Users/sam/app/{id}.rs") }, "content": [{ "type": "text", "text": "…" }] } });
    let shell = |id: &str, command: &str, done: bool, lines: usize| {
        if done {
            json!({ "type": "tool", "id": id, "name": "shell", "state": { "status": "completed", "input": { "command": command }, "content": [{ "type": "text", "text": printed(lines, true) }] } })
        } else {
            json!({ "type": "tool", "id": id, "name": "shell", "state": { "status": "running", "input": { "command": command }, "metadata": { "output": printed(lines, false) } } })
        }
    };
    let mut content = vec![json!({ "type": "text", "text": "Checking both:" }), read("one"), shell("sh1", "cargo check", first_done, 30)];
    if let Some(lines) = lines {
        content.push(read("two"));
        content.push(shell("sh2", COMMAND, false, lines));
    }
    json!({ "type": "assistant", "id": TURN, "time": { "created": NOW - 30_000.0 }, "agent": "build", "content": content })
}

#[gpui::test]
fn in_a_folded_group_only_the_last_command_that_printed_stays_under_its_line(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_message(SESSION, json!({ "type": "user", "id": "msg_ask", "time": { "created": NOW - 40_000.0 }, "text": "Check both." }));
    stand_in.add_message(SESSION, two_commands(false, None));
    stand_in.set_running(SESSION, true);
    let (view, cx) = open(cx, stand_in.clone());
    let (first, second) = (format!("output-{TURN}:2"), format!("output-{TURN}:4"));
    assert!(bounds(cx, &first).is_some(), "the first, printing, under the line");

    // Done, it stays until the next prints; then only the next shows under the line.
    prints(&view, &stand_in, two_commands(true, None), cx);
    assert!(bounds(cx, &first).is_some(), "done, it stays: no jump");
    prints(&view, &stand_in, two_commands(true, Some(20)), cx);
    assert!(bounds(cx, &first).is_none() && bounds(cx, &format!("tool-{TURN}:2")).is_none(), "the first folds into the line");
    assert!(bounds(cx, &second).is_some(), "the second, printing, under it");

    // Opened, the group shows both, each still open.
    let group = view.read_with(cx, |view, _| view.entries().iter().find(|entry| matches!(entry, kuvo::entries::Entry::Steps { .. })).map(|entry| entry.key().to_owned())).expect("the group");
    click(cx, &format!("group-{group}"));
    assert!(bounds(cx, &first).is_some() && bounds(cx, &second).is_some());
}
