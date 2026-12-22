//! A command's output as it prints (#5566, #5812): the turn's one line says a command runs, and its
//! count opens the steps, where each command is a closed row, running or done, failed or the last;
//! nothing opens on its own (the user 12-12: "collapsed by default and that's it"). Opened by hand, it shows the command, "… N earlier
//! lines" and its last 12 lines, plain (no colour codes), with "Show all N lines", and stays open as
//! it prints and once it's done, at the same height, while no other command opens. A finished
//! command folds to its last lines too, a search to its first. While it prints fast, an opened one
//! is drawn again at most ten times a second. Against the stand-in box; clicks through the window.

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

/// Opens (or closes) the steps of the turn under way, as its count does.
fn open_steps(view: &Entity<ConversationView>, cx: &mut VisualTestContext) {
    let turn = view.read_with(cx, |view, _| view.entries().iter().rev().find_map(|entry| match entry {
        kuvo::entries::Entry::Working(live) => live.turn.clone(),
        _ => None,
    }));
    view.update(cx, |view, cx| view.toggle(kuvo::entries::Fold::Turn(turn.expect("a turn with steps, under way")), cx));
    cx.run_until_parked();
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
fn a_running_command_stays_closed_and_one_opened_by_hand_stays_open_as_it_prints(cx: &mut TestAppContext) {
    let stand_in = stage(false, 0);
    let (view, cx) = open(cx, stand_in.clone());
    let n = at(false);
    let (row, well) = (format!("tool-{TURN}:{n}"), format!("output-{TURN}:{n}"));
    open_steps(&view, cx);

    // Printing, for as long as it runs, its step is a closed row.
    assert!(bounds(cx, &row).is_some() && bounds(cx, &well).is_none(), "closed while nothing's printed");
    prints(&view, &stand_in, turn(false, 3, false), cx);
    cx.executor().advance_clock(std::time::Duration::from_secs(30));
    cx.run_until_parked();
    assert!(bounds(cx, &row).is_some() && bounds(cx, &well).is_none(), "printing, long: still closed");

    // Opened by hand: its lines, the colour codes gone.
    click(cx, &row);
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
    let under = drawn(cx, &well).bottom() - drawn(cx, "composer-card").top();
    view.update(cx, |view, cx| {
        view.list().scroll_by(under + px(16.));
        cx.notify();
    });
    cx.run_until_parked();
    click(cx, &format!("{well}-fold"));
    assert_eq!(placed(cx, &row, &well), busy, "folded to its end again");

    // Closed by hand, it stays closed as it's read again.
    click(cx, &row);
    assert!(bounds(cx, &well).is_none());
    prints(&view, &stand_in, turn(false, 210, false), cx);
    assert!(bounds(cx, &well).is_none(), "closed stays closed");
}

/// Opened at the end of a chat, what a command prints stays in view as it grows; scrolled away
/// from, it moves nothing.
#[gpui::test]
fn an_opened_command_stays_in_view_as_it_prints_until_its_scrolled_away(cx: &mut TestAppContext) {
    for away in [false, true] {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let long = (0..80).map(|n| format!("Paragraph {n} of an earlier answer.")).collect::<Vec<_>>().join("\n\n");
        stand_in.add_message(SESSION, json!({ "type": "assistant", "id": "msg_before", "time": { "created": NOW - 60_000.0, "completed": NOW - 50_000.0 }, "agent": "build", "finish": "stop", "content": [{ "type": "text", "text": long }] }));
        stand_in.add_message(SESSION, json!({ "type": "user", "id": "msg_ask", "time": { "created": NOW - 40_000.0 }, "text": "Run the settings tests again." }));
        stand_in.add_message(SESSION, turn(false, 3, false));
        stand_in.set_running(SESSION, true);
        let (view, cx) = open(cx, stand_in.clone());
        let n = at(false);
        let (row, well) = (format!("tool-{TURN}:{n}"), format!("output-{TURN}:{n}"));
        open_steps(&view, cx);
        click(cx, &row);
        if away {
            view.update(cx, |view, cx| {
                view.list().scroll_by(px(-200.));
                cx.notify();
            });
            cx.run_until_parked();
        }
        let (step, composer) = (drawn(cx, &row), drawn(cx, "composer-card").top());
        assert_eq!(drawn(cx, &well).bottom() > composer, away, "its end is in view, or scrolled away");

        prints(&view, &stand_in, turn(false, 200, false), cx);
        let printed = drawn(cx, &well);
        assert!(bounds(cx, &format!("{well}-fold")).is_some(), "it grew");
        if away {
            assert_eq!(drawn(cx, &row).origin, step.origin, "nothing moves");
        } else {
            assert!(printed.bottom() <= composer, "to its last line: {printed:?} over {composer:?}");
            assert!(drawn(cx, &row).bottom() <= printed.top(), "under its step");
        }
    }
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
    for turn in ["steps-msg_done", "steps-msg_grep"] {
        click(cx, turn);
    }
    assert!(bounds(cx, "output-msg_done:0").is_none());
    click(cx, "tool-msg_done:0");
    assert_eq!(shown(&view, None, cx), Some((28..40).map(line).collect()));
    assert!(bounds(cx, "output-msg_done:0-earlier").is_some());
    click(cx, "tool-msg_done:0");

    // A search opens to its first lines.
    click(cx, "tool-msg_grep:0");
    assert_eq!(shown(&view, Some("src/file_"), cx), Some((0..12).map(|n| format!("src/file_{n:02}.rs:1: match")).collect()));
    assert!(bounds(cx, "output-msg_grep:0-earlier").is_none());
}

#[gpui::test]
fn a_command_printing_shows_only_in_the_live_line(cx: &mut TestAppContext) {
    let stand_in = stage(true, 3);
    let (view, cx) = open(cx, stand_in.clone());
    let n = at(true);
    prints(&view, &stand_in, turn(true, 200, false), cx);

    // The files read and the command show no rows: the live line says it's at work.
    for each in 1..=n {
        assert!(bounds(cx, &format!("tool-{TURN}:{each}")).is_none(), "{each}: a row in the chat");
    }
    assert!(bounds(cx, &format!("output-{TURN}:{n}")).is_none());
    let line = drawn(cx, "working-row");

    // Done, the reply's last step: still no row, and the line where it was.
    prints(&view, &stand_in, turn(true, 200, true), cx);
    assert!(bounds(cx, &format!("tool-{TURN}:{n}")).is_none() && bounds(cx, &format!("output-{TURN}:{n}")).is_none(), "done: no row");
    assert_eq!(drawn(cx, "working-row"), line, "nothing moved as it finished");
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
    open_steps(&view, cx);
    click(cx, &format!("tool-{TURN}:{}", at(false)));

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

/// A part of a reply: its words, a file read, or a command as it is.
enum Part {
    Say(&'static str),
    Read(&'static str),
    Run(&'static str, Ran),
}

/// How a command is: running, printed `n` lines so far; done; or failed.
enum Ran {
    Printing(usize),
    Done,
    Failed,
}

fn part(part: &Part) -> Value {
    match part {
        Part::Say(words) => json!({ "type": "text", "text": words }),
        Part::Read(id) => json!({ "type": "tool", "id": id, "name": "read", "state": { "status": "completed", "input": { "filePath": format!("/Users/sam/app/{id}.rs") }, "content": [{ "type": "text", "text": "…" }] } }),
        Part::Run(id, Ran::Printing(lines)) => json!({ "type": "tool", "id": id, "name": "shell", "state": { "status": "running", "input": { "command": format!("cargo test {id}") }, "metadata": { "output": printed(*lines, false) } } }),
        Part::Run(id, Ran::Done) => json!({ "type": "tool", "id": id, "name": "shell", "state": { "status": "completed", "input": { "command": format!("cargo test {id}") }, "content": [{ "type": "text", "text": printed(20, true) }], "metadata": { "output": printed(20, true), "exit": 0 } } }),
        Part::Run(id, Ran::Failed) => json!({ "type": "tool", "id": id, "name": "shell", "state": { "status": "error", "input": { "command": format!("cargo test {id}") }, "error": "exit 101", "content": [{ "type": "text", "text": printed(20, false) }], "metadata": { "output": printed(20, false), "exit": 101 } } }),
    }
}

/// The reply `id` as it is so far: its first words, then `parts` (the first of them its part 1).
fn reply(id: &str, parts: &[Part]) -> Value {
    let content: Vec<Value> = std::iter::once(part(&Part::Say("On it:"))).chain(parts.iter().map(part)).collect();
    json!({ "type": "assistant", "id": id, "time": { "created": NOW - 30_000.0 }, "agent": "build", "content": content })
}

fn staged(parts: &[Part]) -> StandIn {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_message(SESSION, json!({ "type": "user", "id": "msg_ask", "time": { "created": NOW - 40_000.0 }, "text": "Run the tests." }));
    stand_in.add_message(SESSION, reply(TURN, parts));
    stand_in.set_running(SESSION, true);
    stand_in
}

/// Part `n` of the reply: its row, and its output's well.
fn row(n: usize) -> String {
    format!("tool-{TURN}:{n}")
}

fn well(n: usize) -> String {
    format!("output-{TURN}:{n}")
}

#[gpui::test]
fn commands_one_after_another_never_open_and_one_opened_by_hand_is_only_that_one(cx: &mut TestAppContext) {
    use Part::*;
    let stand_in = staged(&[Read("r1"), Run("s1", Ran::Printing(5))]);
    let (view, cx) = open(cx, stand_in.clone());
    assert!(bounds(cx, &row(2)).is_none() && bounds(cx, &well(2)).is_none(), "printing: only the live line");

    // Opened by hand (the steps, then it): it stays open as it prints, and once it's done.
    click(cx, "steps-now");
    click(cx, &row(2));
    prints(&view, &stand_in, reply(TURN, &[Read("r1"), Run("s1", Ran::Printing(40))]), cx);
    assert!(bounds(cx, &well(2)).is_some(), "yours: open as it prints");
    prints(&view, &stand_in, reply(TURN, &[Read("r1"), Run("s1", Ran::Done), Read("r2"), Run("s2", Ran::Printing(5))]), cx);
    assert!(bounds(cx, &well(2)).is_some(), "yours: open once it's done and the next runs");
    assert!(bounds(cx, &row(4)).is_some() && bounds(cx, &well(4)).is_none(), "the next: closed");

    // Closed again, the steps too: the next ones show no row.
    click(cx, &row(2));
    click(cx, "steps-now");
    prints(&view, &stand_in, reply(TURN, &[Read("r1"), Run("s1", Ran::Done), Read("r2"), Run("s2", Ran::Done), Read("r3"), Run("s3", Ran::Printing(5))]), cx);
    for n in [2, 4, 6] {
        assert!(bounds(cx, &row(n)).is_none() && bounds(cx, &well(n)).is_none(), "{n}: a row in the chat");
    }
    drawn(cx, "working-row");
}

#[gpui::test]
fn the_replys_next_groups_and_the_next_reply_stay_closed(cx: &mut TestAppContext) {
    use Part::*;
    let first = [Read("r1"), Run("s1", Ran::Done), Say("Now the rest:"), Read("r2"), Run("s2", Ran::Printing(5))];
    let stand_in = staged(&first);
    let (view, cx) = open(cx, stand_in.clone());
    for n in [1, 2, 4, 5] {
        assert!(bounds(cx, &row(n)).is_none() && bounds(cx, &well(n)).is_none(), "{n}: a row in the chat");
    }
    // One press opens both runs of steps, each in its place.
    click(cx, "steps-now");
    for n in [1, 2, 4, 5] {
        assert!(bounds(cx, &row(n)).is_some() && bounds(cx, &well(n)).is_none(), "{n}: a closed row");
    }
    click(cx, "steps-now");

    // Your next message, and the reply to it: its command stays closed too.
    stand_in.replace_message(SESSION, reply(TURN, &[Read("r1"), Run("s1", Ran::Done), Say("Now the rest:"), Read("r2"), Run("s2", Ran::Done)]));
    stand_in.add_message(SESSION, json!({ "type": "user", "id": "msg_more", "time": { "created": NOW - 20_000.0 }, "text": "And the docs." }));
    prints(&view, &stand_in, reply("msg_next", &[Run("t1", Ran::Printing(5))]), cx);
    assert!(bounds(cx, "tool-msg_next:1").is_none(), "the next reply's command shows no row either");
    open_steps(&view, cx);
    assert!(bounds(cx, "output-msg_next:1").is_none(), "and is closed among its steps");
}

#[gpui::test]
fn a_failed_command_shows_among_the_steps_closed(cx: &mut TestAppContext) {
    use Part::*;
    let stand_in = staged(&[Read("r1"), Run("s1", Ran::Printing(5))]);
    let (view, cx) = open(cx, stand_in.clone());
    prints(&view, &stand_in, reply(TURN, &[Read("r1"), Run("s1", Ran::Failed), Read("r2"), Run("s2", Ran::Printing(5))]), cx);
    assert!(bounds(cx, &row(2)).is_none(), "it went on from it: no row in the chat");
    click(cx, "steps-now");
    assert!(bounds(cx, &row(2)).is_some(), "failed: its row among the steps");
    assert!(bounds(cx, &well(2)).is_none(), "failed: closed");
    click(cx, &row(2));
    assert!(bounds(cx, &well(2)).is_some(), "opened by hand");
    assert!(bounds(cx, &well(4)).is_none(), "the next stays closed");
}
