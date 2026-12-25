//! The column's quiet dots, against the stand-in box: on the Work Queue's row while something new
//! there needs you, and on the button that brings the column back while anything in it does. What's
//! new or waiting in the list itself is said on its own row.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn, area: Area) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1000.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.show_area(Area::Bots, window, cx);
        workspace.show_area(area, window, cx);
    });
    cx.run_until_parked();
    (workspace, cx)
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

/// With the column hidden: what its button says of what waits in it: "waits", "waited" (as last
/// checked) or nothing.
fn says_hidden(cx: &mut VisualTestContext) -> Option<&'static str> {
    let said = |cx: &mut VisualTestContext| ["waits", "waited"].into_iter().find(|said| shown(cx, &format!("toggle-sidebar-{said}")));
    click(cx, "toggle-sidebar");
    let hidden = said(cx);
    click(cx, "toggle-sidebar");
    assert_eq!(said(cx), None, "shown, its rows say it");
    hidden
}

fn quiet() -> StandIn {
    let stand_in = StandIn::at(Replies::Never, NOW);
    for bot in ["bot_mira", "bot_inbox", "bot_release", "bot_docs"] {
        stand_in.set_bot_now(bot, json!({ "working": 0, "asking": 0, "state": "idle", "since": NOW - 3_600_000. }));
    }
    // (Its first message is yours to write.)
    stand_in.group_chat_rests("group_chat_grpplanning");
    for id in ["ses_cms", "ses_limits", "ses_move"] {
        stand_in.set_facts(id, |facts| {
            facts.as_object_mut().map(|facts| facts.remove("asked"));
        });
    }
    stand_in
}

#[gpui::test]
fn opening_the_one_new_thing_leaves_the_column_plain(cx: &mut TestAppContext) {
    let stand_in = quiet();
    stand_in.group_chat_rests("group_chat_grplaunch");
    let (workspace, cx) = open(cx, stand_in, Area::Sessions);
    // Only a group chat has something you haven't read: its row says so, and nothing else does.
    assert!(shown(cx, "group-group_chat_grplaunch-unread"));
    assert!(!shown(cx, "column-queue-dot") && says_hidden(cx).is_none(), "a new reply isn't waiting on you");
    click(cx, "group-group_chat_grplaunch");
    workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
    cx.run_until_parked();
    assert!(!shown(cx, "group-group_chat_grplaunch-unread"));
}

#[gpui::test]
fn a_finished_bot_and_an_unread_session_say_so_on_their_rows(cx: &mut TestAppContext) {
    let stand_in = quiet();
    stand_in.set_bot_now("bot_release", json!({ "working": 0, "asking": 0, "state": "done", "since": NOW - 300_000. }));
    stand_in.set_facts("ses_dark", |facts| facts["unread"] = json!(NOW - 8. * 60_000.));
    let (_workspace, cx) = open(cx, stand_in, Area::Queue);
    let (bot, mark) = (bounds(cx, "bot-bot_release").unwrap(), bounds(cx, "bot-avatar-unread").expect("its mark"));
    assert!(bot.contains(&mark.center()));
    assert!(shown(cx, "session-unread-project-ses_dark"));
    assert_eq!(says_hidden(cx), None);
}

/// A bot's reply you haven't read, with a session of its still at work: its row says the work, and
/// the reply once that ends.
#[gpui::test]
fn a_finished_bot_with_a_session_at_work_says_the_work_until_that_ends(cx: &mut TestAppContext) {
    for (working, says) in [(1, "bot-bot_release-at-work"), (0, "bot-bot_release-unread")] {
        let stand_in = quiet();
        stand_in.set_bot_now("bot_release", json!({ "working": working, "asking": 0, "state": "done", "since": NOW - 300_000. }));
        let (_workspace, cx) = open(cx, stand_in, Area::Queue);
        let (bot, mark) = (bounds(cx, "bot-bot_release").unwrap(), bounds(cx, says).unwrap_or_else(|| panic!("{says}, {working} at work")));
        assert!(bot.contains(&mark.center()), "{working} at work");
    }
}

#[gpui::test]
fn a_bots_question_is_said_on_its_row_and_on_the_columns_button_while_hidden(cx: &mut TestAppContext) {
    let stand_in = quiet();
    stand_in.set_bot_now("bot_inbox", json!({ "working": 0, "asking": 1, "state": "needsYou", "since": NOW - 600_000. }));
    let (_workspace, cx) = open(cx, stand_in, Area::Bots);
    let (bot, mark) = (bounds(cx, "bot-bot_inbox").unwrap(), bounds(cx, "bot-avatar-needs-you").expect("its mark"));
    assert!(bot.contains(&mark.center()));
    assert_eq!(says_hidden(cx), Some("waits"));
}

/// A computer started again can't count what waits on you for a moment: the count kept from before
/// shows as when last checked (quieter, saying so), never as now and never gone as if none; the
/// box's next count makes it as before.
#[gpui::test]
fn a_count_kept_while_its_computer_starts_shows_as_last_checked_until_it_counts_again(cx: &mut TestAppContext) {
    let stand_in = quiet();
    stand_in.set_bot_now("bot_inbox", json!({ "working": 0, "asking": 1, "state": "needsYou", "since": NOW - 600_000. }));
    stand_in.queue_needs(2);
    let (workspace, cx) = open(cx, stand_in.clone(), Area::Sessions);
    let read = |cx: &mut VisualTestContext| {
        workspace.update_in(cx, |workspace, _, cx| workspace.read_at_once(cx));
        cx.run_until_parked();
    };
    assert!(shown(cx, "column-queue-words") && !shown(cx, "column-queue-unconfirmed"));

    stand_in.starting(true);
    read(cx);
    assert!(shown(cx, "column-queue-words"), "kept, not gone as if nothing waits");
    assert!(shown(cx, "column-queue-unconfirmed"), "as last checked");
    assert_eq!(says_hidden(cx), Some("waited"), "kept too, and as last checked");

    stand_in.starting(false);
    read(cx);
    assert!(shown(cx, "column-queue-words") && !shown(cx, "column-queue-unconfirmed"), "confirmed again");
    assert_eq!(says_hidden(cx), Some("waits"));
}

/// Started with nothing counted yet: no count is made up, and none is marked.
#[gpui::test]
fn a_computer_starting_with_nothing_counted_says_nothing_waits(cx: &mut TestAppContext) {
    let stand_in = quiet();
    stand_in.set_bot_now("bot_inbox", json!({ "working": 0, "asking": 1, "state": "needsYou", "since": NOW - 600_000. }));
    stand_in.queue_needs(2);
    stand_in.starting(true);
    let (_workspace, cx) = open(cx, stand_in, Area::Sessions);
    assert!(!shown(cx, "column-queue-words") && !shown(cx, "column-queue-dot") && !shown(cx, "column-queue-unconfirmed"));
}

/// The dot on the Work Queue's row is the box's count (#5622): it keeps when the Work Queue was last opened
/// on its computer. Opening it tells the box, and the dot goes once the box counts none.
#[gpui::test]
fn the_queues_dot_is_the_boxs_count_and_opening_the_queue_tells_the_box(cx: &mut TestAppContext) {
    let stand_in = quiet();
    stand_in.queue_says("Nothing is open now.", 2);
    let (_workspace, cx) = open(cx, stand_in.clone(), Area::Bots);
    assert!(shown(cx, "column-queue-dot"), "the box counts two, whatever this app last kept");
    click(cx, "column-queue");
    assert_eq!(stand_in.seen_at("POST", "kuvo/work-queue/seen").len(), 1);
    assert!(!shown(cx, "column-queue-dot"));
}
