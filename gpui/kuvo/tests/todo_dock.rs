//! A conversation's to-do list (#5627), against the stand-in box (nothing real is reached): the box
//! says the list on the conversation's newest page (`plan`), with every word, and where it shows;
//! the app draws it as given. The live dock over the composer (running, folded to its header by a
//! click or ⌘⇧T, more than five items, a moment at "5 of 5" before it folds into one transcript row
//! that opens to the list, the quiet × of a list left open, a list its box folded after the next
//! turn), the sidebar's working line, and Activity's count. Each agent's tool mapping into the
//! list is the box's (`box/crates/kuvo_engine/src/plan.rs`, `box/test/fixtures/todos`). Clicks and
//! keys go through the window.

use gpui::{Bounds, Entity, Focusable as _, Modifiers, Pixels, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px, size};
use kuvo::conversation::{ConversationView, PLAN_ENDS_AFTER, read_now};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::todo_list::{DOCK_MAX_HEIGHT, ROW_HEIGHT};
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
    (0..40).take_while(|n| shown(cx, &format!("plan-dock-item-{n}"))).count()
}

fn scroll_wheel(cx: &mut VisualTestContext, position: gpui::Point<Pixels>, delta_y: f32) {
    cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(delta_y))),
        ..Default::default()
    });
    cx.run_until_parked();
}

/// Adds enough messages to make the conversation behind the dock scrollable.
fn fill_conversation(stand_in: &StandIn) {
    for n in 0..24 {
        let created = NOW - (30 - n) as f64 * 10_000.0;
        stand_in.add_message(
            HERE,
            json!({
                "type": "assistant",
                "id": format!("msg_fill_{n}"),
                "time": { "created": created, "completed": created + 1000.0 },
                "agent": "build",
                "finish": "stop",
                "content": [{ "type": "text", "text": format!("Line {n} of the conversation behind the to-do card, with enough height to scroll.") }],
            }),
        );
    }
}

/// A list of `total` items with `running` in progress (earlier ones done, later ones pending).
fn states_at(total: usize, running: usize) -> Vec<&'static str> {
    (0..total)
        .map(|n| {
            if n < running {
                "done"
            } else if n == running {
                "in_progress"
            } else {
                "pending"
            }
        })
        .collect()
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
    json!({
        "id": format!("{AT}/call_{done}_{total}"), "items": items, "done": done, "total": total,
        "shows": shows, "ended": ended, "stale": stale, "title": title,
        "short": format!("{done}/{total}"), "line": match &doing { Some(doing) => format!("{done}/{total} · {doing}"), None => format!("{done}/{total}") },
        "blockedWord": "(blocked)", "at": AT, "row": format!("Plan · {done} of {total} done"), "dismiss": "Put the list away",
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
fn three_six_and_thirty_item_lists_scroll_inside_without_moving_the_chat(cx: &mut TestAppContext) {
    // 3 items: fits without scrolling, no scrollbar, no fade, no "+N more".
    {
        let stand_in = StandIn::at(Replies::Never, NOW);
        stand_in.set_running(HERE, true);
        stand_in.set_plan(HERE, Some(plan(&["done", "in_progress", "pending"], true, "dock", false)));
        let (_, view, cx) = open(cx, stand_in.clone());

        assert_eq!(dock_rows(cx), 3);
        assert!(!shown(cx, "plan-dock-more"), "the '+N more' line is gone");
        assert!(!shown(cx, "plan-dock-scrollbar"), "short list needs no scrollbar");
        assert!(!shown(cx, "plan-dock-fade-bottom"), "short list needs no fade");
        let list = bounds(cx, "plan-dock-list").unwrap();
        assert!((f32::from(list.size.height) - 3. * ROW_HEIGHT).abs() < 1., "height fits 3 rows: {:?}", list.size.height);
        assert_eq!(view.read_with(cx, |view, _| view.plan_scroll_offset()), px(0.));
    }

    // 6 items: all 6 rows in the card, capped height, scrollbar + fade, wheel scrolls inside and
    // never scrolls the conversation behind it.
    {
        let stand_in = StandIn::at(Replies::Never, NOW);
        fill_conversation(&stand_in);
        stand_in.set_running(HERE, true);
        stand_in.set_plan(HERE, Some(plan(&states_at(6, 1), true, "dock", false)));
        let (_, view, cx) = open(cx, stand_in.clone());

        assert_eq!(dock_rows(cx), 6, "every item is in the open card");
        assert!(!shown(cx, "plan-dock-more"), "the '+N more' line is gone");
        assert!(shown(cx, "plan-dock-scrollbar"), "shows scrollbar");
        assert!(shown(cx, "plan-dock-fade-bottom"), "shows fade when more below");
        let list = bounds(cx, "plan-dock-list").unwrap();
        assert!((f32::from(list.size.height) - DOCK_MAX_HEIGHT).abs() < 1., "capped height: {:?}", list.size.height);
        let item5_before = bounds(cx, "plan-dock-item-5").unwrap();
        assert!(item5_before.bottom() > list.bottom() + px(1.), "sixth item starts clipped at the bottom");

        let chat_before = view.read_with(cx, |view, _| view.list().list_state().logical_scroll_top());
        scroll_wheel(cx, list.center(), -80.);
        assert!(view.read_with(cx, |view, _| view.plan_scroll_offset()) < px(0.), "wheel scrolled the dock");
        let item5_after = bounds(cx, "plan-dock-item-5").unwrap();
        assert!(item5_after.bottom() <= list.bottom() + px(1.), "sixth item scrolled fully into view");
        assert!(!shown(cx, "plan-dock-fade-bottom"), "bottom fade clears at the end");
        // Scrolling further past the bottom never scrolls the conversation behind it.
        scroll_wheel(cx, list.center(), -400.);
        scroll_wheel(cx, list.center(), 400.);
        let chat_after = view.read_with(cx, |view, _| view.list().list_state().logical_scroll_top());
        assert_eq!(chat_after, chat_before, "scrolling the dock never scrolls the conversation behind it");
    }

    // 30 items: opens with the running item and the done one before it in view; keyboard reaches
    // the last item.
    {
        let stand_in = StandIn::at(Replies::Never, NOW);
        fill_conversation(&stand_in);
        stand_in.set_running(HERE, true);
        stand_in.set_plan(HERE, Some(plan(&states_at(30, 10), true, "dock", false)));
        let (_, view, cx) = open(cx, stand_in.clone());

        assert_eq!(dock_rows(cx), 30, "every item is in the open card");
        let list = bounds(cx, "plan-dock-list").unwrap();
        let done_before = bounds(cx, "plan-dock-item-9").unwrap();
        let running = bounds(cx, "plan-dock-item-10").unwrap();
        assert!(done_before.top() >= list.top() - px(1.) && done_before.bottom() <= list.bottom() + px(1.), "done item before running is in view");
        assert!(running.top() >= list.top() - px(1.) && running.bottom() <= list.bottom() + px(1.), "running item is in view");
        assert!(shown(cx, "plan-dock-scrollbar") && shown(cx, "plan-dock-fade-bottom") && shown(cx, "plan-dock-fade-top"));

        // Focus the list and reach the last item with the keyboard.
        click(cx, "plan-dock-list");
        cx.simulate_keystrokes("end");
        cx.run_until_parked();
        let last = bounds(cx, "plan-dock-item-29").unwrap();
        assert!(last.top() >= list.top() - px(1.) && last.bottom() <= list.bottom() + px(1.), "keyboard reached the last item");
        assert!(!shown(cx, "plan-dock-fade-bottom"), "bottom fade clears at the end");

        // Home returns to top; repeated PageDown / Down also reaches the last item.
        cx.simulate_keystrokes("home");
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |view, _| view.plan_scroll_offset()), px(0.));
        for _ in 0..8 {
            cx.simulate_keystrokes("pagedown");
            cx.run_until_parked();
        }
        let last = bounds(cx, "plan-dock-item-29").unwrap();
        assert!(last.top() >= list.top() - px(1.) && last.bottom() <= list.bottom() + px(1.), "pagedown reaches the last item");
    }
}

#[gpui::test]
fn the_list_follows_the_running_item_unless_scrolled_away_or_hovered(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_running(HERE, true);
    stand_in.set_plan(HERE, Some(plan(&states_at(30, 5), true, "dock", false)));
    let (_, view, cx) = open(cx, stand_in.clone());

    let list = bounds(cx, "plan-dock-list").unwrap();
    let initial = view.read_with(cx, |view, _| view.plan_scroll_offset());
    assert_eq!(initial, px(-4. * ROW_HEIGHT), "opens at item 4 (done before 5)");

    // Running item advances to 8: follows automatically.
    stand_in.set_plan(HERE, Some(plan(&states_at(30, 8), true, "dock", false)));
    read_again(&stand_in, &view, cx);
    let followed = view.read_with(cx, |view, _| view.plan_scroll_offset());
    assert_eq!(followed, px(-7. * ROW_HEIGHT), "follows to item 7 (done before 8)");
    let item7 = bounds(cx, "plan-dock-item-7").unwrap();
    let item8 = bounds(cx, "plan-dock-item-8").unwrap();
    assert!(item7.top() >= list.top() - px(1.) && item8.bottom() <= list.bottom() + px(1.));

    // Pointer on the dock: running item advances to 10, list does NOT move.
    cx.simulate_mouse_move(list.center(), None, Modifiers::default());
    cx.run_until_parked();
    stand_in.set_plan(HERE, Some(plan(&states_at(30, 10), true, "dock", false)));
    read_again(&stand_in, &view, cx);
    assert_eq!(view.read_with(cx, |view, _| view.plan_scroll_offset()), followed, "stays put while hovered");

    // Pointer moves away: next running-item change resumes following.
    cx.simulate_mouse_move(point(px(10.), px(10.)), None, Modifiers::default());
    cx.run_until_parked();
    stand_in.set_plan(HERE, Some(plan(&states_at(30, 12), true, "dock", false)));
    read_again(&stand_in, &view, cx);
    let resumed = view.read_with(cx, |view, _| view.plan_scroll_offset());
    assert_eq!(resumed, px(-11. * ROW_HEIGHT), "follows again once pointer leaves");

    // User scrolls away: running item advances to 16, list stays where the user scrolled.
    scroll_wheel(cx, list.center(), -200.);
    let user_offset = view.read_with(cx, |view, _| view.plan_scroll_offset());
    assert!((user_offset - resumed).abs() > px(10.), "user scrolled away");
    // Move pointer off so only scrolled-away is pausing follow.
    cx.simulate_mouse_move(point(px(10.), px(10.)), None, Modifiers::default());
    cx.run_until_parked();
    stand_in.set_plan(HERE, Some(plan(&states_at(30, 16), true, "dock", false)));
    read_again(&stand_in, &view, cx);
    assert_eq!(view.read_with(cx, |view, _| view.plan_scroll_offset()), user_offset, "does not follow while scrolled away");
}

#[gpui::test]
fn a_finished_long_list_in_the_conversation_opens_every_item(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_plan(HERE, Some(plan(&["done"; 8], false, "row", false)));
    let (_, _view, cx) = open(cx, stand_in.clone());
    let row = row_of(&["done"; 8]);
    assert!(shown(cx, &row));
    click(cx, &row);
    assert!((0..8).all(|n| shown(cx, &format!("{row}-item-{n}"))), "every finished item opens, none cut off");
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
fn the_sidebar_says_how_far_a_running_list_is_and_activity_ignores_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_running(HERE, true);
    stand_in.set_facts(HERE, |facts| {
        facts["plan"] = json!("3/5");
        facts["planLine"] = json!("3/5 · Running tests");
    });
    stand_in.set_plan(HERE, Some(plan(&["done", "done", "done", "in_progress", "pending"], true, "dock", false)));
    let (workspace, _view, cx) = open(cx, stand_in.clone());
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(shown(cx, &format!("session-said-{HERE}-3/5")), "how far it is, where the time would be");
    assert!(!shown(cx, &format!("session-said-{HERE}-3/5 · Running tests")), "what it's doing only under the pointer: the title keeps its room");

    // A to-do list alone does not light up the top-bar Activity button or add a Plan row.
    assert!(shown(cx, "conversation-activity-button"));
    assert!(!shown(cx, "conversation-activity-running"), "top bar button does not light up for a to-do list alone");
    click(cx, "conversation-activity-button");
    assert!(shown(cx, "conversation-activity-popover"));
    assert!(!shown(cx, "activity-plan"), "no Plan row in the Activity popover");
    assert!(!shown(cx, "activity-plan-count"), "no Plan count in the Activity popover");
    assert!(shown(cx, "activity-empty"), "popover with only a to-do list stays empty");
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
