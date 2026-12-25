//! A conversation held at its agent's usage limit, as someone reads it, in each way its box says
//! it: with messages waiting (one from another agent), with nothing waiting, waiting for the
//! person, after it went on, and in a narrow window. The words are the box's; the app puts them
//! in place: one row in the conversation, and a header over the waiting messages. Against the
//! stand-in box.

use gpui::{Bounds, Entity, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::entries::Entry;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.0;

fn open<'a>(cx: &'a mut TestAppContext, state: &str, width: f32) -> (Entity<Workspace>, StandIn, &'a mut VisualTestContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.usage_limit("ses_dark", state, NOW);
    if state == "weekday" {
        stand_in.queue_limit("ses_dark", Some(json!({
            "since": NOW - 559_000., "resetsAt": NOW + 259_200_000., "goesOn": "reset", "scope": "plan",
            "account": "Claude Code · Max",
            "said": { "title": "Usage limit", "account": "Claude Code · Max",
                "row": "goes on Monday at 09:00", "status": "Goes on Monday at 09:00" }
        })));
    }
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(width), px(1400.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_read_at_once("ses_dark", window, cx);
    });
    cx.run_until_parked();
    (workspace, stand_in, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

/// The limit's row in the conversation: its title, account and what it says after them.
fn row(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<(String, Option<String>, Option<String>)> {
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    view.read_with(cx, |view, _| view.entries().iter().filter_map(|entry| match entry {
        Entry::Limit { title, account, detail, .. } => Some((title.clone(), account.clone(), detail.clone())),
        _ => None,
    }).collect())
}

fn header(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<(String, Option<String>)> {
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    view.read_with(cx, |view, cx| view.limit_header_words(cx))
}

fn limit_row(detail: &str) -> Vec<(String, Option<String>, Option<String>)> {
    vec![("Usage limit reached".to_owned(), Some("Claude Code · Max".to_owned()), Some(detail.to_owned()))]
}

#[gpui::test]
fn with_messages_waiting_it_says_when_it_goes_on_and_counts_down_by_itself(cx: &mut TestAppContext) {
    let (workspace, stand_in, cx) = open(cx, "waiting", 1080.);
    assert_eq!(row(&workspace, cx), limit_row("goes on at 15:11"));
    assert_eq!(header(&workspace, cx), Some(("Usage limit · Claude Code · Max — Goes on at 15:11 · in 2h 18m".to_owned(), None)));
    assert!(bounds(cx, "queue-limit").is_some(), "the header is over the waiting messages");
    assert!(bounds(cx, "queue-send-all").is_some(), "Send All Now is beside it");
    assert!(bounds(cx, "queue-limit-note").is_none());

    // A minute on, the box says the countdown again: the header follows, the conversation stays.
    stand_in.queue_limit("ses_dark", Some(json!({ "since": NOW - 559_000., "resetsAt": NOW + 8_220_000., "goesOn": "reset", "scope": "plan", "account": "Claude Code · Max",
        "said": { "title": "Usage limit", "account": "Claude Code · Max", "row": "goes on at 15:11", "status": "Goes on at 15:11", "countdown": "in 2h 17m" } })));
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let entries = view.read_with(cx, |view, _| view.entries().len());
    let queue = workspace.read_with(cx, |workspace, _| workspace.client().clone()).queue("ses_dark").expect("the queue");
    view.update(cx, |view, cx| view.take_queue(queue, cx));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.entries().len()), entries);
    assert_eq!(header(&workspace, cx), Some(("Usage limit · Claude Code · Max — Goes on at 15:11 · in 2h 17m".to_owned(), None)));
    assert_eq!(row(&workspace, cx), limit_row("goes on at 15:11"));
}

#[gpui::test]
fn with_nothing_waiting_there_is_only_the_row(cx: &mut TestAppContext) {
    let (workspace, _stand_in, cx) = open(cx, "alone", 1080.);
    assert_eq!(row(&workspace, cx), limit_row("goes on at 15:11"));
    assert!(bounds(cx, "queue-limit").is_none(), "no header with nothing waiting");
}

/// What others told a bot isn't listed, and may wait for you all the same: its box says so.
#[gpui::test]
fn where_only_what_isnt_listed_waits_you_can_still_send_it(cx: &mut TestAppContext) {
    let (workspace, stand_in, cx) = open(cx, "folder", 1080.);
    stand_in.set_queue("ses_dark", Vec::new());
    stand_in.queue_bar("ses_dark", json!({ "running": {}, "idle": { "line": "Queue paused", "go": { "id": "resume", "title": "Send All Now" } } }));
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let queue = workspace.read_with(cx, |workspace, _| workspace.client().clone()).queue("ses_dark").expect("the queue");
    view.update(cx, |view, cx| view.take_queue(queue, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "queue-limit").is_some() && bounds(cx, "queue-send-all").is_some());
    assert!(bounds(cx, "queue-says").is_none(), "said once");
}

#[gpui::test]
fn where_it_wont_go_on_by_itself_it_says_it_waits_for_you_and_why(cx: &mut TestAppContext) {
    let (workspace, _stand_in, cx) = open(cx, "you", 1080.);
    assert_eq!(row(&workspace, cx), limit_row("waits for you"));
    assert_eq!(header(&workspace, cx), Some(("Usage limit · Claude Code · Max — Waits for you".to_owned(),
        Some("Kuvo doesn't know when this limit resets, and trying again could cost money. Send them when you're ready.".to_owned()))));
    assert!(bounds(cx, "queue-limit-note").is_some());
}

#[gpui::test]
fn after_it_continues_the_row_names_the_model(cx: &mut TestAppContext) {
    let (workspace, _stand_in, cx) = open(cx, "went", 1080.);
    assert_eq!(row(&workspace, cx), limit_row("continued with Claude Opus 5.5"));
    assert!(bounds(cx, "queue-limit").is_none());
    cx.simulate_resize(size(px(400.), px(1400.)));
    cx.run_until_parked();
    let model = bounds(cx, "limit-detail").unwrap();
    assert!(model.top() >= bounds(cx, "limit-account").unwrap().bottom());
    assert!(model.right() < bounds(cx, "limit-arrow").unwrap().left());
}

#[gpui::test]
fn the_reset_moves_below_the_account_and_leaves_room_for_the_arrow(cx: &mut TestAppContext) {
    let (_workspace, _stand_in, cx) = open(cx, "weekday", 1080.);
    let title = bounds(cx, "limit-title").unwrap();
    let account = bounds(cx, "limit-account").unwrap();
    let detail = bounds(cx, "limit-detail").unwrap();
    assert_eq!(title.top(), detail.top());
    assert!(title.right() < account.left() && account.right() < detail.left());
    let gap = bounds(cx, "limit-arrow").unwrap().left() - detail.right();
    assert!(gap > px(0.) && gap <= kuvo_ui::theme::space::S2, "arrow stays beside the reset: {gap:?}");

    cx.simulate_resize(size(px(400.), px(1400.)));
    for scale in [kuvo_ui::TextSize::Default, kuvo_ui::TextSize::Larger] {
        cx.update(|_, cx| kuvo_ui::TextSize::set(scale, cx));
        cx.run_until_parked();
        let title = bounds(cx, "limit-title").unwrap();
        let account = bounds(cx, "limit-account").unwrap();
        let detail = bounds(cx, "limit-detail").unwrap();
        let arrow = bounds(cx, "limit-arrow").unwrap();
        assert_eq!(title.top(), account.top());
        assert!(account.size.width > px(0.) && title.right() < account.left());
        assert!(detail.top() >= account.bottom(), "reset should be below account: {account:?} {detail:?}");
        assert_eq!(detail.left(), title.left());
        assert!(account.right().max(detail.right()) < arrow.left());
        let line = bounds(cx, "limit-msg_lim_i").unwrap();
        assert!(arrow.right() <= line.right() && line.right() <= px(400.));
        assert!(arrow.center().y < title.bottom());
    }
    let closed = bounds(cx, "entry-msg_lim_i").unwrap();
    let arrow = bounds(cx, "limit-arrow").unwrap();
    cx.simulate_click(arrow.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(bounds(cx, "entry-msg_lim_i").unwrap().size.height > closed.size.height);
}

#[gpui::test]
fn a_narrow_window_shortens_the_plan_never_when_it_goes_on(cx: &mut TestAppContext) {
    let (_workspace, _stand_in, cx) = open(cx, "waiting", 1080.);
    let wide = bounds(cx, "queue-limit-status").expect("the status is drawn").size;
    for width in [600., 480., 400.] {
        cx.simulate_resize(size(px(width), px(1400.)));
        cx.run_until_parked();
        let status = bounds(cx, "queue-limit-status").unwrap();
        let title = bounds(cx, "queue-limit-title").unwrap();
        let account = bounds(cx, "queue-limit-account").unwrap();
        let send = bounds(cx, "queue-send-all").unwrap();
        if width >= 480. {
            assert_eq!(status.size.width, wide.width, "the time keeps its whole width");
        } else {
            assert!(status.size.width == wide.width || status.size.height > wide.height, "the time stays whole or wraps");
        }
        assert!(status.right() < send.left() && send.right() <= bounds(cx, "queue-limit").unwrap().right());
        assert!(title.bottom() <= status.top() || (title.right() < status.left() && account.right() < status.left()),
            "at {width}px the label must stop before the time: {title:?} {account:?} {status:?}");
    }
}

#[gpui::test]
fn a_box_from_before_these_words_shows_the_turns_end_as_it_did(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.add_message("ses_dark", json!({ "type": "user", "id": "u1", "time": { "created": NOW - 60_000. }, "text": "Go on." }));
    stand_in.add_message("ses_dark", json!({ "type": "idle", "id": "i1", "time": { "created": NOW - 50_000. }, "outcome": "failed", "line": "The turn didn’t finish", "tone": "danger",
        "metadata": { "kuvo": { "limit": { "scope": "plan" } } } }));
    stand_in.queue_limit("ses_dark", Some(json!({ "since": NOW - 50_000., "resetsAt": NOW + 600_000., "goesOn": "reset", "scope": "plan" })));
    stand_in.set_queue("ses_dark", vec![json!({ "id": "w1", "words": "And the tests.", "files": [], "from": null, "on": "box", "delivery": "queue", "held": false, "shownIn": "composer" })]);
    let (workspace, _stand_in, cx) = {
        cx.update(|cx| {
            Theme::init(Appearance::Light, cx);
            kuvo::bind_keys(cx);
        });
        let client = BoxClient::new(stand_in.clone());
        let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
        let workspace = window.root(cx).unwrap();
        let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.set_now(NOW, cx);
            workspace.read_at_once(cx);
            workspace.open_read_at_once("ses_dark", window, cx);
        });
        cx.run_until_parked();
        (workspace, stand_in, cx)
    };
    assert!(row(&workspace, cx).is_empty(), "no limit row without its box's words");
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    assert!(view.read_with(cx, |view, _| view.entries().iter().any(|entry| matches!(entry, Entry::TurnEnd { id, .. } if id == "i1"))));
    assert!(bounds(cx, "queue-limit").is_none());
}
