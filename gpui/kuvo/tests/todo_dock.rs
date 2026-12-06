//! A conversation's to-do list (#5627), against the stand-in box (nothing real is reached): the box
//! says the list on the conversation's newest page (`plan`), with every word, and where it shows;
//! the app draws it as given. The live dock over the composer (running, folded to its header by a
//! click or ⌘⇧T, more than five items, a moment at "5 of 5" before it folds into one transcript row
//! that opens to the list, the quiet × of a list left open, a list its box folded after the next
//! turn), the sidebar's working line, and Activity's count. Each agent's tool mapping into the
//! list is the box's (`box/crates/kuvo_engine/src/plan.rs`, `box/test/fixtures/todos`). Clicks and
//! keys go through the window.

use gpui::{Bounds, Entity, Focusable as _, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::conversation::{ConversationView, PLAN_ENDS_AFTER, read_now};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_box::follow::ConversationUpdate;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;
const HERE: &str = "ses_recipes";
/// The message the list last changed in.
const AT: &str = "msg_r2";

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, Entity<ConversationView>, &mut VisualTestContext) {
    // (A coding agent's conversation: its box says its list on the agents' page.)
    stand_in.add_agent_session(HERE);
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
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once(HERE, window, cx));
    cx.run_until_parked();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let field = view.read_with(cx, |view, cx| view.composer().read(cx).field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    (workspace, view, cx)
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

/// The conversation as its follow would hand it over now, read again after its box changed it.
fn read_again(stand_in: &StandIn, view: &Entity<ConversationView>, cx: &mut VisualTestContext) {
    let conversation = read_now(&BoxClient::new(stand_in.clone()), HERE).expect("the conversation");
    view.update(cx, |view, cx| view.take(ConversationUpdate::Conversation(conversation), cx));
    cx.run_until_parked();
}

/// The dock rows drawn, in order (`plan-dock-item-<n>`).
fn dock_rows(cx: &mut VisualTestContext) -> usize {
    (0..10).take_while(|n| shown(cx, &format!("plan-dock-item-{n}"))).count()
}

/// A list as a box says it: `states` each item's (`done`, `in_progress`, `pending`), and how it's
/// worded and shown, as the box words it (`box/crates/kuvo_engine/src/plan.rs`).
fn plan(states: &[&str], running: bool, shows: &str, stale: bool) -> Value {
    let items: Vec<Value> = states
        .iter()
        .enumerate()
        .map(|(n, state)| json!({ "title": format!("Step {n}"), "active": format!("Doing step {n}"), "state": state }))
        .collect();
    let (done, total) = (states.iter().filter(|state| **state == "done").count(), states.len());
    let doing = states.iter().position(|state| *state == "in_progress").map(|n| format!("Doing step {n}"));
    let ended = done == total;
    let title = match (&doing, ended, running) {
        (_, true, _) => format!("{done} of {total}"),
        (Some(doing), _, _) => format!("{done} of {total} · {doing}"),
        (None, _, true) => format!("{done} of {total}"),
        (None, _, false) => format!("{done} of {total} done"),
    };
    let to = total.min(5);
    json!({
        "id": format!("{AT}/call_{done}_{total}"), "items": items, "done": done, "total": total,
        "shows": shows, "ended": ended, "stale": stale, "title": title,
        "short": format!("{done}/{total}"), "line": match &doing { Some(doing) => format!("{done}/{total} · {doing}"), None => format!("{done}/{total}") },
        "count": format!("{done} of {total}"), "from": 0, "to": to,
        "more": (total > to).then(|| format!("… +{} more", total - to)),
        "blockedWord": "(blocked)", "at": AT, "row": format!("Plan · {done} of {total} done"), "name": "Plan", "dismiss": "Put the list away",
    })
}

/// The transcript row of the list `states` says, as its box names it (by the list's id).
fn row_of(states: &[&str]) -> String {
    let done = states.iter().filter(|state| **state == "done").count();
    format!("plan-row-plan-{AT}/call_{done}_{}", states.len())
}

fn dock_title(view: &Entity<ConversationView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, _| view.docked_plan().map(|plan| plan.title.clone()))
}

#[gpui::test]
fn a_running_list_shows_in_the_dock_and_changes_in_place(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_running(HERE, true);
    stand_in.set_plan(HERE, Some(plan(&["done", "done", "done", "in_progress", "pending"], true, "dock", false)));
    let (_, view, cx) = open(cx, stand_in.clone());

    assert!(shown(cx, "plan-dock"), "the dock over the composer");
    assert_eq!(dock_title(&view, cx).as_deref(), Some("3 of 5 · Doing step 3"));
    assert_eq!(dock_rows(cx), 5);
    assert!(shown(cx, "plan-dock-item-3-spin"), "the item under way spins");
    assert!(!shown(cx, "plan-dock-item-0-spin") && !shown(cx, "plan-dock-more") && !shown(cx, "plan-dock-dismiss"));
    assert!(!shown(cx, &row_of(&["done", "done", "done", "in_progress", "pending"])), "never a second copy in the transcript");
    let before = bounds(cx, "plan-dock").unwrap();

    // The next item under way: the same dock, in place.
    stand_in.set_plan(HERE, Some(plan(&["done", "done", "done", "done", "in_progress"], true, "dock", false)));
    read_again(&stand_in, &view, cx);
    assert_eq!(dock_title(&view, cx).as_deref(), Some("4 of 5 · Doing step 4"));
    assert!(shown(cx, "plan-dock-item-4-spin") && !shown(cx, "plan-dock-item-3-spin"));
    assert_eq!(bounds(cx, "plan-dock").unwrap(), before, "no jump: same place, same height");
}

#[gpui::test]
fn a_click_on_its_header_or_cmd_shift_t_folds_the_dock_to_one_line(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_running(HERE, true);
    stand_in.set_plan(HERE, Some(plan(&["done", "in_progress", "pending"], true, "dock", false)));
    let (_, _view, cx) = open(cx, stand_in.clone());

    click(cx, "plan-dock-header");
    assert!(shown(cx, "plan-dock-collapsed") && !shown(cx, "plan-dock"));
    assert_eq!(dock_rows(cx), 0, "only its header");
    assert!(shown(cx, "plan-dock-title"));
    cx.simulate_keystrokes("cmd-shift-t");
    cx.run_until_parked();
    assert!(shown(cx, "plan-dock") && dock_rows(cx) == 3, "⌘⇧T opens it again");
    cx.simulate_keystrokes("cmd-shift-t");
    cx.run_until_parked();
    assert!(shown(cx, "plan-dock-collapsed"));
}

#[gpui::test]
fn a_long_list_draws_five_rows_and_counts_the_rest(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_running(HERE, true);
    stand_in.set_plan(HERE, Some(plan(&["in_progress", "pending", "pending", "pending", "pending", "pending", "pending"], true, "dock", false)));
    let (_, _view, cx) = open(cx, stand_in.clone());

    assert_eq!(dock_rows(cx), 5);
    assert!(shown(cx, "plan-dock-more"));
    let more = bounds(cx, "plan-dock-more").unwrap();
    assert!(more.origin.y > bounds(cx, "plan-dock-item-4").unwrap().origin.y, "under the rows");
}

#[gpui::test]
fn a_list_all_done_stays_a_moment_then_folds_to_one_row_that_opens(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_running(HERE, true);
    stand_in.set_plan(HERE, Some(plan(&["done", "done", "done", "done", "in_progress"], true, "dock", false)));
    let (_, view, cx) = open(cx, stand_in.clone());
    assert!(shown(cx, "plan-dock"));

    // Every item done: its box folds it, and the dock says "5 of 5" a moment first.
    stand_in.set_plan(HERE, Some(plan(&["done"; 5], true, "row", false)));
    read_again(&stand_in, &view, cx);
    assert_eq!(dock_title(&view, cx).as_deref(), Some("5 of 5"));
    assert!(shown(cx, "plan-dock"));
    assert!(!shown(cx, &row_of(&["done"; 5])), "never both at once");

    cx.executor().advance_clock(PLAN_ENDS_AFTER);
    cx.run_until_parked();
    assert!(!shown(cx, "plan-dock") && !shown(cx, "plan-dock-collapsed"), "the dock goes");
    let row = row_of(&["done"; 5]);
    assert!(shown(cx, &row), "one row in the transcript");
    assert!(!shown(cx, &format!("{row}-item-0")), "folded");
    click(cx, &row);
    assert!((0..5).all(|n| shown(cx, &format!("{row}-item-{n}"))), "it opens to the list");
}

#[gpui::test]
fn a_list_done_before_it_was_seen_is_only_its_row(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_plan(HERE, Some(plan(&["done"; 5], false, "row", false)));
    let (_, view, cx) = open(cx, stand_in.clone());
    assert!(view.read_with(cx, |view, _| view.docked_plan().is_none()));
    assert!(!shown(cx, "plan-dock"));
    assert!(shown(cx, &row_of(&["done"; 5])));
}

#[gpui::test]
fn a_list_left_open_offers_a_quiet_x_that_puts_it_away(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_plan(HERE, Some(plan(&["done", "done", "done", "done", "pending"], false, "dock", true)));
    let (_, view, cx) = open(cx, stand_in.clone());
    assert_eq!(dock_title(&view, cx).as_deref(), Some("4 of 5 done"));
    assert!(!shown(cx, "plan-dock-item-4-spin"), "nothing spins once its turn has ended");

    click(cx, "plan-dock-dismiss");
    assert_eq!(stand_in.plans_dismissed(), vec![(HERE.to_owned(), format!("{AT}/call_4_5"))], "its box is asked, naming the list");
    assert!(!shown(cx, "plan-dock"), "put away at once");
    read_again(&stand_in, &view, cx);
    assert!(!shown(cx, "plan-dock"));
    assert!(shown(cx, &row_of(&["done", "done", "done", "done", "pending"])), "folded into the transcript as its box says");
}

#[gpui::test]
fn a_list_the_next_turn_left_behind_folds_to_its_row(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_plan(HERE, Some(plan(&["done", "done", "done", "done", "pending"], false, "dock", true)));
    let (_, view, cx) = open(cx, stand_in.clone());
    assert!(shown(cx, "plan-dock"));

    // The next turn ran without bringing it up to date: its box folds it.
    stand_in.set_plan(HERE, Some(plan(&["done", "done", "done", "done", "pending"], false, "row", false)));
    read_again(&stand_in, &view, cx);
    assert!(!shown(cx, "plan-dock") && !shown(cx, "plan-dock-collapsed"));
    assert!(shown(cx, &row_of(&["done", "done", "done", "done", "pending"])));
    assert!(view.read_with(cx, |view, _| view.docked_plan().is_none()));
}

#[gpui::test]
fn the_sidebar_says_how_far_a_running_list_is_and_activity_its_count(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_running(HERE, true);
    stand_in.set_facts(HERE, |facts| {
        facts["plan"] = json!("3/5");
        facts["planLine"] = json!("3/5 · Running tests");
    });
    stand_in.set_plan(HERE, Some(plan(&["done", "done", "done", "in_progress", "pending"], true, "dock", false)));
    let (workspace, view, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, &format!("session-said-{HERE}-3/5")), "how far it is, where the time would be");
    assert!(!shown(cx, &format!("session-said-{HERE}-3/5 · Running tests")), "what it's doing only under the pointer: the title keeps its room");

    let bars = view.read_with(cx, |view, _| view.bars().clone());
    assert_eq!(bars.read_with(cx, |bars, _| bars.plan_count().map(str::to_owned)).as_deref(), Some("3 of 5"), "Activity has the count alone");
}

#[test]
fn a_done_item_is_dimmed_never_struck_through() {
    // (The rows are drawn in one place, for the dock, the transcript and anything else that shows
    // a list: none of them strikes through.)
    for source in [include_str!("../src/todo_list.rs"), include_str!("../src/conversation.rs"), include_str!("../src/entries.rs")] {
        for strike in ["line_through", "strikethrough", "StrikethroughStyle"] {
            assert!(!source.contains(strike), "{strike}");
        }
    }
}

#[gpui::test]
fn a_new_list_leaves_the_one_before_its_row_where_it_was(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_running(HERE, true);
    // The first list was done; the agent has begun another, which its box says with the one before.
    let first = plan(&["done", "done", "done"], false, "row", false);
    let mut second = plan(&["in_progress", "pending"], true, "dock", false);
    second["id"] = json!("msg_r2/call_second");
    second["earlier"] = json!([first]);
    stand_in.set_plan(HERE, Some(second.clone()));
    let (_, view, cx) = open(cx, stand_in.clone());
    let first_row = row_of(&["done", "done", "done"]);
    assert!(shown(cx, &first_row), "the first list's row stays");
    assert!(shown(cx, "plan-dock"), "the new one in the dock");
    assert_eq!(dock_title(&view, cx).as_deref(), Some("0 of 2 · Doing step 0"));

    // The second done too: both rows, each its own.
    let mut done = plan(&["done", "done"], false, "row", false);
    done["id"] = json!("msg_r2/call_second");
    done["earlier"] = second["earlier"].clone();
    stand_in.set_plan(HERE, Some(done));
    stand_in.set_running(HERE, false);
    read_again(&stand_in, &view, cx);
    cx.executor().advance_clock(PLAN_ENDS_AFTER);
    cx.run_until_parked();
    assert!(shown(cx, &first_row) && shown(cx, "plan-row-plan-msg_r2/call_second"), "two rows");
    assert!(!shown(cx, "plan-dock"));
}
